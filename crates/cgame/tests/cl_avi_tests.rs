//! Integration tests for `ioq3_cgame::cl_avi` (RIFF/AVI recorder and `cl_scrn.c`
//! debug graph, screen-field routing, and 2D text helpers).

use std::fmt;
use std::io::{self, Cursor, Seek, SeekFrom, Write};

use ioq3_cgame::cg_draw::{BIGCHAR_WIDTH, GLYPH_CELL_UV, Q3_COLORS};
use ioq3_cgame::cl_avi::{
    AUDIO_CHUNK_ID, AVI_INDEX_ENTRY_SIZE, AVI_MAIN_HEADER_FLAGS, AVIIF_KEYFRAME, AviConfig,
    AviError, AviIndexEntry, AviRecorder, AviVideoCodec, CinematicPresence, ColorEscapeMode,
    ColorForceMode, DEBUG_GRAPH_SAMPLES, DebugGraph, DebugGraphConfig, DebugGraphSample,
    MAX_AVI_SIZE, ScreenContext, ScreenFieldAction, ScreenStringOptions, UiFullscreenFlag,
    UiPresence, VIDEO_CHUNK_ID, WAV_FORMAT_PCM, adjust_from_640, avi_bgr24_frame_size,
    avi_padded_row_bytes, convert_rgba_to_bgr24_padded, decide_screen_field, draw_big_string,
    draw_big_string_color, draw_pic, draw_small_string_ext, fill_rect, get_big_string_width,
    scr_strlen, should_clear_widescreen_sides,
};
use ioq3_cgame::cl_main::ConnState;
use ioq3_renderer::types::{
    EntityLight, GlConfig, MarkFragment, Orientation, PolyVert, QHandle, RefDef, RefEntity,
    RefExport, StereoFrame,
};

// =============================================================================
// Generic & RIFF / AVI Binary Inspection Helpers
// =============================================================================

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: unexpected Err({err:?})"),
    }
}

fn read_fourcc(data: &[u8], offset: usize) -> [u8; 4] {
    let slice = &data[offset..offset + 4];
    [slice[0], slice[1], slice[2], slice[3]]
}

fn read_u32_le(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_u16_le(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

#[derive(Debug)]
struct ParsedChunk<'a> {
    id: [u8; 4],
    /// Offset of the 8-byte chunk header from the start of the container buffer.
    header_offset: usize,
    payload: &'a [u8],
}

/// Parses sequential RIFF subchunks inside `slice` starting at `base_offset` within the full file,
/// verifying 2-byte RIFF alignment and zero-valued pad bytes on odd-length chunks.
fn parse_riff_subchunks(slice: &[u8], base_offset: usize) -> Vec<ParsedChunk<'_>> {
    let mut chunks = Vec::new();
    let mut pos = 0_usize;
    while pos < slice.len() {
        assert!(
            pos + 8 <= slice.len(),
            "truncated RIFF chunk header at relative offset {pos}"
        );
        let id = read_fourcc(slice, pos);
        let size = usize::try_from(read_u32_le(slice, pos + 4)).unwrap_or(usize::MAX);
        assert!(
            pos + 8 + size <= slice.len(),
            "RIFF chunk {:?} at {pos} with size {size} exceeds container bounds {}",
            std::str::from_utf8(&id),
            slice.len()
        );
        let payload = &slice[pos + 8..pos + 8 + size];
        let pad = size & 1;
        if pad == 1 {
            assert!(
                pos + 8 + size < slice.len(),
                "missing 2-byte RIFF pad byte after odd-length chunk {:?}",
                std::str::from_utf8(&id)
            );
            assert_eq!(
                slice[pos + 8 + size],
                0,
                "RIFF pad byte after odd-length chunk must be 0x00"
            );
        }
        chunks.push(ParsedChunk {
            id,
            header_offset: base_offset + pos,
            payload,
        });
        pos += 8 + size + pad;
    }
    chunks
}

fn parse_idx1_entries(payload: &[u8]) -> Vec<AviIndexEntry> {
    assert_eq!(
        payload.len() % AVI_INDEX_ENTRY_SIZE,
        0,
        "idx1 payload length {} must be a multiple of 16",
        payload.len()
    );
    let (records, _) = payload.as_chunks::<AVI_INDEX_ENTRY_SIZE>();
    records
        .iter()
        .map(|entry| AviIndexEntry {
            chunk_id: read_fourcc(entry, 0),
            flags: read_u32_le(entry, 4),
            offset: read_u32_le(entry, 8),
            size: read_u32_le(entry, 12),
        })
        .collect()
}

fn make_rgba_frame(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let pixels = usize::try_from(width * height).unwrap_or(0);
    let mut rgba = Vec::with_capacity(pixels * 4);
    for idx in 0..pixels {
        let lo = u8::try_from(idx % 251).unwrap_or(0);
        rgba.push(seed.wrapping_add(lo)); // R
        rgba.push(seed.wrapping_mul(3).wrapping_add(lo)); // G
        rgba.push(seed.wrapping_mul(7).wrapping_add(lo)); // B
        rgba.push(255); // A
    }
    rgba
}

struct FailingWriter;

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("simulated disk full"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for FailingWriter {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Ok(0)
    }
}

// =============================================================================
// Mock RefExport for Screen & Debug Graph Tests
// =============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
struct PicCall {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s1: f32,
    t1: f32,
    s2: f32,
    t2: f32,
    shader: QHandle,
    color: Option<[f32; 4]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RenderEvent {
    SetColor(Option<[f32; 4]>),
    DrawPic(PicCall),
}

#[derive(Debug, Default)]
struct MockRefExport {
    active_color: Option<[f32; 4]>,
    events: Vec<RenderEvent>,
}

impl MockRefExport {
    fn new() -> Self {
        Self::default()
    }

    fn pic_calls(&self) -> Vec<PicCall> {
        self.events
            .iter()
            .filter_map(|ev| match *ev {
                RenderEvent::DrawPic(pic) => Some(pic),
                RenderEvent::SetColor(_) => None,
            })
            .collect()
    }

    fn color_calls(&self) -> Vec<Option<[f32; 4]>> {
        self.events
            .iter()
            .filter_map(|ev| match *ev {
                RenderEvent::SetColor(color) => Some(color),
                RenderEvent::DrawPic(_) => None,
            })
            .collect()
    }
}

impl RefExport for MockRefExport {
    fn begin_registration(&mut self) -> GlConfig {
        GlConfig::default()
    }
    fn register_model(&mut self, _name: &str) -> QHandle {
        QHandle::new(1)
    }
    fn register_skin(&mut self, _name: &str) -> QHandle {
        QHandle::new(2)
    }
    fn register_shader(&mut self, _name: &str) -> QHandle {
        QHandle::new(3)
    }
    fn register_shader_no_mip(&mut self, _name: &str) -> QHandle {
        QHandle::new(4)
    }
    fn load_world(&mut self, _name: &str) {}
    fn end_registration(&mut self) {}
    fn clear_scene(&mut self) {}
    fn add_ref_entity_to_scene(&mut self, _entity: &RefEntity) {}
    fn add_poly_to_scene(&mut self, _shader: QHandle, _verts: &[PolyVert]) {}
    fn light_for_point(&self, _point: [f32; 3]) -> Option<EntityLight> {
        None
    }
    fn add_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn add_additive_light_to_scene(&mut self, _org: [f32; 3], _intensity: f32, _rgb: [f32; 3]) {}
    fn render_scene(&mut self, _refdef: &RefDef) {}

    fn set_color(&mut self, rgba: Option<[f32; 4]>) {
        self.active_color = rgba;
        self.events.push(RenderEvent::SetColor(rgba));
    }

    fn draw_stretch_pic(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        s1: f32,
        t1: f32,
        s2: f32,
        t2: f32,
        shader: QHandle,
    ) {
        self.events.push(RenderEvent::DrawPic(PicCall {
            x,
            y,
            w,
            h,
            s1,
            t1,
            s2,
            t2,
            shader,
            color: self.active_color,
        }));
    }

    fn begin_frame(&mut self, _stereo_frame: StereoFrame) {}
    fn end_frame(&mut self) -> (i32, i32) {
        (0, 0)
    }
    fn mark_fragments(
        &self,
        _points: &[[f32; 3]],
        _projection: [f32; 3],
        _max_points: usize,
        _max_fragments: usize,
    ) -> (Vec<[f32; 3]>, Vec<MarkFragment>) {
        (Vec::new(), Vec::new())
    }
    fn lerp_tag(
        &self,
        _model: QHandle,
        _start_frame: i32,
        _end_frame: i32,
        _frac: f32,
        _tag_name: &str,
    ) -> Option<Orientation> {
        None
    }
    fn model_bounds(&self, _model: QHandle) -> Option<([f32; 3], [f32; 3])> {
        None
    }
    fn remap_shader(&mut self, _old_shader: &str, _new_shader: &str, _time_offset: &str) {}
    fn in_pvs(&self, _p1: [f32; 3], _p2: [f32; 3]) -> bool {
        false
    }
}

fn assert_f32_near(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "{label}: expected {expected}, got {actual}"
    );
}

fn assert_rgba_near(actual: [f32; 4], expected: [f32; 4], label: &str) {
    for (idx, (a, e)) in actual.into_iter().zip(expected).enumerate() {
        assert!(
            (a - e).abs() < 1e-4,
            "{label} channel[{idx}]: expected {e}, got {a} (full={actual:?})"
        );
    }
}

// =============================================================================
// AviRecorder Assertion Helpers
// =============================================================================

fn assert_uncompressed_video_and_audio_hdrl(hdrl_chunk: &ParsedChunk<'_>) {
    assert_eq!(&hdrl_chunk.id, b"LIST", "first chunk must be LIST");
    assert_eq!(
        &read_fourcc(hdrl_chunk.payload, 0),
        b"hdrl",
        "first LIST must be hdrl"
    );
    let hdrl_chunks = parse_riff_subchunks(&hdrl_chunk.payload[4..], hdrl_chunk.header_offset + 12);
    assert_eq!(
        hdrl_chunks.len(),
        3,
        "hdrl must contain avih + video strl + audio strl"
    );

    let avih = &hdrl_chunks[0];
    assert_eq!(&avih.id, b"avih", "first hdrl subchunk must be avih");
    assert_eq!(avih.payload.len(), 56, "avih payload must be 56 bytes");
    assert_eq!(read_u32_le(avih.payload, 0), 40_000, "25fps microsec");
    assert_eq!(read_u32_le(avih.payload, 4), 64 * 25, "dwMaxBytesPerSec");
    assert_eq!(
        read_u32_le(avih.payload, 12),
        AVI_MAIN_HEADER_FLAGS,
        "dwFlags HAS_INDEX | IS_INTERLEAVED"
    );
    assert_eq!(read_u32_le(avih.payload, 16), 5, "avih dwTotalFrames == 5");
    assert_eq!(read_u32_le(avih.payload, 24), 2, "avih dwStreams == 2");
    assert_eq!(read_u32_le(avih.payload, 28), 64, "dwSuggestedBufferSize");
    assert_eq!(read_u32_le(avih.payload, 32), 5, "avih dwWidth == 5");
    assert_eq!(read_u32_le(avih.payload, 36), 4, "avih dwHeight == 4");

    assert_video_strl_bgr24(&hdrl_chunks[1]);
    assert_audio_strl_pcm(&hdrl_chunks[2]);
}

fn assert_video_strl_bgr24(strl_chunk: &ParsedChunk<'_>) {
    assert_eq!(&strl_chunk.id, b"LIST", "video strl must be LIST");
    assert_eq!(
        &read_fourcc(strl_chunk.payload, 0),
        b"strl",
        "video list type must be strl"
    );
    let parts = parse_riff_subchunks(&strl_chunk.payload[4..], strl_chunk.header_offset + 12);
    assert_eq!(parts.len(), 2, "video strl must have strh and strf");

    let header = &parts[0];
    assert_eq!(&header.id, b"strh", "video stream header must be strh");
    assert_eq!(header.payload.len(), 56, "video strh must be 56 bytes");
    assert_eq!(&read_fourcc(header.payload, 0), b"vids", "fccType vids");
    assert_eq!(read_u32_le(header.payload, 4), 0, "fccHandler BI_RGB");
    assert_eq!(read_u32_le(header.payload, 20), 1, "video dwScale == 1");
    assert_eq!(read_u32_le(header.payload, 24), 25, "video dwRate == 25");
    assert_eq!(read_u32_le(header.payload, 32), 5, "video dwLength == 5");
    assert_eq!(read_u32_le(header.payload, 36), 64, "video buffer size");
    assert_eq!(read_u32_le(header.payload, 40), u32::MAX, "quality -1");
    assert_eq!(read_u16_le(header.payload, 52), 5, "rcFrame.right == 5");
    assert_eq!(read_u16_le(header.payload, 54), 4, "rcFrame.bottom == 4");

    let format = &parts[1];
    assert_eq!(&format.id, b"strf", "video format chunk must be strf");
    assert_eq!(format.payload.len(), 40, "BITMAPINFOHEADER is 40 bytes");
    assert_eq!(read_u32_le(format.payload, 0), 40, "biSize == 40");
    assert_eq!(read_u32_le(format.payload, 4), 5, "biWidth == 5");
    assert_eq!(read_u32_le(format.payload, 8), 4, "biHeight == 4");
    assert_eq!(read_u16_le(format.payload, 12), 1, "biPlanes == 1");
    assert_eq!(read_u16_le(format.payload, 14), 24, "biBitCount == 24");
    assert_eq!(read_u32_le(format.payload, 16), 0, "biCompression BI_RGB");
    assert_eq!(read_u32_le(format.payload, 20), 64, "biSizeImage == 64");
}

fn assert_audio_strl_pcm(strl_chunk: &ParsedChunk<'_>) {
    assert_eq!(&strl_chunk.id, b"LIST", "audio strl must be LIST");
    assert_eq!(
        &read_fourcc(strl_chunk.payload, 0),
        b"strl",
        "audio list type must be strl"
    );
    let parts = parse_riff_subchunks(&strl_chunk.payload[4..], strl_chunk.header_offset + 12);
    assert_eq!(parts.len(), 2, "audio strl must have strh and strf");

    let header = &parts[0];
    assert_eq!(&header.id, b"strh", "audio stream header must be strh");
    assert_eq!(&read_fourcc(header.payload, 0), b"auds", "fccType auds");
    assert_eq!(read_u32_le(header.payload, 20), 4, "audio dwScale == 4");
    assert_eq!(read_u32_le(header.payload, 24), 44_100 * 4, "audio rate");
    assert_eq!(read_u32_le(header.payload, 32), 25, "audio dwLength == 25");
    assert_eq!(read_u32_le(header.payload, 44), 4, "dwSampleSize == 4");

    let format = &parts[1];
    assert_eq!(&format.id, b"strf", "audio format chunk must be strf");
    assert_eq!(format.payload.len(), 18, "WAVEFORMATEX is 18 bytes");
    assert_eq!(read_u16_le(format.payload, 0), WAV_FORMAT_PCM, "PCM tag");
    assert_eq!(read_u16_le(format.payload, 2), 2, "nChannels == 2");
    assert_eq!(read_u32_le(format.payload, 4), 44_100, "nSamplesPerSec");
    assert_eq!(read_u32_le(format.payload, 8), 44_100 * 4, "avg bytes/s");
    assert_eq!(read_u16_le(format.payload, 12), 4, "nBlockAlign == 4");
    assert_eq!(read_u16_le(format.payload, 14), 16, "wBitsPerSample == 16");
    assert_eq!(read_u16_le(format.payload, 16), 0, "cbSize == 0");
}

fn assert_idx1_matches_movi(
    avi: &[u8],
    movi_fourcc_offset: usize,
    movi_chunks: &[ParsedChunk<'_>],
    idx1_chunk: &ParsedChunk<'_>,
) {
    assert_eq!(&idx1_chunk.id, b"idx1", "third top chunk must be idx1");
    let entries = parse_idx1_entries(idx1_chunk.payload);
    assert_eq!(
        entries.len(),
        movi_chunks.len(),
        "idx1 entry count must match movi chunk count"
    );

    for (i, (entry, chunk)) in entries.iter().zip(movi_chunks.iter()).enumerate() {
        assert_eq!(entry.chunk_id, chunk.id, "idx1[{i}] chunk_id mismatch");
        let expected_flags = if chunk.id == VIDEO_CHUNK_ID {
            AVIIF_KEYFRAME
        } else {
            0
        };
        assert_eq!(entry.flags, expected_flags, "idx1[{i}] flags mismatch");

        let expected_offset =
            u32::try_from(chunk.header_offset - movi_fourcc_offset).unwrap_or(u32::MAX);
        assert_eq!(
            entry.offset, expected_offset,
            "idx1[{i}] offset must be relative to 'movi' FourCC"
        );
        let resolved_pos = movi_fourcc_offset + usize::try_from(entry.offset).unwrap_or(0);
        assert_eq!(
            read_fourcc(avi, resolved_pos),
            entry.chunk_id,
            "idx1[{i}] offset must point directly to chunk FourCC in file"
        );
        assert_eq!(
            read_u32_le(avi, resolved_pos + 4),
            entry.size,
            "idx1[{i}] size must match chunk header payload size"
        );
        assert_eq!(
            usize::try_from(entry.size).unwrap_or(0),
            chunk.payload.len(),
            "idx1[{i}] size must match unpadded payload byte count"
        );
    }
}

// =============================================================================
// AviRecorder Tests
// =============================================================================

#[test]
fn avi_recorder_five_rgba_frames_and_five_pcm_chunks_with_odd_padding() {
    // Use width = 5 (5*3 = 15 -> padded to 16 bytes per row) to exercise 4-byte DIB row padding
    // alongside odd-length PCM chunks to exercise 2-byte RIFF chunk padding.
    let config = AviConfig {
        width: 5,
        height: 4,
        framerate: 25,
        codec: AviVideoCodec::UncompressedBgr24,
        audio_rate: 44_100,
        audio_channels: 2,
        audio_bits_per_sample: 16,
        max_file_size_bytes: MAX_AVI_SIZE,
    };

    let mut recorder = must_ok(AviRecorder::new(config), "create AVI recorder");
    let expected_bgr_size = usize::try_from(avi_bgr24_frame_size(5, 4).unwrap_or(0)).unwrap_or(0);
    assert_eq!(
        expected_bgr_size, 64,
        "5x4 BGR24 with 4-byte row padding must be 16 * 4 = 64 bytes"
    );

    // Include odd-length PCM payloads (13 and 27 bytes) to validate 2-byte RIFF padding.
    let pcm_sizes = [16_usize, 13, 24, 27, 20];
    let mut expected_audio_bytes = 0_u64;
    let mut expected_frames_bgr = Vec::new();

    for (idx, &pcm_len) in pcm_sizes.iter().enumerate() {
        let seed = u8::try_from(idx + 1).unwrap_or(1);
        let rgba = make_rgba_frame(config.width, config.height, seed);
        expected_frames_bgr.push(must_ok(
            convert_rgba_to_bgr24_padded(&rgba, config.width, config.height),
            "convert RGBA frame",
        ));
        must_ok(recorder.write_video_frame_rgba(&rgba), "write RGBA frame");

        let pcm: Vec<u8> = (0..pcm_len)
            .map(|b| u8::try_from((b + idx * 17) & 0xff).unwrap_or(0))
            .collect();
        must_ok(recorder.write_audio_pcm(&pcm), "write PCM chunk");
        expected_audio_bytes += u64::try_from(pcm_len).unwrap_or(0);
    }

    assert_eq!(recorder.video_frame_count(), 5, "video_frame_count == 5");
    assert_eq!(recorder.audio_chunk_count(), 5, "audio_chunk_count == 5");
    assert_eq!(
        recorder.audio_bytes_written(),
        expected_audio_bytes,
        "audio_bytes_written must equal sum of PCM chunk lengths (100)"
    );

    let movi_offset = usize::try_from(recorder.movi_offset()).unwrap_or(0);
    let avi = must_ok(recorder.finish(), "finish AVI stream");

    assert_eq!(&read_fourcc(&avi, 0), b"RIFF", "must start with RIFF");
    assert_eq!(
        usize::try_from(read_u32_le(&avi, 4)).unwrap_or(0),
        avi.len() - 8,
        "RIFF size field must equal total file length minus 8"
    );
    assert_eq!(&read_fourcc(&avi, 8), b"AVI ", "RIFF form type 'AVI '");

    let top_chunks = parse_riff_subchunks(&avi[12..], 12);
    assert_eq!(top_chunks.len(), 3, "AVI must have hdrl, movi, idx1");
    assert_uncompressed_video_and_audio_hdrl(&top_chunks[0]);

    let movi = &top_chunks[1];
    assert_eq!(&movi.id, b"LIST", "second top chunk must be LIST");
    assert_eq!(movi.header_offset, movi_offset, "movi offset match");
    assert_eq!(&read_fourcc(movi.payload, 0), b"movi", "LIST type movi");
    let movi_chunks = parse_riff_subchunks(&movi.payload[4..], movi.header_offset + 12);
    assert_eq!(movi_chunks.len(), 10, "5 video + 5 audio = 10 movi chunks");

    for idx in 0..5 {
        let vid_chunk = &movi_chunks[idx * 2];
        assert_eq!(vid_chunk.id, VIDEO_CHUNK_ID, "video chunk {idx} is 00dc");
        assert_eq!(
            vid_chunk.payload,
            expected_frames_bgr[idx].as_slice(),
            "video chunk {idx} must match RGBA->BGR24 padded payload"
        );
        for row in 0..4 {
            assert_eq!(
                vid_chunk.payload[row * 16 + 15],
                0,
                "4-byte DIB scanline pad byte on row {row} must be 0"
            );
        }

        let aud_chunk = &movi_chunks[idx * 2 + 1];
        assert_eq!(aud_chunk.id, AUDIO_CHUNK_ID, "audio chunk {idx} is 01wb");
        assert_eq!(
            aud_chunk.payload.len(),
            pcm_sizes[idx],
            "audio chunk {idx} unpadded length must match input"
        );
    }

    assert_idx1_matches_movi(&avi, movi.header_offset + 8, &movi_chunks, &top_chunks[2]);
}

#[test]
fn avi_recorder_mjpeg_stream_without_audio_and_odd_jpeg_padding() {
    let config = AviConfig {
        width: 16,
        height: 8,
        framerate: 30,
        codec: AviVideoCodec::MotionJpeg,
        audio_rate: 0,
        audio_channels: 0,
        audio_bits_per_sample: 0,
        max_file_size_bytes: MAX_AVI_SIZE,
    };
    assert!(
        !config.has_audio(),
        "zero audio_rate must disable audio stream"
    );

    let mut recorder = must_ok(AviRecorder::new(config), "create MJPEG recorder");
    must_ok(
        recorder.write_audio_pcm(&[1, 2, 3, 4]),
        "disabled audio PCM write is no-op",
    );
    assert_eq!(
        recorder.audio_bytes_written(),
        0,
        "disabled audio must ignore PCM writes"
    );

    let jpeg_odd = [0xff_u8, 0xd8, 0xaa, 0xbb, 0xcc, 0xff, 0xd9]; // 7 bytes (odd)
    let jpeg_even = [0xff_u8, 0xd8, 0x11, 0x22, 0x33, 0x44, 0xff, 0xd9]; // 8 bytes
    let jpeg_large = [
        0xff_u8, 0xd8, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0xff, 0xd9,
    ]; // 11 bytes (odd)

    must_ok(recorder.write_video_frame_mjpeg(&jpeg_odd), "write frame 0");
    must_ok(
        recorder.write_video_frame_mjpeg(&jpeg_even),
        "write frame 1",
    );
    must_ok(
        recorder.write_video_frame_mjpeg(&jpeg_large),
        "write frame 2",
    );

    assert_eq!(recorder.video_frame_count(), 3, "3 MJPEG frames recorded");
    let avi = must_ok(recorder.finish(), "finish MJPEG AVI");

    assert_eq!(&read_fourcc(&avi, 0), b"RIFF", "RIFF header");
    assert_eq!(
        usize::try_from(read_u32_le(&avi, 4)).unwrap_or(0),
        avi.len() - 8,
        "RIFF size matches file len - 8"
    );

    let top = parse_riff_subchunks(&avi[12..], 12);
    assert_eq!(top.len(), 3, "hdrl + movi + idx1");

    let hdrl = parse_riff_subchunks(&top[0].payload[4..], top[0].header_offset + 12);
    assert_eq!(hdrl.len(), 2, "video-only hdrl must have avih + 1 strl");
    assert_eq!(read_u32_le(hdrl[0].payload, 16), 3, "dwTotalFrames == 3");
    assert_eq!(read_u32_le(hdrl[0].payload, 24), 1, "dwStreams == 1");
    assert_eq!(read_u32_le(hdrl[0].payload, 28), 11, "largest frame == 11");

    let strl = parse_riff_subchunks(&hdrl[1].payload[4..], hdrl[1].header_offset + 12);
    assert_eq!(
        &read_fourcc(strl[0].payload, 4),
        b"MJPG",
        "video strh fccHandler must be MJPG"
    );
    assert_eq!(
        &read_fourcc(strl[1].payload, 16),
        b"MJPG",
        "BITMAPINFOHEADER biCompression must be MJPG"
    );
    assert_eq!(
        read_u32_le(strl[1].payload, 20),
        16 * 8,
        "MJPEG biSizeImage matches cl_avi.c width * height"
    );

    let movi_chunks = parse_riff_subchunks(&top[1].payload[4..], top[1].header_offset + 12);
    assert_eq!(movi_chunks.len(), 3, "3 video chunks in movi");
    assert_eq!(movi_chunks[0].payload, &jpeg_odd, "frame 0 JPEG payload");
    assert_eq!(movi_chunks[1].payload, &jpeg_even, "frame 1 JPEG payload");
    assert_eq!(movi_chunks[2].payload, &jpeg_large, "frame 2 JPEG payload");
    assert_eq!(
        movi_chunks[1].header_offset - movi_chunks[0].header_offset,
        8 + 7 + 1,
        "odd MJPEG chunk must be padded to 2-byte boundary before next chunk"
    );

    assert_idx1_matches_movi(&avi, top[1].header_offset + 8, &movi_chunks, &top[2]);
}

#[test]
fn avi_recorder_size_limit_guard_exact_boundary_and_clean_split() {
    // Video-only MJPEG header is 212 (movi_offset) + 12 ("LIST" + size + "movi") = 224 bytes.
    // Adding one 9-byte MJPEG frame:
    //   chunk = 8 + 9 + 1 (pad) = 18 bytes
    //   idx1  = 8 + 1 * 16 = 24 bytes
    //   exact finalized size for 1 frame = 224 + 18 + 24 = 266 bytes.
    // Adding a second 9-byte frame needs +18 (chunk) + 16 (idx1 entry) = 300 bytes.
    let frame = [0xff_u8, 0xd8, 1, 2, 3, 4, 5, 0xff, 0xd9];
    assert_eq!(frame.len(), 9, "test frame must be 9 bytes");

    let config = AviConfig {
        width: 4,
        height: 4,
        framerate: 30,
        codec: AviVideoCodec::MotionJpeg,
        audio_rate: 0,
        audio_channels: 0,
        audio_bits_per_sample: 0,
        max_file_size_bytes: 299, // Fits 1 frame (266 <= 299), rejects 2nd frame (300 > 299).
    };

    let mut recorder = must_ok(AviRecorder::new(config), "create bounded recorder");
    assert!(
        !recorder.would_exceed_limit(frame.len()),
        "first frame (266 bytes total) must fit within 299-byte limit"
    );
    must_ok(
        recorder.write_video_frame_mjpeg(&frame),
        "first frame fits within size limit",
    );

    assert!(
        recorder.would_exceed_limit(frame.len()),
        "second frame (300 bytes total) must report would_exceed_limit == true"
    );
    assert_eq!(
        recorder.write_video_frame_mjpeg(&frame),
        Err(AviError::SizeLimitExceeded),
        "second frame write must fail with SizeLimitExceeded"
    );

    // Recorder remains valid so caller can close/split the AVI cleanly.
    assert_eq!(
        recorder.video_frame_count(),
        1,
        "failed write must not increment video_frame_count"
    );
    let avi = must_ok(recorder.finish(), "finish split AVI");
    assert_eq!(
        avi.len(),
        266,
        "finalized split AVI must be exact projected 266 bytes"
    );
    assert!(
        u64::try_from(avi.len()).unwrap_or(u64::MAX) <= config.max_file_size_bytes,
        "finalized AVI length must respect max_file_size_bytes"
    );

    // Verify exact 1-byte acceptance boundary at max_file_size_bytes == 300.
    let config_exact = AviConfig {
        max_file_size_bytes: 300,
        ..config
    };
    let mut rec_exact = must_ok(AviRecorder::new(config_exact), "create exact recorder");
    must_ok(rec_exact.write_video_frame_mjpeg(&frame), "write frame 0");
    assert!(
        !rec_exact.would_exceed_limit(frame.len()),
        "second frame must fit at exact 300-byte boundary"
    );
    must_ok(rec_exact.write_video_frame_mjpeg(&frame), "write frame 1");
    let avi_exact = must_ok(rec_exact.finish(), "finish exact two-frame AVI");
    assert_eq!(
        avi_exact.len(),
        300,
        "two-frame AVI must match exact 300-byte boundary"
    );
}

#[test]
fn avi_recorder_validation_errors_for_dimensions_framerate_and_frame_size() {
    assert_eq!(
        AviRecorder::new(AviConfig {
            width: 0,
            ..AviConfig::default()
        })
        .err(),
        Some(AviError::InvalidDimensions),
        "zero width must return InvalidDimensions"
    );
    assert_eq!(
        AviRecorder::new(AviConfig {
            height: 0,
            ..AviConfig::default()
        })
        .err(),
        Some(AviError::InvalidDimensions),
        "zero height must return InvalidDimensions"
    );
    assert_eq!(
        AviRecorder::new(AviConfig {
            width: u32::from(u16::MAX) + 1,
            ..AviConfig::default()
        })
        .err(),
        Some(AviError::InvalidDimensions),
        "width > u16::MAX must return InvalidDimensions"
    );
    assert_eq!(
        AviRecorder::new(AviConfig {
            framerate: 0,
            ..AviConfig::default()
        })
        .err(),
        Some(AviError::InvalidFramerate),
        "zero framerate must return InvalidFramerate"
    );

    let raw_cfg = AviConfig {
        width: 4,
        height: 2,
        framerate: 30,
        codec: AviVideoCodec::UncompressedBgr24,
        ..AviConfig::default()
    };
    let mut raw_rec = must_ok(AviRecorder::new(raw_cfg), "create raw recorder");
    assert_eq!(
        raw_rec.write_video_frame_rgba(&[0_u8; 10]),
        Err(AviError::InvalidFrameSize),
        "short RGBA buffer must return InvalidFrameSize"
    );
    assert_eq!(
        raw_rec.write_video_frame_mjpeg(&[0xff, 0xd8, 0xff, 0xd9]),
        Err(AviError::InvalidFrameSize),
        "MJPEG write on UncompressedBgr24 recorder must return InvalidFrameSize"
    );

    let mjpeg_cfg = AviConfig {
        codec: AviVideoCodec::MotionJpeg,
        ..raw_cfg
    };
    let mut mjpeg_rec = must_ok(AviRecorder::new(mjpeg_cfg), "create mjpeg recorder");
    assert_eq!(
        mjpeg_rec.write_video_frame_rgba(&[0_u8; 4 * 2 * 4]),
        Err(AviError::InvalidFrameSize),
        "RGBA write on MotionJpeg recorder must return InvalidFrameSize"
    );
    assert_eq!(
        mjpeg_rec.write_video_frame_mjpeg(&[]),
        Err(AviError::InvalidFrameSize),
        "empty MJPEG slice must return InvalidFrameSize"
    );
}

#[test]
fn avi_recorder_already_closed_custom_writer_and_io_error_display() {
    let raw_cfg = AviConfig {
        width: 4,
        height: 2,
        framerate: 30,
        codec: AviVideoCodec::UncompressedBgr24,
        ..AviConfig::default()
    };
    let mut raw_rec = must_ok(AviRecorder::new(raw_cfg), "create recorder");
    must_ok(raw_rec.close(), "close recorder");
    assert!(raw_rec.is_closed(), "is_closed must be true after close()");
    assert_eq!(
        raw_rec.write_video_frame_rgba(&[0_u8; 4 * 2 * 4]),
        Err(AviError::AlreadyClosed),
        "RGBA write after close must return AlreadyClosed"
    );
    assert_eq!(
        raw_rec.write_video_frame_mjpeg(&[1, 2]),
        Err(AviError::AlreadyClosed),
        "MJPEG write after close must return AlreadyClosed"
    );
    assert_eq!(
        raw_rec.write_audio_pcm(&[1, 2, 3, 4]),
        Err(AviError::AlreadyClosed),
        "audio write after close must return AlreadyClosed"
    );
    assert_eq!(
        raw_rec.close(),
        Err(AviError::AlreadyClosed),
        "second close() must return AlreadyClosed"
    );
    assert_eq!(
        raw_rec.finish(),
        Err(AviError::AlreadyClosed),
        "finish() after close() must return AlreadyClosed"
    );

    let mjpeg_cfg = AviConfig {
        codec: AviVideoCodec::MotionJpeg,
        ..raw_cfg
    };
    let mut custom = must_ok(
        AviRecorder::with_writer(Cursor::new(Vec::new()), mjpeg_cfg),
        "create custom writer recorder",
    );
    must_ok(
        custom.write_video_frame_mjpeg(&[0xff, 0xd8, 0xff, 0xd9]),
        "write MJPEG to custom writer",
    );
    let cursor = must_ok(custom.finish_into_writer(), "finish custom writer");
    assert_eq!(
        &cursor.get_ref()[0..4],
        b"RIFF",
        "finish_into_writer must produce finalized RIFF data"
    );

    let io_err = AviRecorder::with_writer(FailingWriter, mjpeg_cfg).err();
    assert!(
        matches!(io_err, Some(AviError::IoError(ref msg)) if msg.contains("simulated disk full")),
        "failing writer must produce AviError::IoError, got {io_err:?}"
    );

    let variants = [
        AviError::InvalidDimensions,
        AviError::InvalidFramerate,
        AviError::InvalidFrameSize,
        AviError::SizeLimitExceeded,
        AviError::AlreadyClosed,
        AviError::IoError(String::from("boom")),
    ];
    for err in variants {
        let dyn_err: &dyn std::error::Error = &err;
        assert!(
            !dyn_err.to_string().is_empty(),
            "Display output for {err:?} must be non-empty"
        );
    }
}

#[test]
fn avi_rgba_to_bgr24_row_padding_and_channel_swap() {
    assert_eq!(
        avi_padded_row_bytes(1),
        Some(4),
        "width 1 (3 bytes) pads to 4"
    );
    assert_eq!(
        avi_padded_row_bytes(2),
        Some(8),
        "width 2 (6 bytes) pads to 8"
    );
    assert_eq!(
        avi_padded_row_bytes(3),
        Some(12),
        "width 3 (9 bytes) pads to 12"
    );
    assert_eq!(
        avi_padded_row_bytes(4),
        Some(12),
        "width 4 (12 bytes) needs no padding"
    );

    // 2x2 RGBA frame -> 2 rows * 8 bytes = 16 bytes.
    let rgba = [
        10, 20, 30, 255, 40, 50, 60, 128, // row 0
        70, 80, 90, 0, 100, 110, 120, 64, // row 1
    ];
    let bgr = must_ok(
        convert_rgba_to_bgr24_padded(&rgba, 2, 2),
        "convert 2x2 RGBA to BGR24",
    );
    assert_eq!(
        bgr,
        vec![
            30, 20, 10, 60, 50, 40, 0, 0, // row 0 (BGR + 2 pad bytes)
            90, 80, 70, 120, 110, 100, 0, 0, // row 1 (BGR + 2 pad bytes)
        ],
        "RGBA must convert to BGR24 with zero-filled 4-byte scanline padding"
    );
}

// =============================================================================
// DebugGraph Tests (`cl_scrn.c`)
// =============================================================================

#[test]
fn debug_graph_ring_wraparound_preserves_latest_1024_samples() {
    let mut graph = DebugGraph::new();
    assert_eq!(
        graph.current_index(),
        0,
        "fresh DebugGraph cursor starts at 0"
    );
    assert_eq!(
        graph.total_pushed(),
        0,
        "fresh DebugGraph has 0 samples pushed"
    );

    // Push 1500 samples (> 1024) to wrap past slot 0.
    for i in 0_i32..1500 {
        graph.push(f32::from(u16::try_from(i).unwrap_or(0)), i % 8);
    }

    assert_eq!(
        graph.total_pushed(),
        1500,
        "total_pushed must record all 1500 writes"
    );
    assert_eq!(
        graph.current_index(),
        1500 % DEBUG_GRAPH_SAMPLES,
        "current_index must wrap modulo 1024"
    );

    assert_eq!(
        graph.recent(0),
        DebugGraphSample {
            value: 1499.0,
            color: 1499 % 8,
        },
        "recent(0) must return last pushed sample"
    );
    assert_eq!(
        graph.recent(DEBUG_GRAPH_SAMPLES - 1),
        DebugGraphSample {
            value: 476.0,
            color: 476 % 8,
        },
        "recent(1023) must return oldest retained sample after wraparound"
    );
    assert_eq!(
        graph.recent(DEBUG_GRAPH_SAMPLES),
        graph.recent(0),
        "recent(1024) must wrap identically to recent(0)"
    );
    assert_eq!(
        graph.sample_at(DEBUG_GRAPH_SAMPLES),
        None,
        "out-of-bounds sample_at(1024) must return None"
    );

    graph.clear();
    assert_eq!(graph.current_index(), 0, "clear resets cursor");
    assert_eq!(graph.total_pushed(), 0, "clear resets total_pushed");
    assert_eq!(
        graph.recent(0),
        DebugGraphSample::default(),
        "clear zeroes samples"
    );
}

#[test]
fn debug_graph_draw_emits_background_and_bars_matching_cl_scrn() {
    let mut graph = DebugGraph::new();
    // Push 4 distinct samples (oldest -> newest):
    // age 3:  0.0  -> h = 0
    // age 2: -1.0  -> (-1*2 + 0) = -2 -> wraps modulo 32 to 30
    // age 1: 20.0  -> (20*2 + 0) = 40 -> 40 % 32 = 8
    // age 0:  5.0  -> (5*2  + 0) = 10 -> 10 % 32 = 10
    graph.push(0.0, 0);
    graph.push(-1.0, 1);
    graph.push(20.0, 2);
    graph.push_sample(DebugGraphSample {
        value: 5.0,
        color: 3,
    });

    let white = QHandle::new(77);
    let config = DebugGraphConfig {
        vid_width: 4,
        vid_height: 480,
        graph_height: 32,
        graph_scale: 2,
        graph_shift: 0,
        white_shader: white,
    };

    let mut renderer = MockRefExport::new();
    let count = graph.draw(&mut renderer, &config);
    assert_eq!(count, 5, "draw must emit 1 background + 4 bars = 5 calls");
    assert_eq!(
        renderer.color_calls(),
        vec![Some(Q3_COLORS[0]), None],
        "draw must set black for background then reset to None for bars"
    );

    let pics = renderer.pic_calls();
    assert_eq!(
        pics.len(),
        5,
        "renderer must record 5 draw_stretch_pic calls"
    );
    assert_f32_near(pics[0].x, 0.0, "bg x");
    assert_f32_near(pics[0].y, 448.0, "bg y");
    assert_f32_near(pics[0].w, 4.0, "bg w");
    assert_f32_near(pics[0].h, 32.0, "bg h");
    assert_eq!(pics[0].shader, white, "bg uses white shader");
    assert_eq!(pics[0].color, Some(Q3_COLORS[0]), "bg drawn in black");

    // Bars drawn right-to-left: a=0 at x=3, a=1 at x=2, a=2 at x=1, a=3 at x=0.
    let expected_bars = [(3.0_f32, 10.0_f32), (2.0, 8.0), (1.0, 30.0), (0.0, 0.0)];
    for (idx, (exp_x, exp_h)) in expected_bars.into_iter().enumerate() {
        let bar = pics[idx + 1];
        assert_f32_near(bar.x, exp_x, "bar x");
        assert_f32_near(bar.y, 480.0 - exp_h, "bar y");
        assert_f32_near(bar.w, 1.0, "bar width is 1px");
        assert_f32_near(bar.h, exp_h, "bar height");
        assert_eq!(bar.shader, white, "bar uses white shader");
        assert_eq!(bar.color, None, "bars drawn with reset/white color");
    }

    graph.push(f32::NAN, 0);
    graph.push(f32::INFINITY, 0);
    let mut deg_renderer = MockRefExport::new();
    assert_eq!(
        graph.draw(
            &mut deg_renderer,
            &DebugGraphConfig {
                vid_width: 0,
                ..config
            }
        ),
        0,
        "zero width emits no draw calls"
    );
    assert_eq!(
        graph.draw(
            &mut deg_renderer,
            &DebugGraphConfig {
                graph_height: 0,
                ..config
            }
        ),
        0,
        "zero graph_height emits no draw calls"
    );
    let nan_count = graph.draw(
        &mut deg_renderer,
        &DebugGraphConfig {
            vid_width: 2,
            ..config
        },
    );
    assert_eq!(nan_count, 3, "non-finite samples draw without panicking");
    let nan_pics = deg_renderer.pic_calls();
    assert_f32_near(nan_pics[1].h, 0.0, "INFINITY sample clamps to height 0");
    assert_f32_near(nan_pics[2].h, 0.0, "NaN sample clamps to height 0");
}

// =============================================================================
// decide_screen_field & Widescreen Clear Tests (`cl_scrn.c:484-535`)
// =============================================================================

#[test]
fn decide_screen_field_fullscreen_and_disconnected_force_main_menu() {
    let all_states = [
        ConnState::Uninitialized,
        ConnState::Disconnected,
        ConnState::Authorizing,
        ConnState::Connecting,
        ConnState::Challenging,
        ConnState::Connected,
        ConnState::Loading,
        ConnState::Primed,
        ConnState::Active,
        ConnState::Cinematic,
    ];

    // Fullscreen UI covers everything regardless of ConnState.
    for state in all_states {
        for ui_active in [UiPresence::Inactive, UiPresence::Active] {
            for cin_active in [CinematicPresence::Inactive, CinematicPresence::Active] {
                assert_eq!(
                    decide_screen_field(state, UiFullscreenFlag::Fullscreen, ui_active, cin_active),
                    ScreenFieldAction::DrawMainMenu,
                    "fullscreen UI must return DrawMainMenu for {state:?}"
                );
            }
        }
    }

    // Disconnected + !ui_fullscreen ALWAYS forces DrawMainMenu (`cl_scrn.c:502-506`).
    for ui_active in [UiPresence::Inactive, UiPresence::Active] {
        for cin_active in [CinematicPresence::Inactive, CinematicPresence::Active] {
            assert_eq!(
                decide_screen_field(
                    ConnState::Disconnected,
                    UiFullscreenFlag::NotFullscreen,
                    ui_active,
                    cin_active,
                ),
                ScreenFieldAction::DrawMainMenu,
                "Disconnected + NotFullscreen must force DrawMainMenu"
            );
        }
    }
}

#[test]
fn decide_screen_field_routes_cinematic_loading_and_active() {
    assert_eq!(
        decide_screen_field(
            ConnState::Cinematic,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Inactive,
            CinematicPresence::Active,
        ),
        ScreenFieldAction::DrawCinematic,
        "CA_CINEMATIC with active cinematic -> DrawCinematic"
    );
    assert_eq!(
        decide_screen_field(
            ConnState::Cinematic,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Inactive,
            CinematicPresence::Inactive,
        ),
        ScreenFieldAction::DrawCinematic,
        "CA_CINEMATIC dispatches SCR_DrawCinematic"
    );
    assert_eq!(
        decide_screen_field(
            ConnState::Uninitialized,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Inactive,
            CinematicPresence::Inactive,
        ),
        ScreenFieldAction::DrawMainMenu,
        "Uninitialized without cinematic -> DrawMainMenu"
    );
    assert_eq!(
        decide_screen_field(
            ConnState::Uninitialized,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Inactive,
            CinematicPresence::Active,
        ),
        ScreenFieldAction::DrawCinematic,
        "Uninitialized with active cinematic -> DrawCinematic"
    );

    for state in [
        ConnState::Authorizing,
        ConnState::Connecting,
        ConnState::Challenging,
        ConnState::Connected,
        ConnState::Loading,
        ConnState::Primed,
    ] {
        assert_eq!(
            decide_screen_field(
                state,
                UiFullscreenFlag::NotFullscreen,
                UiPresence::Inactive,
                CinematicPresence::Inactive,
            ),
            ScreenFieldAction::DrawLoadingScreen,
            "{state:?} + NotFullscreen must draw loading/connect screen"
        );
    }

    assert_eq!(
        decide_screen_field(
            ConnState::Active,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Inactive,
            CinematicPresence::Inactive,
        ),
        ScreenFieldAction::DrawActiveWorld,
        "Active without UI overlay -> DrawActiveWorld"
    );
    assert_eq!(
        decide_screen_field(
            ConnState::Active,
            UiFullscreenFlag::NotFullscreen,
            UiPresence::Active,
            CinematicPresence::Inactive,
        ),
        ScreenFieldAction::DrawActiveWithInGameMenu,
        "Active with UI overlay -> DrawActiveWithInGameMenu"
    );
}

#[test]
fn screen_widescreen_side_clearing_matches_cl_scrn() {
    assert!(
        should_clear_widescreen_sides(
            ConnState::Disconnected,
            UiFullscreenFlag::NotFullscreen,
            1920,
            1080
        ),
        "16:9 while Disconnected must clear widescreen sides"
    );
    assert!(
        !should_clear_widescreen_sides(
            ConnState::Disconnected,
            UiFullscreenFlag::NotFullscreen,
            640,
            480
        ),
        "4:3 must not clear widescreen sides"
    );
    assert!(
        !should_clear_widescreen_sides(
            ConnState::Active,
            UiFullscreenFlag::NotFullscreen,
            1920,
            1080
        ),
        "16:9 Active world without fullscreen UI must not clear sides"
    );
    assert!(
        should_clear_widescreen_sides(ConnState::Active, UiFullscreenFlag::Fullscreen, 1920, 1080),
        "16:9 with fullscreen UI must clear sides even when Active"
    );
}

// =============================================================================
// Screen 2D Helpers Tests (`adjust_from_640`, `draw_big_string`, `draw_small_string_ext`)
// =============================================================================

#[test]
fn screen_adjust_from_640_and_pic_and_fill_rect() {
    let (x, y, w, h) = adjust_from_640(1280.0, 960.0, 10.0, 20.0, 100.0, 50.0);
    assert_f32_near(x, 20.0, "2x scaled x");
    assert_f32_near(y, 40.0, "2x scaled y");
    assert_f32_near(w, 200.0, "2x scaled w");
    assert_f32_near(h, 100.0, "2x scaled h");

    let charset = QHandle::new(10);
    let white = QHandle::new(11);
    let pic_shader = QHandle::new(12);
    let ctx = ScreenContext::new(1280, 720, charset, white);
    let mut renderer = MockRefExport::new();

    fill_rect(&mut renderer, &ctx, 10.0, 20.0, 100.0, 40.0, Q3_COLORS[1]);
    draw_pic(&mut renderer, &ctx, 320.0, 240.0, 64.0, 48.0, pic_shader);

    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 2, "fill_rect + draw_pic emit 2 quads");
    assert_f32_near(pics[0].x, 20.0, "fill_rect x");
    assert_f32_near(pics[0].y, 30.0, "fill_rect y");
    assert_f32_near(pics[0].w, 200.0, "fill_rect w");
    assert_f32_near(pics[0].h, 60.0, "fill_rect h");
    assert_eq!(pics[0].shader, white, "fill_rect uses white shader");
    assert_eq!(pics[0].color, Some(Q3_COLORS[1]), "fill_rect sets color");

    assert_f32_near(pics[1].x, 640.0, "draw_pic x");
    assert_f32_near(pics[1].y, 360.0, "draw_pic y");
    assert_f32_near(pics[1].w, 128.0, "draw_pic w");
    assert_f32_near(pics[1].h, 72.0, "draw_pic h");
    assert_f32_near(pics[1].s2, 1.0, "draw_pic s2");
    assert_f32_near(pics[1].t2, 1.0, "draw_pic t2");
    assert_eq!(pics[1].shader, pic_shader, "draw_pic uses given shader");
    assert_eq!(pics[1].color, None, "fill_rect resets color back to None");
}

#[test]
fn screen_draw_big_string_shadow_escapes_and_width() {
    let charset = QHandle::new(20);
    let white = QHandle::new(21);
    let ctx = ScreenContext::new(1280, 960, charset, white); // exact 2x scale

    assert_eq!(scr_strlen("^1Q^23 ^7Arena"), 8, "scr_strlen skips ^1/^2/^7");
    assert_eq!(
        get_big_string_width("^1Hi^7!"),
        3 * usize::try_from(BIGCHAR_WIDTH).unwrap_or(16),
        "get_big_string_width multiplies visible chars by BIGCHAR_WIDTH"
    );

    // StripEscapes: "^1A B" -> visible chars 'A', ' ', 'B'; spaces skipped => 2 shadow + 2 fg = 4 quads.
    let mut renderer = MockRefExport::new();
    let emitted = draw_big_string(
        &mut renderer,
        &ctx,
        10,
        20,
        "^1A B",
        0.5,
        ColorEscapeMode::StripEscapes,
    );
    assert_eq!(emitted, 4, "2 non-space glyphs * (shadow + fg) = 4 quads");

    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 4, "4 quads emitted");

    // Shadow 'A' at virtual (12, 22) -> physical (24, 44), size 32x32, alpha 0.5 black.
    assert_f32_near(pics[0].x, 24.0, "shadow A x");
    assert_f32_near(pics[0].y, 44.0, "shadow A y");
    assert_f32_near(pics[0].w, 32.0, "shadow A w");
    assert_f32_near(pics[0].h, 32.0, "shadow A h");
    if let Some(c) = pics[0].color {
        assert_rgba_near(c, [0.0, 0.0, 0.0, 0.5], "shadow color");
    } else {
        panic!("shadow glyph must have an explicit black color");
    }

    // Shadow 'B' advances by 2 * BIGCHAR_WIDTH (A + space) = 32 virtual -> x = 12 + 32 = 44 -> physical 88.
    assert_f32_near(pics[1].x, 88.0, "shadow B x after skipped space");

    // Foreground 'A' at virtual (10, 20) -> physical (20, 40), color switched to ^1 red with alpha 0.5.
    assert_f32_near(pics[2].x, 20.0, "fg A x");
    assert_f32_near(pics[2].y, 40.0, "fg A y");
    if let Some(c) = pics[2].color {
        assert_rgba_near(c, [1.0, 0.0, 0.0, 0.5], "fg ^1 red with 0.5 alpha");
    } else {
        panic!("foreground glyph must carry ^1 red color");
    }

    // Verify glyph UV for 'A' (0x41 => row 4, col 1).
    assert_f32_near(pics[2].s1, 1.0 * GLYPH_CELL_UV, "'A' col UV");
    assert_f32_near(pics[2].t1, 4.0 * GLYPH_CELL_UV, "'A' row UV");

    // DrawEscapes + ForceColor via draw_big_string_color: "^1A" draws '^', '1', 'A' (3 * 2 = 6 quads)
    // and keeps forced cyan color on foreground.
    let mut forced_renderer = MockRefExport::new();
    let forced = draw_big_string_color(
        &mut forced_renderer,
        &ctx,
        0,
        0,
        "^1A",
        Q3_COLORS[5],
        ColorEscapeMode::DrawEscapes,
    );
    assert_eq!(
        forced, 6,
        "DrawEscapes renders '^', '1', 'A' in both shadow and fg passes"
    );
    let forced_pics = forced_renderer.pic_calls();
    for fg in &forced_pics[3..6] {
        assert_eq!(
            fg.color,
            Some(Q3_COLORS[5]),
            "draw_big_string_color must force base color despite ^1"
        );
    }
}

#[test]
fn screen_draw_small_string_ext_uses_native_coords_and_escape_options() {
    let charset = QHandle::new(30);
    let white = QHandle::new(31);
    let ctx = ScreenContext {
        vid_width: 1920,
        vid_height: 1080,
        charset_shader: charset,
        white_shader: white,
        small_char_width: 8,
        small_char_height: 16,
    };

    // Native coordinates (not scaled by 1920/640) and NO drop shadow.
    let mut renderer = MockRefExport::new();
    let emitted = draw_small_string_ext(
        &mut renderer,
        &ctx,
        100,
        50,
        "A^2B",
        [1.0, 1.0, 1.0, 0.8],
        ScreenStringOptions::new(
            ColorForceMode::AllowColorChange,
            ColorEscapeMode::StripEscapes,
        ),
    );
    assert_eq!(
        emitted, 2,
        "small string emits 2 foreground glyphs with no shadow"
    );

    let pics = renderer.pic_calls();
    assert_eq!(pics.len(), 2, "2 quads emitted");
    assert_f32_near(pics[0].x, 100.0, "small 'A' native x (unscaled)");
    assert_f32_near(pics[0].y, 50.0, "small 'A' native y (unscaled)");
    assert_f32_near(pics[0].w, 8.0, "small char width");
    assert_f32_near(pics[0].h, 16.0, "small char height");
    if let Some(c) = pics[0].color {
        assert_rgba_near(c, [1.0, 1.0, 1.0, 0.8], "initial white with 0.8 alpha");
    } else {
        panic!("expected initial color");
    }

    assert_f32_near(pics[1].x, 108.0, "small 'B' advances by native 8px");
    if let Some(c) = pics[1].color {
        assert_rgba_near(c, [0.0, 1.0, 0.0, 0.8], "^2 green preserving 0.8 alpha");
    } else {
        panic!("expected ^2 green color");
    }

    // Off-screen y < -small_char_height clips cleanly.
    let mut clipped = MockRefExport::new();
    let clip_count = draw_small_string_ext(
        &mut clipped,
        &ctx,
        0,
        -17,
        "ABC",
        Q3_COLORS[7],
        ScreenStringOptions::new(ColorForceMode::ForceColor, ColorEscapeMode::StripEscapes),
    );
    assert_eq!(
        clip_count, 0,
        "small chars above -small_char_height must be clipped"
    );
}
