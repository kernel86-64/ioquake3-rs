//! Engine hunk and tagged memory zone allocator (`code/qcommon/common.c`).
//!
//! This module ports Quake III Arena's two-tier memory subsystem into 100% safe,
//! idiomatic Rust with no global mutable state:
//!
//! - [`MemZone`] ports the tagged dynamic allocator (`Z_TagMalloc`, `Z_Free`,
//!   `Z_FreeTags`, `Z_AvailableZoneMemory`) using opaque generational
//!   [`ZoneHandle`] keys to prevent use-after-free and double-free errors.
//! - [`Hunk`] ports the dual-ended stack arena (`Hunk_Alloc`, `Hunk_SetMark`,
//!   `Hunk_ClearToMark`, `Hunk_Clear`, `Hunk_AllocateTempMemory`,
//!   `Hunk_FreeTempMemory`, `Hunk_ClearTempMemory`) backed by a single
//!   contiguous `Vec<u8>` buffer with generational [`HunkSlice`] handles and
//!   LIFO verification on temporary blocks.
//! - [`EngineMemory`] unifies a [`Hunk`], a main [`MemZone`], and a small
//!   [`MemZone`], and renders the `meminfo` diagnostic report (`Com_Meminfo_f`).

use std::error::Error;
use std::fmt::{self, Write as _};
use std::ops::Range;

/// Number of bytes in one mebibyte (`1024 * 1024`).
pub const BYTES_PER_MIB: usize = 1024 * 1024;

/// Default Quake III Arena `com_hunkMegs` value (56 MiB).
pub const DEFAULT_HUNK_MEGS: usize = 56;

/// Default Quake III Arena `com_zoneMegs` value (24 MiB).
pub const DEFAULT_ZONE_MEGS: usize = 24;

/// Default ioquake3 `DEF_COMHUNKMEGS` value from `code/qcommon/common.c` (128 MiB).
pub const IOQ3_DEFAULT_HUNK_MEGS: usize = 128;

/// Default ioquake3 `DEF_COMZONEMEGS` value from `code/qcommon/common.c` (48 MiB).
pub const IOQ3_DEFAULT_ZONE_MEGS: usize = 48;

/// Minimum `com_hunkMegs` for a dedicated server (`MIN_DEDICATED_COMHUNKMEGS`).
pub const MIN_DEDICATED_HUNK_MEGS: usize = 1;

/// Default small-zone budget in bytes (`s_smallZoneTotal = 512 * 1024`).
pub const DEFAULT_SMALL_ZONE_BYTES: usize = 512 * 1024;

/// Default alignment in bytes for [`Hunk::alloc`] (32-byte cacheline rounding).
pub const DEFAULT_HUNK_ALIGN: usize = 32;

/// 64-byte cache-line alignment constant for [`HunkAlign::CacheLine64`].
pub const CACHE_LINE_ALIGN: usize = 64;

/// Alignment in bytes for temporary hunk allocations (`PAD(size, sizeof(intptr_t))`).
const TEMP_HUNK_ALIGN: usize = size_of::<usize>();

/// Number of [`MemTag`] variants (used for fixed-size per-tag accounting arrays).
const MEM_TAG_COUNT: usize = 6;

/// Memory allocation tag matching Quake III Arena's `memtag_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum MemTag {
    /// Free / unallocated marker (`TAG_FREE`). Cannot be used for allocations.
    Free = 0,
    /// General-purpose dynamic allocation (`TAG_GENERAL`).
    General = 1,
    /// Botlib subsystem allocation (`TAG_BOTLIB`).
    Botlib = 2,
    /// Renderer subsystem allocation (`TAG_RENDERER`).
    Renderer = 3,
    /// Small-zone allocation for short strings and cvars (`TAG_SMALL`).
    Small = 4,
    /// Static allocation that is preserved across `free` and `free_tags` (`TAG_STATIC`).
    Static = 5,
}

impl MemTag {
    /// Return the C `memtag_t` integer discriminant.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::Free => 0,
            Self::General => 1,
            Self::Botlib => 2,
            Self::Renderer => 3,
            Self::Small => 4,
            Self::Static => 5,
        }
    }

    /// Convert a C `memtag_t` integer discriminant into a [`MemTag`].
    #[must_use]
    pub const fn from_i32(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Free),
            1 => Some(Self::General),
            2 => Some(Self::Botlib),
            3 => Some(Self::Renderer),
            4 => Some(Self::Small),
            5 => Some(Self::Static),
            _ => None,
        }
    }

    /// Return the dense array index `0..MEM_TAG_COUNT` for this tag.
    const fn index(self) -> usize {
        match self {
            Self::Free => 0,
            Self::General => 1,
            Self::Botlib => 2,
            Self::Renderer => 3,
            Self::Small => 4,
            Self::Static => 5,
        }
    }
}

impl TryFrom<i32> for MemTag {
    type Error = ZoneError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::from_i32(value).ok_or(ZoneError::InvalidTag)
    }
}

impl fmt::Display for MemTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Free => "free",
            Self::General => "general",
            Self::Botlib => "botlib",
            Self::Renderer => "renderer",
            Self::Small => "small",
            Self::Static => "static",
        };
        f.write_str(label)
    }
}

/// Errors returned by [`MemZone`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneError {
    /// Requested allocation size was zero.
    InvalidSize,
    /// Requested [`MemTag`] was [`MemTag::Free`] (tag 0 is prohibited by `Z_TagMalloc`)
    /// or did not match a valid `memtag_t` value.
    InvalidTag,
    /// The zone does not have enough remaining budget for the allocation.
    OutOfMemory {
        /// Number of bytes requested by the caller.
        requested: usize,
        /// Number of bytes currently available in the zone.
        available: usize,
    },
    /// The supplied [`ZoneHandle`] does not refer to a live allocation in this zone.
    InvalidHandle,
    /// Attempted to free a [`ZoneHandle`] that has already been freed.
    DoubleFree,
}

impl fmt::Display for ZoneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize => f.write_str("zone allocation size must be greater than zero"),
            Self::InvalidTag => f.write_str("zone allocation tag must not be TAG_FREE (0)"),
            Self::OutOfMemory {
                requested,
                available,
            } => write!(
                f,
                "zone out of memory: requested {requested} bytes, {available} bytes available"
            ),
            Self::InvalidHandle => f.write_str("invalid or stale zone memory handle"),
            Self::DoubleFree => f.write_str("zone memory handle was already freed"),
        }
    }
}

impl Error for ZoneError {}

/// Opaque generational handle referencing an allocation inside a [`MemZone`].
///
/// The `(index, generation)` pair prevents use-after-free and double-free bugs
/// in safe Rust: freeing a block increments the slot's generation, invalidating
/// all prior handles to that slot even if the slot index is later reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ZoneHandle {
    index: u32,
    generation: u32,
}

impl ZoneHandle {
    /// Return the internal slot index of this handle.
    #[must_use]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Return the generation counter of this handle.
    #[must_use]
    pub const fn generation(self) -> u32 {
        self.generation
    }
}

/// Snapshot of [`MemZone`] capacity, usage, peak watermark, and per-tag bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZoneStats {
    /// Total byte budget of the zone.
    pub capacity_bytes: usize,
    /// Currently allocated bytes across all live blocks.
    pub allocated_bytes: usize,
    /// Remaining available budget in bytes.
    pub available_bytes: usize,
    /// Peak `allocated_bytes` observed since creation or the last [`MemZone::clear`].
    pub peak_bytes: usize,
    /// Number of currently live allocated blocks.
    pub active_blocks: usize,
    /// Currently allocated bytes tagged with [`MemTag::General`].
    pub general_bytes: usize,
    /// Currently allocated bytes tagged with [`MemTag::Botlib`].
    pub botlib_bytes: usize,
    /// Currently allocated bytes tagged with [`MemTag::Renderer`].
    pub renderer_bytes: usize,
    /// Currently allocated bytes tagged with [`MemTag::Small`].
    pub small_bytes: usize,
    /// Currently allocated bytes tagged with [`MemTag::Static`].
    pub static_bytes: usize,
}

/// Internal occupancy state for a [`MemZone`] slot.
#[derive(Debug)]
enum SlotState {
    Occupied { tag: MemTag, data: Vec<u8> },
    Freed,
}

/// Internal generational slot inside a [`MemZone`].
#[derive(Debug)]
struct ZoneSlot {
    generation: u32,
    state: SlotState,
}

/// Tagged dynamic memory zone porting `Z_TagMalloc`, `Z_Free`, `Z_FreeTags`,
/// and `Z_AvailableZoneMemory` from `code/qcommon/common.c`.
///
/// Each allocation is zero-initialized, bounded by `capacity_bytes`, tagged
/// with a [`MemTag`], and accessed safely via a generational [`ZoneHandle`].
#[derive(Debug)]
pub struct MemZone {
    capacity_bytes: usize,
    allocated_bytes: usize,
    peak_bytes: usize,
    active_blocks: usize,
    tag_bytes: [usize; MEM_TAG_COUNT],
    slots: Vec<ZoneSlot>,
    free_list: Vec<u32>,
}

impl MemZone {
    /// Create a new empty memory zone with the given budget in bytes.
    #[must_use]
    pub const fn new(capacity_bytes: usize) -> Self {
        Self {
            capacity_bytes,
            allocated_bytes: 0,
            peak_bytes: 0,
            active_blocks: 0,
            tag_bytes: [0; MEM_TAG_COUNT],
            slots: Vec::new(),
            free_list: Vec::new(),
        }
    }

    /// Return the total capacity budget of this zone in bytes.
    #[must_use]
    pub const fn capacity_bytes(&self) -> usize {
        self.capacity_bytes
    }

    /// Return the number of bytes currently allocated in this zone.
    #[must_use]
    pub const fn allocated_bytes(&self) -> usize {
        self.allocated_bytes
    }

    /// Return the peak number of bytes simultaneously allocated in this zone.
    #[must_use]
    pub const fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }

    /// Return the number of currently active (live) allocations in this zone.
    #[must_use]
    pub const fn active_blocks(&self) -> usize {
        self.active_blocks
    }

    /// Return the remaining unallocated budget in bytes (`Z_AvailableZoneMemory`).
    #[must_use]
    pub const fn available_memory(&self) -> usize {
        self.capacity_bytes.saturating_sub(self.allocated_bytes)
    }

    /// Return the total live bytes currently allocated under `tag`.
    #[must_use]
    pub const fn tag_bytes(&self, tag: MemTag) -> usize {
        self.tag_bytes[tag.index()]
    }

    /// Allocate a zero-initialized block of `size` bytes tagged with `tag`
    /// (`Z_TagMalloc`).
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`ZoneError::InvalidSize`] if `size == 0`.
    /// - [`ZoneError::InvalidTag`] if `tag == MemTag::Free`.
    /// - [`ZoneError::OutOfMemory`] if `size` exceeds [`Self::available_memory`]
    ///   or if the internal handle table is full.
    pub fn tag_malloc(&mut self, size: usize, tag: MemTag) -> Result<ZoneHandle, ZoneError> {
        if size == 0 {
            return Err(ZoneError::InvalidSize);
        }
        if tag == MemTag::Free {
            return Err(ZoneError::InvalidTag);
        }

        let available = self.available_memory();
        if size > available {
            return Err(ZoneError::OutOfMemory {
                requested: size,
                available,
            });
        }

        let data = vec![0_u8; size];

        let handle = if let Some(reused_index) = self.free_list.pop() {
            let Ok(slot_idx) = usize::try_from(reused_index) else {
                return Err(ZoneError::OutOfMemory {
                    requested: size,
                    available,
                });
            };
            let Some(slot) = self.slots.get_mut(slot_idx) else {
                return Err(ZoneError::OutOfMemory {
                    requested: size,
                    available,
                });
            };
            slot.state = SlotState::Occupied { tag, data };
            ZoneHandle {
                index: reused_index,
                generation: slot.generation,
            }
        } else {
            let Ok(index) = u32::try_from(self.slots.len()) else {
                return Err(ZoneError::OutOfMemory {
                    requested: size,
                    available,
                });
            };
            let generation = 1_u32;
            self.slots.push(ZoneSlot {
                generation,
                state: SlotState::Occupied { tag, data },
            });
            ZoneHandle { index, generation }
        };

        self.allocated_bytes = self.allocated_bytes.saturating_add(size);
        if self.allocated_bytes > self.peak_bytes {
            self.peak_bytes = self.allocated_bytes;
        }
        self.active_blocks = self.active_blocks.saturating_add(1);
        self.tag_bytes[tag.index()] = self.tag_bytes[tag.index()].saturating_add(size);

        Ok(handle)
    }

    /// Allocate a zero-initialized [`MemTag::General`] block (`Z_Malloc`).
    ///
    /// # Errors
    ///
    /// Returns [`ZoneError::InvalidSize`] if `size == 0` or
    /// [`ZoneError::OutOfMemory`] if insufficient budget remains.
    pub fn malloc(&mut self, size: usize) -> Result<ZoneHandle, ZoneError> {
        self.tag_malloc(size, MemTag::General)
    }

    /// Borrow an immutable view of the bytes backing `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`ZoneError::InvalidHandle`] if `handle` does not refer to a
    /// live allocation in this zone.
    pub fn get(&self, handle: ZoneHandle) -> Result<&[u8], ZoneError> {
        let slot = self.live_slot(handle)?;
        match &slot.state {
            SlotState::Occupied { data, .. } => Ok(data.as_slice()),
            SlotState::Freed => Err(ZoneError::InvalidHandle),
        }
    }

    /// Borrow a mutable view of the bytes backing `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`ZoneError::InvalidHandle`] if `handle` does not refer to a
    /// live allocation in this zone.
    pub fn get_mut(&mut self, handle: ZoneHandle) -> Result<&mut [u8], ZoneError> {
        let slot = self.live_slot_mut(handle)?;
        match &mut slot.state {
            SlotState::Occupied { data, .. } => Ok(data.as_mut_slice()),
            SlotState::Freed => Err(ZoneError::InvalidHandle),
        }
    }

    /// Return the [`MemTag`] associated with a live `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`ZoneError::InvalidHandle`] if `handle` does not refer to a
    /// live allocation in this zone.
    pub fn tag_of(&self, handle: ZoneHandle) -> Result<MemTag, ZoneError> {
        let slot = self.live_slot(handle)?;
        match &slot.state {
            SlotState::Occupied { tag, .. } => Ok(*tag),
            SlotState::Freed => Err(ZoneError::InvalidHandle),
        }
    }

    /// Free the allocation referenced by `handle` (`Z_Free`).
    ///
    /// Matching Quake III Arena's `Z_Free`, allocations tagged with
    /// [`MemTag::Static`] are never released and return `Ok(())` without
    /// modifying zone accounting or invalidating the handle.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`ZoneError::InvalidHandle`] if `handle` was never issued by this zone.
    /// - [`ZoneError::DoubleFree`] if `handle` refers to an allocation that has
    ///   already been freed.
    pub fn free(&mut self, handle: ZoneHandle) -> Result<(), ZoneError> {
        if handle.generation == 0 {
            return Err(ZoneError::InvalidHandle);
        }
        let Ok(slot_idx) = usize::try_from(handle.index) else {
            return Err(ZoneError::InvalidHandle);
        };
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return Err(ZoneError::InvalidHandle);
        };

        if handle.generation > slot.generation {
            return Err(ZoneError::InvalidHandle);
        }
        if handle.generation < slot.generation {
            return Err(ZoneError::DoubleFree);
        }

        let (tag, len) = match &slot.state {
            SlotState::Freed => return Err(ZoneError::DoubleFree),
            SlotState::Occupied {
                tag: MemTag::Static,
                ..
            } => return Ok(()),
            SlotState::Occupied { tag, data } => (*tag, data.len()),
        };

        slot.state = SlotState::Freed;
        if let Some(next_gen) = slot.generation.checked_add(1) {
            slot.generation = next_gen;
            self.free_list.push(handle.index);
        }

        self.allocated_bytes = self.allocated_bytes.saturating_sub(len);
        self.active_blocks = self.active_blocks.saturating_sub(1);
        self.tag_bytes[tag.index()] = self.tag_bytes[tag.index()].saturating_sub(len);

        Ok(())
    }

    /// Free every live allocation matching `tag` (`Z_FreeTags`), returning the
    /// total number of bytes reclaimed.
    ///
    /// Allocations tagged with [`MemTag::Static`] are preserved (returning `0`),
    /// and [`MemTag::Free`] always frees `0` bytes.
    pub fn free_tags(&mut self, tag: MemTag) -> usize {
        if matches!(tag, MemTag::Free | MemTag::Static) {
            return 0;
        }

        let mut freed_bytes = 0_usize;
        let mut freed_blocks = 0_usize;

        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let matches_tag = matches!(
                &slot.state,
                SlotState::Occupied { tag: slot_tag, .. } if *slot_tag == tag
            );
            if !matches_tag {
                continue;
            }

            let prev = std::mem::replace(&mut slot.state, SlotState::Freed);
            if let SlotState::Occupied { data, .. } = prev {
                freed_bytes = freed_bytes.saturating_add(data.len());
                freed_blocks = freed_blocks.saturating_add(1);
            }

            if let Some(next_gen) = slot.generation.checked_add(1) {
                slot.generation = next_gen;
                if let Ok(index) = u32::try_from(idx) {
                    self.free_list.push(index);
                }
            }
        }

        self.allocated_bytes = self.allocated_bytes.saturating_sub(freed_bytes);
        self.active_blocks = self.active_blocks.saturating_sub(freed_blocks);
        self.tag_bytes[tag.index()] = self.tag_bytes[tag.index()].saturating_sub(freed_bytes);

        freed_bytes
    }

    /// Clear all allocations in the zone (`Z_ClearZone`), invalidating every
    /// previously issued handle and resetting peak usage.
    pub fn clear(&mut self) {
        self.free_list.clear();
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            let was_occupied = matches!(slot.state, SlotState::Occupied { .. });
            slot.state = SlotState::Freed;
            if was_occupied {
                if let Some(next_gen) = slot.generation.checked_add(1) {
                    slot.generation = next_gen;
                    if let Ok(index) = u32::try_from(idx) {
                        self.free_list.push(index);
                    }
                }
            } else if slot.generation < u32::MAX
                && let Ok(index) = u32::try_from(idx)
            {
                self.free_list.push(index);
            }
        }
        self.allocated_bytes = 0;
        self.peak_bytes = 0;
        self.active_blocks = 0;
        self.tag_bytes = [0; MEM_TAG_COUNT];
    }

    /// Capture a [`ZoneStats`] snapshot of this zone's current usage.
    #[must_use]
    pub const fn stats(&self) -> ZoneStats {
        ZoneStats {
            capacity_bytes: self.capacity_bytes,
            allocated_bytes: self.allocated_bytes,
            available_bytes: self.available_memory(),
            peak_bytes: self.peak_bytes,
            active_blocks: self.active_blocks,
            general_bytes: self.tag_bytes[MemTag::General.index()],
            botlib_bytes: self.tag_bytes[MemTag::Botlib.index()],
            renderer_bytes: self.tag_bytes[MemTag::Renderer.index()],
            small_bytes: self.tag_bytes[MemTag::Small.index()],
            static_bytes: self.tag_bytes[MemTag::Static.index()],
        }
    }

    /// Look up a live slot immutably, rejecting invalid or stale handles.
    fn live_slot(&self, handle: ZoneHandle) -> Result<&ZoneSlot, ZoneError> {
        if handle.generation == 0 {
            return Err(ZoneError::InvalidHandle);
        }
        let Ok(slot_idx) = usize::try_from(handle.index) else {
            return Err(ZoneError::InvalidHandle);
        };
        let Some(slot) = self.slots.get(slot_idx) else {
            return Err(ZoneError::InvalidHandle);
        };
        if slot.generation != handle.generation {
            return Err(ZoneError::InvalidHandle);
        }
        Ok(slot)
    }

    /// Look up a live slot mutably, rejecting invalid or stale handles.
    fn live_slot_mut(&mut self, handle: ZoneHandle) -> Result<&mut ZoneSlot, ZoneError> {
        if handle.generation == 0 {
            return Err(ZoneError::InvalidHandle);
        }
        let Ok(slot_idx) = usize::try_from(handle.index) else {
            return Err(ZoneError::InvalidHandle);
        };
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return Err(ZoneError::InvalidHandle);
        };
        if slot.generation != handle.generation {
            return Err(ZoneError::InvalidHandle);
        }
        Ok(slot)
    }
}

/// Preferred side of the dual-ended [`Hunk`] arena matching `ha_pref`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum HunkPref {
    /// Prefer allocating from the high end (`h_high`).
    High = 0,
    /// Prefer allocating from the low end (`h_low`).
    Low = 1,
    /// Let the hunk bank-swap heuristic select the side with more unused
    /// highwater memory (`h_dontcare`).
    #[default]
    DontCare = 2,
}

impl HunkPref {
    /// Return the C `ha_pref` integer discriminant.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::High => 0,
            Self::Low => 1,
            Self::DontCare => 2,
        }
    }
}

/// Concrete end of the dual-ended [`Hunk`] arena from which a slice was allocated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HunkSide {
    /// Low end, growing upward from byte offset `0`.
    Low,
    /// High end, growing downward from `total_size`.
    High,
}

impl HunkSide {
    /// Return the opposite end of the arena.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Low => Self::High,
            Self::High => Self::Low,
        }
    }
}

/// Alignment specification for [`Hunk`] allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HunkAlign {
    /// Quake III Arena default 32-byte hunk alignment.
    #[default]
    Default32,
    /// 64-byte cache-line alignment.
    CacheLine64,
    /// Custom power-of-two byte alignment.
    Custom(usize),
}

impl HunkAlign {
    /// Return the requested alignment in bytes.
    #[must_use]
    pub const fn bytes(self) -> usize {
        match self {
            Self::Default32 => DEFAULT_HUNK_ALIGN,
            Self::CacheLine64 => CACHE_LINE_ALIGN,
            Self::Custom(align) => align,
        }
    }

    /// Validate that this alignment is a non-zero power of two and return it.
    ///
    /// # Errors
    ///
    /// Returns [`HunkError::InvalidAlign`] if the byte alignment is zero or not
    /// a power of two.
    pub const fn validate(self) -> Result<usize, HunkError> {
        let align = self.bytes();
        if align == 0 || !align.is_power_of_two() {
            return Err(HunkError::InvalidAlign);
        }
        Ok(align)
    }
}

impl From<HunkAlign> for usize {
    fn from(align: HunkAlign) -> Self {
        align.bytes()
    }
}

/// Errors returned by [`Hunk`] arena operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HunkError {
    /// Requested allocation size was zero.
    InvalidSize,
    /// Requested alignment was zero or not a power of two.
    InvalidAlign,
    /// Not enough free space remains between the low and high cursors.
    OutOfMemory {
        /// Number of bytes requested by the caller.
        requested: usize,
        /// Number of unallocated bytes currently remaining in the hunk.
        remaining: usize,
    },
    /// [`Hunk::set_mark`] was called when a mark is already active.
    MarkAlreadySet,
    /// [`Hunk::free_temp`] was called out of LIFO stack order or with a
    /// non-temporary slice handle.
    InvalidTempFreeOrder,
    /// The supplied [`HunkSlice`] was invalidated by `clear`, `clear_to_mark`,
    /// `free_temp`, or `clear_temp` (or belongs to a different hunk layout).
    StaleSlice,
}

impl fmt::Display for HunkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize => f.write_str("hunk allocation size must be greater than zero"),
            Self::InvalidAlign => f.write_str("hunk alignment must be a non-zero power of two"),
            Self::OutOfMemory {
                requested,
                remaining,
            } => write!(
                f,
                "hunk out of memory: requested {requested} bytes, {remaining} bytes remaining"
            ),
            Self::MarkAlreadySet => f.write_str("hunk mark is already set"),
            Self::InvalidTempFreeOrder => {
                f.write_str("temporary hunk blocks must be freed in strict LIFO order")
            }
            Self::StaleSlice => f.write_str("hunk slice handle is stale or invalid"),
        }
    }
}

impl Error for HunkError {}

/// Internal lifetime classification for a [`HunkSlice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum SliceKind {
    PermanentPreMark,
    PermanentPostMark { mark_generation: u64 },
    Temp { temp_id: u64 },
}

/// Opaque generational handle referencing a byte slice inside a [`Hunk`] arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HunkSlice {
    offset: usize,
    len: usize,
    generation: u64,
    side: HunkSide,
    kind: SliceKind,
}

impl HunkSlice {
    /// Byte offset of this slice from the start of the hunk's backing buffer.
    #[must_use]
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Length of this slice in bytes.
    #[must_use]
    pub const fn len(self) -> usize {
        self.len
    }

    /// Return `true` if this slice has zero length.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Clear-epoch generation associated with this slice.
    #[must_use]
    pub const fn generation(self) -> u64 {
        self.generation
    }

    /// Which end of the dual-ended hunk this slice was allocated from.
    #[must_use]
    pub const fn side(self) -> HunkSide {
        self.side
    }

    /// Return `true` if this handle references a temporary hunk allocation.
    #[must_use]
    pub const fn is_temp(self) -> bool {
        matches!(self.kind, SliceKind::Temp { .. })
    }
}

/// Snapshot of [`Hunk`] arena cursors, watermarks, and mark state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HunkStats {
    /// Total hunk capacity in bytes (`s_hunkTotal`).
    pub total_size: usize,
    /// Low-end mark cursor (`hunk_low.mark`).
    pub low_mark: usize,
    /// Low-end permanent bytes allocated (`hunk_low.permanent`).
    pub low_permanent: usize,
    /// Low-end temp cursor including permanent (`hunk_low.temp`).
    pub low_temp: usize,
    /// Low-end high-water mark (`hunk_low.tempHighwater`).
    pub low_temp_highwater: usize,
    /// High-end mark cursor (`hunk_high.mark`).
    pub high_mark: usize,
    /// High-end permanent bytes allocated (`hunk_high.permanent`).
    pub high_permanent: usize,
    /// High-end temp cursor including permanent (`hunk_high.temp`).
    pub high_temp: usize,
    /// High-end high-water mark (`hunk_high.tempHighwater`).
    pub high_temp_highwater: usize,
    /// Total permanent bytes currently in use (`low_permanent + high_permanent`).
    pub total_in_use: usize,
    /// Remaining unallocated bytes between the low and high cursors.
    pub remaining: usize,
    /// Touched-but-currently-unused highwater bytes across both ends.
    pub unused_highwater: usize,
    /// Number of currently live temporary allocations on the LIFO stack.
    pub active_temp_blocks: usize,
    /// Whether a hunk mark is currently set (`Hunk_CheckMark`).
    pub mark_set: bool,
    /// Side currently designated for permanent allocations.
    pub permanent_side: HunkSide,
    /// Side currently designated for temporary allocations.
    pub temp_side: HunkSide,
}

/// Saved low/high permanent cursors captured by [`Hunk::set_mark`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HunkMark {
    low: usize,
    high: usize,
}

/// Metadata for a single live allocation on the temporary LIFO stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TempBlock {
    temp_id: u64,
    side: HunkSide,
    offset: usize,
    len: usize,
    prev_temp: usize,
}

/// Dual-ended contiguous hunk arena porting `Hunk_Alloc`, `Hunk_SetMark`,
/// `Hunk_ClearToMark`, `Hunk_Clear`, `Hunk_AllocateTempMemory`,
/// `Hunk_FreeTempMemory`, and `Hunk_ClearTempMemory`.
#[derive(Debug)]
pub struct Hunk {
    buffer: Vec<u8>,
    total_size: usize,
    low_permanent: usize,
    low_temp: usize,
    low_temp_highwater: usize,
    high_permanent: usize,
    high_temp: usize,
    high_temp_highwater: usize,
    mark: Option<HunkMark>,
    permanent_side: HunkSide,
    temp_side: HunkSide,
    temp_stack: Vec<TempBlock>,
    clear_generation: u64,
    mark_generation: u64,
    next_temp_id: u64,
}

impl Hunk {
    /// Allocate a new zero-initialized hunk arena of `size_bytes` bytes.
    #[must_use]
    pub fn new(size_bytes: usize) -> Self {
        Self {
            buffer: vec![0_u8; size_bytes],
            total_size: size_bytes,
            low_permanent: 0,
            low_temp: 0,
            low_temp_highwater: 0,
            high_permanent: 0,
            high_temp: 0,
            high_temp_highwater: 0,
            mark: None,
            permanent_side: HunkSide::Low,
            temp_side: HunkSide::High,
            temp_stack: Vec::new(),
            clear_generation: 1,
            mark_generation: 0,
            next_temp_id: 1,
        }
    }

    /// Return the total capacity of the hunk arena in bytes.
    #[must_use]
    pub const fn total_size(&self) -> usize {
        self.total_size
    }

    /// Allocate a permanent, 32-byte-aligned, zero-filled slice (`Hunk_Alloc`).
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`HunkError::InvalidSize`] if `size == 0`.
    /// - [`HunkError::OutOfMemory`] if insufficient contiguous space remains
    ///   between the low and high cursors.
    pub fn alloc(&mut self, size: usize, pref: HunkPref) -> Result<HunkSlice, HunkError> {
        self.alloc_with_align(size, HunkAlign::Default32, pref)
    }

    /// Allocate a permanent, zero-filled slice aligned to `align` bytes.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`HunkError::InvalidSize`] if `size == 0`.
    /// - [`HunkError::InvalidAlign`] if `align` is zero or not a power of two.
    /// - [`HunkError::OutOfMemory`] if insufficient contiguous space remains.
    pub fn alloc_align(
        &mut self,
        size: usize,
        align: usize,
        pref: HunkPref,
    ) -> Result<HunkSlice, HunkError> {
        self.alloc_with_align(size, HunkAlign::Custom(align), pref)
    }

    /// Allocate a permanent, zero-filled slice using a [`HunkAlign`] specifier.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`HunkError::InvalidSize`] if `size == 0`.
    /// - [`HunkError::InvalidAlign`] if `align` is zero or not a power of two.
    /// - [`HunkError::OutOfMemory`] if insufficient contiguous space remains.
    pub fn alloc_with_align(
        &mut self,
        size: usize,
        align: HunkAlign,
        pref: HunkPref,
    ) -> Result<HunkSlice, HunkError> {
        if size == 0 {
            return Err(HunkError::InvalidSize);
        }
        let align_bytes = align.validate()?;

        self.select_permanent_side(pref);

        let bank = self.permanent_side;
        let offset = match bank {
            HunkSide::Low => self.alloc_permanent_low(size, align_bytes)?,
            HunkSide::High => self.alloc_permanent_high(size, align_bytes)?,
        };

        let kind = if self.mark.is_some() {
            SliceKind::PermanentPostMark {
                mark_generation: self.mark_generation,
            }
        } else {
            SliceKind::PermanentPreMark
        };

        Ok(HunkSlice {
            offset,
            len: size,
            generation: self.clear_generation,
            side: bank,
            kind,
        })
    }

    /// Borrow an immutable byte slice for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`HunkError::StaleSlice`] if `handle` has been invalidated by
    /// `clear`, `clear_to_mark`, `free_temp`, or `clear_temp`.
    pub fn slice(&self, handle: HunkSlice) -> Result<&[u8], HunkError> {
        let range = self.validate_slice(handle)?;
        self.buffer.get(range).ok_or(HunkError::StaleSlice)
    }

    /// Borrow a mutable byte slice for `handle`.
    ///
    /// # Errors
    ///
    /// Returns [`HunkError::StaleSlice`] if `handle` has been invalidated by
    /// `clear`, `clear_to_mark`, `free_temp`, or `clear_temp`.
    pub fn slice_mut(&mut self, handle: HunkSlice) -> Result<&mut [u8], HunkError> {
        let range = self.validate_slice(handle)?;
        self.buffer.get_mut(range).ok_or(HunkError::StaleSlice)
    }

    /// Record the current permanent low/high cursors as a mark (`Hunk_SetMark`).
    ///
    /// Allocations made prior to this call survive [`Self::clear_to_mark`],
    /// while allocations made afterward are invalidated by it.
    ///
    /// # Errors
    ///
    /// Returns [`HunkError::MarkAlreadySet`] if a mark is already active.
    pub fn set_mark(&mut self) -> Result<(), HunkError> {
        if self.mark.is_some() {
            return Err(HunkError::MarkAlreadySet);
        }
        self.mark = Some(HunkMark {
            low: self.low_permanent,
            high: self.high_permanent,
        });
        self.mark_generation = self.mark_generation.saturating_add(1).max(1);
        Ok(())
    }

    /// Return `true` if a hunk mark is currently set (`Hunk_CheckMark`).
    #[must_use]
    pub const fn check_mark(&self) -> bool {
        self.mark.is_some()
    }

    /// Rewind both ends of the hunk back to the active mark (`Hunk_ClearToMark`).
    ///
    /// Pre-mark permanent handles remain valid and retain their contents. All
    /// post-mark permanent handles and active temporary handles are invalidated
    /// (`HunkError::StaleSlice`). The mark itself stays active so subsequent
    /// `clear_to_mark` calls (such as repeated `vid_restart`) continue to rewind
    /// to the same boundary. If no mark is set, this rewinds both ends to zero
    /// and invalidates all prior handles.
    pub fn clear_to_mark(&mut self) {
        self.temp_stack.clear();
        if let Some(mark) = self.mark {
            self.low_permanent = mark.low;
            self.low_temp = mark.low;
            self.high_permanent = mark.high;
            self.high_temp = mark.high;
            self.mark_generation = self.mark_generation.saturating_add(1);
        } else {
            self.low_permanent = 0;
            self.low_temp = 0;
            self.high_permanent = 0;
            self.high_temp = 0;
            self.clear_generation = self.clear_generation.saturating_add(1);
        }
    }

    /// Reset the entire hunk arena, clearing any active mark and invalidating
    /// every previously issued [`HunkSlice`] (`Hunk_Clear`).
    pub fn clear(&mut self) {
        self.low_permanent = 0;
        self.low_temp = 0;
        self.low_temp_highwater = 0;
        self.high_permanent = 0;
        self.high_temp = 0;
        self.high_temp_highwater = 0;
        self.mark = None;
        self.permanent_side = HunkSide::Low;
        self.temp_side = HunkSide::High;
        self.temp_stack.clear();
        self.clear_generation = self.clear_generation.saturating_add(1);
        self.mark_generation = 0;
    }

    /// Allocate a temporary, zero-initialized block from the current temp side
    /// (`Hunk_AllocateTempMemory`).
    ///
    /// Temporary blocks must be freed in strict LIFO order via
    /// [`Self::free_temp`], or released all at once via [`Self::clear_temp`].
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`HunkError::InvalidSize`] if `size == 0`.
    /// - [`HunkError::OutOfMemory`] if insufficient space remains.
    pub fn alloc_temp(&mut self, size: usize) -> Result<HunkSlice, HunkError> {
        if size == 0 {
            return Err(HunkError::InvalidSize);
        }

        self.swap_banks();

        let bank = self.temp_side;
        let (offset, prev_temp) = match bank {
            HunkSide::Low => self.alloc_temp_low(size)?,
            HunkSide::High => self.alloc_temp_high(size)?,
        };

        let temp_id = self.next_temp_id;
        self.next_temp_id = self.next_temp_id.saturating_add(1);

        self.temp_stack.push(TempBlock {
            temp_id,
            side: bank,
            offset,
            len: size,
            prev_temp,
        });

        Ok(HunkSlice {
            offset,
            len: size,
            generation: self.clear_generation,
            side: bank,
            kind: SliceKind::Temp { temp_id },
        })
    }

    /// Free the most recently allocated temporary hunk block
    /// (`Hunk_FreeTempMemory`), enforcing strict LIFO order.
    ///
    /// # Errors
    ///
    /// Returns:
    /// - [`HunkError::StaleSlice`] if `handle` was already freed or invalidated
    ///   by `clear`, `clear_to_mark`, or `clear_temp`.
    /// - [`HunkError::InvalidTempFreeOrder`] if `handle` is a permanent slice
    ///   or is a live temporary block that is not the top of the temp stack.
    pub fn free_temp(&mut self, handle: HunkSlice) -> Result<(), HunkError> {
        if handle.generation != self.clear_generation {
            return Err(HunkError::StaleSlice);
        }

        let SliceKind::Temp { temp_id } = handle.kind else {
            return Err(HunkError::InvalidTempFreeOrder);
        };

        let is_top = self.temp_stack.last().is_some_and(|top| {
            top.temp_id == temp_id
                && top.side == handle.side
                && top.offset == handle.offset
                && top.len == handle.len
        });

        if is_top {
            if let Some(popped) = self.temp_stack.pop() {
                match popped.side {
                    HunkSide::Low => self.low_temp = popped.prev_temp,
                    HunkSide::High => self.high_temp = popped.prev_temp,
                }
            }
            return Ok(());
        }

        let is_buried_live = self.temp_stack.iter().any(|block| {
            block.temp_id == temp_id
                && block.side == handle.side
                && block.offset == handle.offset
                && block.len == handle.len
        });

        if is_buried_live {
            Err(HunkError::InvalidTempFreeOrder)
        } else {
            Err(HunkError::StaleSlice)
        }
    }

    /// Release all active temporary allocations while preserving high-water
    /// marks (`Hunk_ClearTempMemory`).
    pub fn clear_temp(&mut self) {
        self.temp_stack.clear();
        self.low_temp = self.low_permanent;
        self.high_temp = self.high_permanent;
    }

    /// Return the number of unallocated bytes remaining between the low and
    /// high ends (`Hunk_MemoryRemaining`).
    #[must_use]
    pub fn memory_remaining(&self) -> usize {
        let low = self.low_permanent.max(self.low_temp);
        let high = self.high_permanent.max(self.high_temp);
        self.total_size.saturating_sub(low.saturating_add(high))
    }

    /// Capture a [`HunkStats`] snapshot of the arena's current state.
    #[must_use]
    pub fn stats(&self) -> HunkStats {
        let (low_mark, high_mark) = match self.mark {
            Some(mark) => (mark.low, mark.high),
            None => (0, 0),
        };
        let unused_low = self.low_temp_highwater.saturating_sub(self.low_permanent);
        let unused_high = self.high_temp_highwater.saturating_sub(self.high_permanent);

        HunkStats {
            total_size: self.total_size,
            low_mark,
            low_permanent: self.low_permanent,
            low_temp: self.low_temp,
            low_temp_highwater: self.low_temp_highwater,
            high_mark,
            high_permanent: self.high_permanent,
            high_temp: self.high_temp,
            high_temp_highwater: self.high_temp_highwater,
            total_in_use: self.low_permanent.saturating_add(self.high_permanent),
            remaining: self.memory_remaining(),
            unused_highwater: unused_low.saturating_add(unused_high),
            active_temp_blocks: self.temp_stack.len(),
            mark_set: self.mark.is_some(),
            permanent_side: self.permanent_side,
            temp_side: self.temp_side,
        }
    }

    /// Select which side receives the next permanent allocation, respecting
    /// active temporary allocations and the Q3A bank-swap heuristic.
    fn select_permanent_side(&mut self, pref: HunkPref) {
        if !self.temp_stack.is_empty() {
            // Mirror `Hunk_Alloc`: permanent allocations cannot move onto the
            // side that currently holds live temporary blocks.
            return;
        }

        match pref {
            HunkPref::Low => {
                self.permanent_side = HunkSide::Low;
                self.temp_side = HunkSide::High;
            }
            HunkPref::High => {
                self.permanent_side = HunkSide::High;
                self.temp_side = HunkSide::Low;
            }
            HunkPref::DontCare => {
                self.swap_banks();
            }
        }
    }

    /// Mirror `Hunk_SwapBanks`: when no temp memory is active and the current
    /// temp side has strictly more unused highwater bytes than the permanent
    /// side, swap the permanent and temp sides to reuse already-touched pages.
    fn swap_banks(&mut self) {
        if !self.temp_stack.is_empty() {
            return;
        }
        let temp_unused = self.unused_highwater_for(self.temp_side);
        let perm_unused = self.unused_highwater_for(self.permanent_side);
        if temp_unused > perm_unused {
            std::mem::swap(&mut self.permanent_side, &mut self.temp_side);
        }
    }

    /// Compute `temp_highwater - permanent` for a single side.
    const fn unused_highwater_for(&self, side: HunkSide) -> usize {
        match side {
            HunkSide::Low => self.low_temp_highwater.saturating_sub(self.low_permanent),
            HunkSide::High => self.high_temp_highwater.saturating_sub(self.high_permanent),
        }
    }

    /// Allocate `size` bytes permanently from the low end aligned to `align`.
    fn alloc_permanent_low(&mut self, size: usize, align: usize) -> Result<usize, HunkError> {
        let remaining = self.memory_remaining();
        let limit = self.total_size.saturating_sub(self.high_temp);
        let start = align_up(self.low_permanent, align).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        let end = start.checked_add(size).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        if end > limit {
            return Err(HunkError::OutOfMemory {
                requested: size,
                remaining,
            });
        }

        let new_low = match align_up(end, align) {
            Some(padded) if padded <= limit => padded,
            _ => end,
        };

        let clear_start = self.low_permanent;
        if let Some(region) = self.buffer.get_mut(clear_start..new_low) {
            region.fill(0);
        }

        self.low_permanent = new_low;
        self.low_temp = new_low;
        Ok(start)
    }

    /// Allocate `size` bytes permanently from the high end aligned to `align`.
    fn alloc_permanent_high(&mut self, size: usize, align: usize) -> Result<usize, HunkError> {
        let remaining = self.memory_remaining();
        let avail_end = self.total_size.saturating_sub(self.high_permanent);
        let raw_start = avail_end.checked_sub(size).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        let start = align_down(raw_start, align);
        if start < self.low_temp {
            return Err(HunkError::OutOfMemory {
                requested: size,
                remaining,
            });
        }

        if let Some(region) = self.buffer.get_mut(start..avail_end) {
            region.fill(0);
        }

        let new_high = self.total_size.saturating_sub(start);
        self.high_permanent = new_high;
        self.high_temp = new_high;
        Ok(start)
    }

    /// Allocate `size` temporary bytes from the low end.
    fn alloc_temp_low(&mut self, size: usize) -> Result<(usize, usize), HunkError> {
        let remaining = self.memory_remaining();
        let prev_temp = self.low_temp;
        let limit = self.total_size.saturating_sub(self.high_temp);
        let start = align_up(self.low_temp, TEMP_HUNK_ALIGN).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        let end = start.checked_add(size).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        if end > limit {
            return Err(HunkError::OutOfMemory {
                requested: size,
                remaining,
            });
        }

        let new_temp = match align_up(end, TEMP_HUNK_ALIGN) {
            Some(padded) if padded <= limit => padded,
            _ => end,
        };

        if let Some(region) = self.buffer.get_mut(prev_temp..new_temp) {
            region.fill(0);
        }

        self.low_temp = new_temp;
        if self.low_temp > self.low_temp_highwater {
            self.low_temp_highwater = self.low_temp;
        }
        Ok((start, prev_temp))
    }

    /// Allocate `size` temporary bytes from the high end.
    fn alloc_temp_high(&mut self, size: usize) -> Result<(usize, usize), HunkError> {
        let remaining = self.memory_remaining();
        let prev_temp = self.high_temp;
        let avail_end = self.total_size.saturating_sub(self.high_temp);
        let raw_start = avail_end.checked_sub(size).ok_or(HunkError::OutOfMemory {
            requested: size,
            remaining,
        })?;
        let start = align_down(raw_start, TEMP_HUNK_ALIGN);
        if start < self.low_temp {
            return Err(HunkError::OutOfMemory {
                requested: size,
                remaining,
            });
        }

        if let Some(region) = self.buffer.get_mut(start..avail_end) {
            region.fill(0);
        }

        let new_temp = self.total_size.saturating_sub(start);
        self.high_temp = new_temp;
        if self.high_temp > self.high_temp_highwater {
            self.high_temp_highwater = self.high_temp;
        }
        Ok((start, prev_temp))
    }

    /// Verify that `handle` is still live and return its validated byte range.
    fn validate_slice(&self, handle: HunkSlice) -> Result<Range<usize>, HunkError> {
        if handle.generation != self.clear_generation {
            return Err(HunkError::StaleSlice);
        }
        let end = handle
            .offset
            .checked_add(handle.len)
            .ok_or(HunkError::StaleSlice)?;
        if end > self.total_size {
            return Err(HunkError::StaleSlice);
        }

        match handle.kind {
            SliceKind::PermanentPreMark => {
                if !self.is_in_permanent_bounds(handle.side, handle.offset, end) {
                    return Err(HunkError::StaleSlice);
                }
            }
            SliceKind::PermanentPostMark { mark_generation } => {
                if self.mark.is_none() || mark_generation != self.mark_generation {
                    return Err(HunkError::StaleSlice);
                }
                if !self.is_in_permanent_bounds(handle.side, handle.offset, end) {
                    return Err(HunkError::StaleSlice);
                }
            }
            SliceKind::Temp { temp_id } => {
                let is_live = self.temp_stack.iter().any(|block| {
                    block.temp_id == temp_id
                        && block.side == handle.side
                        && block.offset == handle.offset
                        && block.len == handle.len
                });
                if !is_live {
                    return Err(HunkError::StaleSlice);
                }
            }
        }

        Ok(handle.offset..end)
    }

    /// Check whether `[offset..end)` lies within the currently live permanent
    /// region of `side`.
    const fn is_in_permanent_bounds(&self, side: HunkSide, offset: usize, end: usize) -> bool {
        match side {
            HunkSide::Low => end <= self.low_permanent,
            HunkSide::High => offset >= self.total_size.saturating_sub(self.high_permanent),
        }
    }
}

/// Configuration sizes for [`EngineMemory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineMemoryConfig {
    /// Total capacity of the dual-ended [`Hunk`] arena in bytes.
    pub hunk_bytes: usize,
    /// Budget of the main [`MemZone`] in bytes (`com_zoneMegs`).
    pub main_zone_bytes: usize,
    /// Budget of the small [`MemZone`] in bytes (`s_smallZoneTotal`).
    pub small_zone_bytes: usize,
}

impl EngineMemoryConfig {
    /// Create a configuration matching Quake III Arena defaults (`56 MiB` hunk,
    /// `24 MiB` main zone, `512 KiB` small zone).
    #[must_use]
    pub const fn q3a_defaults() -> Self {
        Self {
            hunk_bytes: DEFAULT_HUNK_MEGS * BYTES_PER_MIB,
            main_zone_bytes: DEFAULT_ZONE_MEGS * BYTES_PER_MIB,
            small_zone_bytes: DEFAULT_SMALL_ZONE_BYTES,
        }
    }

    /// Create a configuration matching ioquake3 defaults in
    /// `code/qcommon/common.c` (`128 MiB` hunk, `48 MiB` main zone,
    /// `512 KiB` small zone).
    #[must_use]
    pub const fn ioq3_defaults() -> Self {
        Self {
            hunk_bytes: IOQ3_DEFAULT_HUNK_MEGS * BYTES_PER_MIB,
            main_zone_bytes: IOQ3_DEFAULT_ZONE_MEGS * BYTES_PER_MIB,
            small_zone_bytes: DEFAULT_SMALL_ZONE_BYTES,
        }
    }

    /// Build a configuration from mebibyte counts for hunk and main zone, plus
    /// the standard 512 KiB small zone.
    #[must_use]
    pub const fn from_megs(hunk_megs: usize, zone_megs: usize) -> Self {
        Self {
            hunk_bytes: hunk_megs.saturating_mul(BYTES_PER_MIB),
            main_zone_bytes: zone_megs.saturating_mul(BYTES_PER_MIB),
            small_zone_bytes: DEFAULT_SMALL_ZONE_BYTES,
        }
    }
}

impl Default for EngineMemoryConfig {
    fn default() -> Self {
        Self::q3a_defaults()
    }
}

/// Unified engine memory subsystem combining the dual-ended [`Hunk`] arena,
/// the main dynamic [`MemZone`], and the small [`MemZone`].
#[derive(Debug)]
pub struct EngineMemory {
    /// Dual-ended permanent and temporary hunk arena.
    pub hunk: Hunk,
    /// Primary tagged dynamic memory zone (`mainzone`).
    pub main_zone: MemZone,
    /// Secondary zone reserved for small strings and structures (`smallzone`).
    pub small_zone: MemZone,
}

impl EngineMemory {
    /// Create an [`EngineMemory`] instance with default Quake III Arena sizes
    /// (`56 MiB` hunk, `24 MiB` main zone, `512 KiB` small zone).
    #[must_use]
    pub fn new() -> Self {
        Self::from_config(EngineMemoryConfig::default())
    }

    /// Create an [`EngineMemory`] instance from an explicit
    /// [`EngineMemoryConfig`].
    #[must_use]
    pub fn from_config(config: EngineMemoryConfig) -> Self {
        Self::with_sizes(
            config.hunk_bytes,
            config.main_zone_bytes,
            config.small_zone_bytes,
        )
    }

    /// Create an [`EngineMemory`] instance with explicit byte sizes for each
    /// memory pool.
    #[must_use]
    pub fn with_sizes(hunk_bytes: usize, main_zone_bytes: usize, small_zone_bytes: usize) -> Self {
        Self {
            hunk: Hunk::new(hunk_bytes),
            main_zone: MemZone::new(main_zone_bytes),
            small_zone: MemZone::new(small_zone_bytes),
        }
    }

    /// Borrow the zone responsible for `tag` (`TAG_SMALL` routes to
    /// `small_zone`; all other tags route to `main_zone`).
    #[must_use]
    pub const fn zone_for_tag(&self, tag: MemTag) -> &MemZone {
        match tag {
            MemTag::Small => &self.small_zone,
            MemTag::Free | MemTag::General | MemTag::Botlib | MemTag::Renderer | MemTag::Static => {
                &self.main_zone
            }
        }
    }

    /// Mutably borrow the zone responsible for `tag` (`TAG_SMALL` routes to
    /// `small_zone`; all other tags route to `main_zone`).
    #[must_use]
    pub const fn zone_for_tag_mut(&mut self, tag: MemTag) -> &mut MemZone {
        match tag {
            MemTag::Small => &mut self.small_zone,
            MemTag::Free | MemTag::General | MemTag::Botlib | MemTag::Renderer | MemTag::Static => {
                &mut self.main_zone
            }
        }
    }

    /// Free all allocations matching `tag` in the corresponding zone
    /// (`Z_FreeTags`), returning the number of bytes reclaimed.
    pub fn z_free_tags(&mut self, tag: MemTag) -> usize {
        self.zone_for_tag_mut(tag).free_tags(tag)
    }

    /// Return the remaining free bytes in `main_zone` (`Z_AvailableMemory`).
    #[must_use]
    pub const fn z_available_memory(&self) -> usize {
        self.main_zone.available_memory()
    }

    /// Format the Quake III Arena `meminfo` diagnostic report (`Com_Meminfo_f`).
    #[must_use]
    pub fn format_meminfo(&self) -> String {
        let hunk = self.hunk.stats();
        let main = self.main_zone.stats();
        let small = self.small_zone.stats();
        let other_bytes = main
            .allocated_bytes
            .saturating_sub(main.botlib_bytes.saturating_add(main.renderer_bytes));

        let mut out = String::with_capacity(512);
        let _ = writeln!(out, "{:8} bytes total hunk", hunk.total_size);
        let _ = writeln!(out, "{:8} bytes total zone", main.capacity_bytes);
        let _ = writeln!(out);
        let _ = writeln!(out, "{:8} low mark", hunk.low_mark);
        let _ = writeln!(out, "{:8} low permanent", hunk.low_permanent);
        if hunk.low_temp != hunk.low_permanent {
            let _ = writeln!(out, "{:8} low temp", hunk.low_temp);
        }
        let _ = writeln!(out, "{:8} low tempHighwater", hunk.low_temp_highwater);
        let _ = writeln!(out);
        let _ = writeln!(out, "{:8} high mark", hunk.high_mark);
        let _ = writeln!(out, "{:8} high permanent", hunk.high_permanent);
        if hunk.high_temp != hunk.high_permanent {
            let _ = writeln!(out, "{:8} high temp", hunk.high_temp);
        }
        let _ = writeln!(out, "{:8} high tempHighwater", hunk.high_temp_highwater);
        let _ = writeln!(out);
        let _ = writeln!(out, "{:8} total hunk in use", hunk.total_in_use);
        let _ = writeln!(out, "{:8} unused highwater", hunk.unused_highwater);
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "{:8} bytes in {} zone blocks",
            main.allocated_bytes, main.active_blocks
        );
        let _ = writeln!(
            out,
            "        {:8} bytes in dynamic botlib",
            main.botlib_bytes
        );
        let _ = writeln!(
            out,
            "        {:8} bytes in dynamic renderer",
            main.renderer_bytes
        );
        let _ = writeln!(out, "        {other_bytes:8} bytes in dynamic other");
        let _ = writeln!(
            out,
            "        {:8} bytes in small Zone memory",
            small.allocated_bytes
        );
        out
    }
}

impl Default for EngineMemory {
    fn default() -> Self {
        Self::new()
    }
}

/// Round `value` up to a multiple of power-of-two `align`.
const fn align_up(value: usize, align: usize) -> Option<usize> {
    let mask = align - 1;
    match value.checked_add(mask) {
        Some(sum) => Some(sum & !mask),
        None => None,
    }
}

/// Round `value` down to a multiple of power-of-two `align`.
const fn align_down(value: usize, align: usize) -> usize {
    value & !(align - 1)
}
