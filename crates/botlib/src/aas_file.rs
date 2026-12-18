//! Borrowed byte-slice reader for the Quake III AAS v4/v5 header and its 14 lumps.
//!
//! C correspondence: `aas_header_t`, `aas_lump_t`, `AAS_DData`, and the ordered
//! lump loads in `be_aas_file.c`. Record decoding/endian swapping is a follow-up;
//! this module validates nonempty lump boundaries and exposes checked raw slices.
//! It preserves C overlap acceptance and zero-length offset behavior; for nonempty
//! lumps it rejects out-of-file extents and partial records that C would read or
//! count unsafely/truncate.
//!
//! Record sizes map to the C structs in `code/botlib/aasfile.h`, distributed
//! under Quake III Arena's GPL-2.0-or-later source license. The exact sizes were
//! checked against C `sizeof` on the reference build platform.

use std::fmt;

pub const AAS_IDENT: u32 = u32::from_le_bytes(*b"EAAS");
pub const AAS_VERSION_OLD: u32 = 4;
pub const AAS_VERSION: u32 = 5;
pub const AAS_LUMP_COUNT: usize = 14;
pub const AAS_HEADER_SIZE: usize = 12 + AAS_LUMP_COUNT * 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum LumpKind {
    Bboxes = 0,
    Vertexes = 1,
    Planes = 2,
    Edges = 3,
    EdgeIndex = 4,
    Faces = 5,
    FaceIndex = 6,
    Areas = 7,
    AreaSettings = 8,
    Reachability = 9,
    Nodes = 10,
    Portals = 11,
    PortalIndex = 12,
    Clusters = 13,
}

impl LumpKind {
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Bboxes => 0,
            Self::Vertexes => 1,
            Self::Planes => 2,
            Self::Edges => 3,
            Self::EdgeIndex => 4,
            Self::Faces => 5,
            Self::FaceIndex => 6,
            Self::Areas => 7,
            Self::AreaSettings => 8,
            Self::Reachability => 9,
            Self::Nodes => 10,
            Self::Portals => 11,
            Self::PortalIndex => 12,
            Self::Clusters => 13,
        }
    }

    pub const ALL: [Self; AAS_LUMP_COUNT] = [
        Self::Bboxes,
        Self::Vertexes,
        Self::Planes,
        Self::Edges,
        Self::EdgeIndex,
        Self::Faces,
        Self::FaceIndex,
        Self::Areas,
        Self::AreaSettings,
        Self::Reachability,
        Self::Nodes,
        Self::Portals,
        Self::PortalIndex,
        Self::Clusters,
    ];

    /// C record size on the AAS file format's 32-bit wire representation.
    #[must_use]
    #[expect(
        clippy::match_same_arms,
        reason = "distinct AAS record types can share the same wire size"
    )]
    pub const fn record_size(self) -> usize {
        match self {
            Self::Bboxes => 32,   // int + int + vec3 + vec3
            Self::Vertexes => 12, // vec3
            Self::Planes => 20,   // vec3 + float + int
            Self::Edges => 8,     // int[2]
            Self::EdgeIndex | Self::FaceIndex | Self::PortalIndex => 4,
            Self::Faces => 24,        // six ints
            Self::Areas => 48,        // three ints + three vec3
            Self::AreaSettings => 28, // seven ints
            Self::Reachability => 44, // ten ints + unsigned short, rounded to C struct alignment
            Self::Nodes => 12,        // three ints
            Self::Portals => 20,      // five ints
            Self::Clusters => 16,     // four ints
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LumpDescriptor {
    pub offset: usize,
    pub length: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AasFile<'a> {
    version: u32,
    bsp_checksum: i32,
    lumps: [LumpDescriptor; AAS_LUMP_COUNT],
    bytes: &'a [u8],
}

impl<'a> AasFile<'a> {
    /// Parse and validate a borrowed AAS header and its lump extents.
    ///
    /// # Errors
    ///
    /// Returns [`AasFileError`] for an invalid ident/version, truncated header,
    /// or malformed nonempty lump range/record length.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, AasFileError> {
        if bytes.len() < AAS_HEADER_SIZE {
            return Err(AasFileError::TruncatedHeader {
                actual: bytes.len(),
                required: AAS_HEADER_SIZE,
            });
        }
        let ident = read_u32(bytes, 0)?;
        let version = read_u32(bytes, 4)?;
        if ident != AAS_IDENT {
            return Err(AasFileError::WrongIdent(ident));
        }
        if version != AAS_VERSION_OLD && version != AAS_VERSION {
            return Err(AasFileError::UnsupportedVersion(version));
        }

        let mut header: [u8; AAS_HEADER_SIZE] =
            bytes[..AAS_HEADER_SIZE]
                .try_into()
                .map_err(|_conversion_error| AasFileError::TruncatedHeader {
                    actual: bytes.len(),
                    required: AAS_HEADER_SIZE,
                })?;
        if version == AAS_VERSION {
            xor_header_data(&mut header[8..]);
        }
        let bsp_checksum = read_i32(&header, 8)?;
        let mut lumps = [LumpDescriptor {
            offset: 0,
            length: 0,
        }; AAS_LUMP_COUNT];
        for (index, descriptor) in lumps.iter_mut().enumerate() {
            let base = 12 + index * 8;
            let raw_offset = read_i32(&header, base)?;
            let raw_length = read_i32(&header, base + 4)?;
            let length = usize::try_from(raw_length).map_err(|_conversion_error| {
                AasFileError::NegativeExtent {
                    lump: index,
                    offset: raw_offset,
                    length: raw_length,
                }
            })?;
            // C ignores empty-lump offsets. Keep a nonnegative wire offset for
            // descriptor parity; normalize negative offsets because usize cannot
            // represent them. `lump()` returns an empty slice without indexing it.
            let offset = if length == 0 {
                usize::try_from(raw_offset).unwrap_or(0)
            } else {
                usize::try_from(raw_offset).map_err(|_conversion_error| {
                    AasFileError::NegativeExtent {
                        lump: index,
                        offset: raw_offset,
                        length: raw_length,
                    }
                })?
            };
            if length == 0 {
                *descriptor = LumpDescriptor { offset, length };
                continue;
            }
            let end = offset
                .checked_add(length)
                .ok_or(AasFileError::ExtentOverflow { lump: index })?;
            if offset < AAS_HEADER_SIZE || end > bytes.len() {
                return Err(AasFileError::OutOfBounds {
                    lump: index,
                    offset,
                    length,
                    file_length: bytes.len(),
                });
            }
            let kind = LumpKind::ALL[index];
            if length % kind.record_size() != 0 {
                return Err(AasFileError::MisalignedLump {
                    lump: kind,
                    length,
                    record_size: kind.record_size(),
                });
            }
            *descriptor = LumpDescriptor { offset, length };
        }
        Ok(Self {
            version,
            bsp_checksum,
            lumps,
            bytes,
        })
    }

    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }

    #[must_use]
    pub const fn bsp_checksum(&self) -> i32 {
        self.bsp_checksum
    }

    #[must_use]
    pub fn descriptor(&self, kind: LumpKind) -> LumpDescriptor {
        self.lumps[kind.index()]
    }

    #[must_use]
    pub fn descriptors(&self) -> &[LumpDescriptor; AAS_LUMP_COUNT] {
        &self.lumps
    }

    #[must_use]
    pub fn lump(&self, kind: LumpKind) -> &'a [u8] {
        let descriptor = self.descriptor(kind);
        if descriptor.length == 0 {
            return &self.bytes[..0];
        }
        &self.bytes[descriptor.offset..descriptor.offset + descriptor.length]
    }

    #[must_use]
    pub fn record_count(&self, kind: LumpKind) -> usize {
        self.descriptor(kind).length / kind.record_size()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AasFileError {
    TruncatedHeader {
        actual: usize,
        required: usize,
    },
    WrongIdent(u32),
    UnsupportedVersion(u32),
    NegativeExtent {
        lump: usize,
        offset: i32,
        length: i32,
    },
    ExtentOverflow {
        lump: usize,
    },
    OutOfBounds {
        lump: usize,
        offset: usize,
        length: usize,
        file_length: usize,
    },
    MisalignedLump {
        lump: LumpKind,
        length: usize,
        record_size: usize,
    },
}

impl fmt::Display for AasFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid AAS file: {self:?}")
    }
}

impl std::error::Error for AasFileError {}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, AasFileError> {
    let end = offset.checked_add(4).ok_or(AasFileError::TruncatedHeader {
        actual: bytes.len(),
        required: usize::MAX,
    })?;
    let word = bytes
        .get(offset..end)
        .ok_or(AasFileError::TruncatedHeader {
            actual: bytes.len(),
            required: end,
        })?;
    let array: [u8; 4] =
        word.try_into()
            .map_err(|_conversion_error| AasFileError::TruncatedHeader {
                actual: bytes.len(),
                required: end,
            })?;
    Ok(u32::from_le_bytes(array))
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32, AasFileError> {
    let end = offset.checked_add(4).ok_or(AasFileError::TruncatedHeader {
        actual: bytes.len(),
        required: usize::MAX,
    })?;
    let word = bytes
        .get(offset..end)
        .ok_or(AasFileError::TruncatedHeader {
            actual: bytes.len(),
            required: end,
        })?;
    let array: [u8; 4] =
        word.try_into()
            .map_err(|_conversion_error| AasFileError::TruncatedHeader {
                actual: bytes.len(),
                required: end,
            })?;
    Ok(i32::from_le_bytes(array))
}

fn xor_header_data(bytes: &mut [u8]) {
    for (index, byte) in bytes.iter_mut().enumerate() {
        let key = u8::try_from(index % 256).unwrap_or(0).wrapping_mul(119);
        *byte ^= key;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(version: u32, offsets: &[(i32, i32)]) -> Vec<u8> {
        let mut bytes = vec![0_u8; AAS_HEADER_SIZE + 14 * 4];
        bytes[..4].copy_from_slice(&AAS_IDENT.to_le_bytes());
        bytes[4..8].copy_from_slice(&version.to_le_bytes());
        bytes[8..12].copy_from_slice(&1234_i32.to_le_bytes());
        for (index, &(offset, length)) in offsets.iter().enumerate() {
            let at = 12 + index * 8;
            bytes[at..at + 4].copy_from_slice(&offset.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&length.to_le_bytes());
        }
        if version == AAS_VERSION {
            xor_header_data(&mut bytes[8..AAS_HEADER_SIZE]);
        }
        bytes
    }

    fn zero_lump_descriptors() -> Vec<(i32, i32)> {
        // Empty lumps still carry a valid in-file offset in the C format.
        vec![(i32::try_from(AAS_HEADER_SIZE).unwrap_or(0), 0); AAS_LUMP_COUNT]
    }

    #[test]
    fn reads_v4_and_v5_headers_and_checksum() {
        for version in [AAS_VERSION_OLD, AAS_VERSION] {
            let bytes = encoded(version, &zero_lump_descriptors());
            let parsed =
                AasFile::parse(&bytes).unwrap_or_else(|error| panic!("parse v{version}: {error}"));
            assert_eq!(parsed.version(), version);
            assert_eq!(parsed.bsp_checksum(), 1234);
            assert_eq!(parsed.record_count(LumpKind::Areas), 0);
        }
    }

    #[test]
    fn parses_real_lump_record_mapping() {
        let mut descriptors = zero_lump_descriptors();
        descriptors[LumpKind::Vertexes.index()] = (i32::try_from(AAS_HEADER_SIZE).unwrap_or(0), 12);
        let bytes = encoded(AAS_VERSION, &descriptors);
        let parsed =
            AasFile::parse(&bytes).unwrap_or_else(|error| panic!("valid vertex lump: {error}"));
        assert_eq!(parsed.record_count(LumpKind::Vertexes), 1);
        assert_eq!(parsed.lump(LumpKind::Vertexes).len(), 12);
    }

    #[test]
    fn rejects_bad_headers_and_lump_ranges() {
        assert_eq!(
            AasFile::parse(&[]),
            Err(AasFileError::TruncatedHeader {
                actual: 0,
                required: AAS_HEADER_SIZE
            })
        );
        let mut bytes = encoded(AAS_VERSION, &zero_lump_descriptors());
        bytes[0] = 0;
        assert!(matches!(
            AasFile::parse(&bytes),
            Err(AasFileError::WrongIdent(_))
        ));
        bytes = encoded(6, &zero_lump_descriptors());
        assert_eq!(
            AasFile::parse(&bytes),
            Err(AasFileError::UnsupportedVersion(6))
        );
        let mut offsets = zero_lump_descriptors();
        offsets[0] = (i32::MAX, 32);
        bytes = encoded(AAS_VERSION_OLD, &offsets);
        assert!(matches!(
            AasFile::parse(&bytes),
            Err(AasFileError::OutOfBounds { lump: 0, .. })
        ));
        let mut offsets = zero_lump_descriptors();
        offsets[0] = (i32::try_from(AAS_HEADER_SIZE).unwrap_or(0), 32);
        offsets[3] = (i32::try_from(AAS_HEADER_SIZE).unwrap_or(0), 8);
        bytes = encoded(AAS_VERSION_OLD, &offsets);
        let overlapping = AasFile::parse(&bytes)
            .unwrap_or_else(|error| panic!("overlapping C lumps are accepted: {error}"));
        assert_eq!(
            &overlapping.lump(LumpKind::Bboxes)[..8],
            overlapping.lump(LumpKind::Edges)
        );

        let mut offsets = zero_lump_descriptors();
        offsets[2] = (-1, 0);
        bytes = encoded(AAS_VERSION_OLD, &offsets);
        let empty_lump = AasFile::parse(&bytes)
            .unwrap_or_else(|error| panic!("empty C lump ignores offset: {error}"));
        assert_eq!(empty_lump.lump(LumpKind::Planes), &[]);
        let mut offsets = zero_lump_descriptors();
        offsets[1] = (i32::try_from(AAS_HEADER_SIZE).unwrap_or(0), 13);
        bytes = encoded(AAS_VERSION_OLD, &offsets);
        assert!(matches!(
            AasFile::parse(&bytes),
            Err(AasFileError::MisalignedLump {
                lump: LumpKind::Vertexes,
                ..
            })
        ));
    }
}
