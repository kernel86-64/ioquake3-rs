//! In-world `videoMap` `RoQ` stream player and texture upload cache (`tr_shader.c`, `tr_backend.c`).
//!
//! Manages on-demand loading, time-based frame advancement, seamless `CIN_loop` wrapping,
//! and tick-gated `OpenGL` texture uploads via [`VideoMapTexture::update_rgba_for_tick`]
//! for map surfaces, entities, and 2D shaders using `videoMap <name>`.

use std::collections::HashMap;

use ioq3_qcommon::roq::{LoopMode, RoqDecoder, RoqStep};

use crate::effects::{MAX_VIDEO_MAP_SLOTS, VideoMapTexture};
use crate::gl_state::{GlApi, GlStateTracker};
use crate::renderer::AssetSource;

/// Maximum video frames decoded during a single render-time advance to avoid hitches
/// after long off-screen pauses while keeping normal frame catch-up smooth.
const MAX_CATCHUP_FRAMES_PER_STEP: usize = 8;

/// Maximum audio/metadata chunks skipped while searching for the next `ROQ_QUAD_VQ` frame.
const MAX_CHUNKS_PER_VIDEO_FRAME: usize = 128;

/// Normalize a shader `videoMap` token into a canonical case-insensitive cache key.
#[must_use]
pub fn normalize_video_map_key(name: &str) -> String {
    name.trim()
        .trim_matches('"')
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

/// Build ordered virtual filesystem lookup candidates for a shader `videoMap` token,
/// matching `CIN_PlayCinematic` (`video/<name>` first for bare filenames, with `<name>`
/// and `.roq`/`.RoQ` extension fallbacks).
#[must_use]
pub fn resolve_video_map_candidates(name: &str) -> Vec<String> {
    let normalized = name.trim().trim_matches('"').replace('\\', "/");
    let clean = normalized.trim_start_matches('/');
    if clean.is_empty() {
        return Vec::new();
    }

    let has_dir = clean.contains('/');
    let ext_policy = if std::path::Path::new(clean)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("roq"))
    {
        ExtensionPolicy::Keep
    } else {
        ExtensionPolicy::AppendRoq
    };
    let has_video_prefix = clean.to_ascii_lowercase().starts_with("video/");

    let mut out = Vec::new();
    if has_dir {
        push_with_optional_ext(&mut out, clean, ext_policy);
        if !has_video_prefix {
            push_with_optional_ext(&mut out, &format!("video/{clean}"), ext_policy);
        }
    } else {
        push_with_optional_ext(&mut out, &format!("video/{clean}"), ext_policy);
        push_with_optional_ext(&mut out, clean, ext_policy);
    }
    out
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ExtensionPolicy {
    Keep,
    AppendRoq,
}

fn push_with_optional_ext(out: &mut Vec<String>, base: &str, ext_policy: ExtensionPolicy) {
    push_unique(out, base.to_owned());
    if ext_policy == ExtensionPolicy::AppendRoq {
        push_unique(out, format!("{base}.roq"));
        push_unique(out, format!("{base}.RoQ"));
    }
}

fn push_unique(out: &mut Vec<String>, candidate: String) {
    if !out.contains(&candidate) {
        out.push(candidate);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VideoFrameAdvance {
    Decoded,
    Ended,
    Failed,
}

fn decode_next_video_frame(decoder: &mut RoqDecoder) -> VideoFrameAdvance {
    let mut wrapped_once = false;
    for _ in 0..MAX_CHUNKS_PER_VIDEO_FRAME {
        match decoder.decode_next_frame() {
            Ok(Some(RoqStep::Video(_))) => return VideoFrameAdvance::Decoded,
            Ok(Some(RoqStep::Audio(_))) => {}
            Ok(Some(RoqStep::Looped)) => {
                if wrapped_once {
                    return VideoFrameAdvance::Ended;
                }
                wrapped_once = true;
            }
            Ok(None) => return VideoFrameAdvance::Ended,
            Err(_) => {
                decoder.stop();
                return VideoFrameAdvance::Failed;
            }
        }
    }
    VideoFrameAdvance::Ended
}

#[derive(Debug)]
struct ActiveVideoStream {
    resolved_path: String,
    decoder: RoqDecoder,
    texture: VideoMapTexture,
    origin_time_ms: i64,
    total_frames_decoded: u64,
    frame_tick: u64,
}

impl ActiveVideoStream {
    fn open<G: GlApi>(
        resolved_path: String,
        bytes: Vec<u8>,
        time_ms: i32,
        tracker: &mut GlStateTracker<G>,
    ) -> Option<Self> {
        let mut decoder = RoqDecoder::from_vec(bytes).ok()?;
        decoder.set_loop_mode(LoopMode::Loop);

        if decode_next_video_frame(&mut decoder) != VideoFrameAdvance::Decoded {
            return None;
        }

        let (width, height) = decoder.dimensions()?;
        let rgba = decoder.current_frame_rgba()?;
        let fps = u32::from(decoder.fps());
        let mut texture = VideoMapTexture::with_fps(resolved_path.clone(), fps);
        let initial_tick = 1_u64;
        texture
            .update_rgba_for_tick(tracker, initial_tick, width, height, rgba)
            .tex_id()?;

        Some(Self {
            resolved_path,
            decoder,
            texture,
            origin_time_ms: i64::from(time_ms),
            total_frames_decoded: 1,
            frame_tick: initial_tick,
        })
    }

    fn advance_and_upload<G: GlApi>(
        &mut self,
        time_ms: i32,
        tracker: &mut GlStateTracker<G>,
    ) -> Option<u32> {
        let now = i64::from(time_ms);
        if now < self.origin_time_ms {
            self.origin_time_ms = now;
            self.total_frames_decoded = 1;
        }

        let elapsed_ms = u64::try_from(now.saturating_sub(self.origin_time_ms)).unwrap_or(0);
        let fps = u64::from(self.texture.fps());
        let target_total_frames = 1_u64.saturating_add(elapsed_ms.saturating_mul(fps) / 1_000);

        if target_total_frames > self.total_frames_decoded {
            let behind = target_total_frames - self.total_frames_decoded;
            let max_catchup = u64::try_from(MAX_CATCHUP_FRAMES_PER_STEP).unwrap_or(8);
            let steps =
                usize::try_from(behind.min(max_catchup)).unwrap_or(MAX_CATCHUP_FRAMES_PER_STEP);

            let mut decoded_any = false;
            for _ in 0..steps {
                match decode_next_video_frame(&mut self.decoder) {
                    VideoFrameAdvance::Decoded => {
                        decoded_any = true;
                        self.total_frames_decoded = self.total_frames_decoded.saturating_add(1);
                    }
                    VideoFrameAdvance::Ended | VideoFrameAdvance::Failed => break,
                }
            }

            if decoded_any {
                self.frame_tick = self.frame_tick.saturating_add(1);
            }
            if behind > max_catchup {
                self.origin_time_ms = now;
                self.total_frames_decoded = 1;
            }
        }

        let Some((width, height)) = self.decoder.dimensions() else {
            return (self.texture.tex_id() != 0).then_some(self.texture.tex_id());
        };
        let Some(rgba) = self.decoder.current_frame_rgba() else {
            return (self.texture.tex_id() != 0).then_some(self.texture.tex_id());
        };

        self.texture
            .update_rgba_for_tick(tracker, self.frame_tick, width, height, rgba)
            .tex_id()
    }
}

#[derive(Debug)]
enum VideoMapEntry {
    Active(Box<ActiveVideoStream>),
    Missing,
}

/// Cache and playback controller for live in-world `videoMap` `RoQ` animated textures.
#[derive(Debug, Default)]
pub struct VideoMapPlayer {
    entries: HashMap<String, VideoMapEntry>,
}

impl VideoMapPlayer {
    /// Create an empty `videoMap` stream cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of actively decoding `videoMap` streams currently cached.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.entries
            .values()
            .filter(|entry| matches!(entry, VideoMapEntry::Active(_)))
            .count()
    }

    /// Total number of cached keys, including negative cache entries for missing assets.
    #[must_use]
    pub fn cached_entries(&self) -> usize {
        self.entries.len()
    }

    /// Current monotonic upload tick for a cached `videoMap` stream, if active.
    #[must_use]
    pub fn frame_tick(&self, name: &str) -> Option<u64> {
        let key = normalize_video_map_key(name);
        match self.entries.get(&key) {
            Some(VideoMapEntry::Active(stream)) => Some(stream.frame_tick),
            Some(VideoMapEntry::Missing) | None => None,
        }
    }

    /// Total number of `OpenGL` texture uploads performed for a cached `videoMap` stream.
    #[must_use]
    pub fn uploaded_frames(&self, name: &str) -> Option<u64> {
        let key = normalize_video_map_key(name);
        match self.entries.get(&key) {
            Some(VideoMapEntry::Active(stream)) => Some(stream.texture.uploaded_frames()),
            Some(VideoMapEntry::Missing) | None => None,
        }
    }

    /// Resolved virtual filesystem path for an active `videoMap` stream.
    #[must_use]
    pub fn resolved_path(&self, name: &str) -> Option<&str> {
        let key = normalize_video_map_key(name);
        match self.entries.get(&key) {
            Some(VideoMapEntry::Active(stream)) => Some(stream.resolved_path.as_str()),
            Some(VideoMapEntry::Missing) | None => None,
        }
    }

    /// Advance all active `videoMap` streams to `time_ms`, uploading new `RGBA` frames
    /// to `OpenGL` only when a stream's frame tick changes.
    pub fn advance_all<G: GlApi>(&mut self, tracker: &mut GlStateTracker<G>, time_ms: i32) {
        for entry in self.entries.values_mut() {
            if let VideoMapEntry::Active(stream) = entry {
                let _ = stream.advance_and_upload(time_ms, tracker);
            }
        }
    }

    /// Resolve (and load on demand) the live `OpenGL` texture ID for `videoMap` `name`
    /// at timestamp `time_ms`.
    ///
    /// Returns `None` if the `.roq` asset is missing, unreadable, invalid, or the
    /// [`MAX_VIDEO_MAP_SLOTS`] active stream limit has been reached.
    pub fn resolve_texture_id<G: GlApi>(
        &mut self,
        name: &str,
        time_ms: i32,
        assets: &dyn AssetSource,
        tracker: &mut GlStateTracker<G>,
    ) -> Option<u32> {
        let key = normalize_video_map_key(name);
        if key.is_empty() {
            return None;
        }

        if let Some(entry) = self.entries.get_mut(&key) {
            return match entry {
                VideoMapEntry::Active(stream) => stream.advance_and_upload(time_ms, tracker),
                VideoMapEntry::Missing => None,
            };
        }

        if self.active_count() >= MAX_VIDEO_MAP_SLOTS {
            return None;
        }

        let loaded = load_video_map_bytes(name, assets);
        let Some((resolved_path, bytes)) = loaded else {
            self.entries.insert(key, VideoMapEntry::Missing);
            return None;
        };

        let Some(stream) = ActiveVideoStream::open(resolved_path, bytes, time_ms, tracker) else {
            self.entries.insert(key, VideoMapEntry::Missing);
            return None;
        };

        let tex_id = stream.texture.tex_id();
        self.entries
            .insert(key, VideoMapEntry::Active(Box::new(stream)));
        (tex_id != 0).then_some(tex_id)
    }

    /// Release all backing `OpenGL` textures and clear every cached `videoMap` stream.
    pub fn clear<G: GlApi>(&mut self, tracker: &mut GlStateTracker<G>) {
        for entry in self.entries.values_mut() {
            if let VideoMapEntry::Active(stream) = entry {
                stream.texture.release(tracker);
            }
        }
        self.entries.clear();
    }

    /// Evict cached missing-asset markers (e.g. after hot-loading new `.pk3` packs)
    /// while preserving actively playing streams.
    pub fn clear_missing(&mut self) {
        self.entries
            .retain(|_, entry| matches!(entry, VideoMapEntry::Active(_)));
    }
}

fn load_video_map_bytes(name: &str, assets: &dyn AssetSource) -> Option<(String, Vec<u8>)> {
    for candidate in resolve_video_map_candidates(name) {
        if let Some(bytes) = assets.read_file(&candidate) {
            return Some((candidate, bytes));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use ioq3_qcommon::roq::{Quad8Op, RoqCodebook2x2, RoqCodebook4x4, RoqEncoder, RoqYuvTables};

    use super::*;
    use crate::gl_state::{GlCall, MockGl};
    use crate::renderer::{EmptyAssets, MemoryAssets};

    /// Build a valid 16x16 multi-frame synthetic `RoQ` stream where each frame is a
    /// solid distinct color `(y, u, v)` at `fps` frames per second.
    fn build_solid_color_roq(fps: u16, frames_yuv: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut enc = RoqEncoder::new(fps);
        enc.push_quad_info(16, 16).expect("valid 16x16 quad info");
        let two: Vec<RoqCodebook2x2> = frames_yuv
            .iter()
            .map(|&(y, u, v)| RoqCodebook2x2::solid(y, u, v))
            .collect();
        let four: Vec<RoqCodebook4x4> = (0..frames_yuv.len())
            .map(|idx| {
                let i = u8::try_from(idx).expect("frame count <= 255");
                RoqCodebook4x4::uniform(i)
            })
            .collect();
        enc.push_codebook(&two, &four).expect("valid codebook");

        for idx in 0..frames_yuv.len() {
            let i = u8::try_from(idx).expect("frame count <= 255");
            // 16x16 frame has four 8x8 blocks in Z-order.
            let quads = [Quad8Op::Sld(i); 4];
            enc.push_quad_vq(0, 0, &quads).expect("valid VQ frame");
        }
        enc.finish()
    }

    fn uploaded_first_pixels(calls: &[GlCall]) -> Vec<[u8; 4]> {
        calls
            .iter()
            .filter_map(|call| match call {
                GlCall::TexImage2dRgba { level: 0, rgba, .. } if rgba.len() >= 4 => {
                    Some([rgba[0], rgba[1], rgba[2], rgba[3]])
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn candidates_match_q3a_video_prefix_and_fallback_order() {
        assert_eq!(
            resolve_video_map_candidates("idlogo.roq"),
            vec!["video/idlogo.roq", "idlogo.roq"]
        );
        assert_eq!(
            resolve_video_map_candidates("idlogo"),
            vec![
                "video/idlogo",
                "video/idlogo.roq",
                "video/idlogo.RoQ",
                "idlogo",
                "idlogo.roq",
                "idlogo.RoQ",
            ]
        );
        assert_eq!(
            resolve_video_map_candidates(r"\VIDEO\Monitor.RoQ"),
            vec!["VIDEO/Monitor.RoQ"]
        );
        assert_eq!(
            resolve_video_map_candidates("textures/monitors/feed.roq"),
            vec![
                "textures/monitors/feed.roq",
                "video/textures/monitors/feed.roq",
            ]
        );
    }

    #[test]
    fn synthetic_multi_frame_roq_advances_skips_same_frame_and_loops_cleanly() {
        let frames_yuv = [(220, 128, 240), (180, 40, 40), (140, 240, 128)];
        let yuv = RoqYuvTables::new();
        let expected_rgba: Vec<[u8; 4]> = frames_yuv
            .iter()
            .map(|&(y, u, v)| yuv.yuv_to_rgba(y, u, v))
            .collect();
        let roq_bytes = build_solid_color_roq(10, &frames_yuv);

        let mut assets = MemoryAssets::new();
        assets.insert("video/monitor.roq", roq_bytes);

        let mut tracker = GlStateTracker::new(MockGl::new());
        let mut player = VideoMapPlayer::new();

        // t = 1000 ms: loads via "video/<name>" fallback and uploads frame 0.
        let tex0 = player
            .resolve_texture_id("monitor.roq", 1_000, &assets, &mut tracker)
            .expect("first frame must resolve to a live GL texture ID");
        assert_eq!(
            player.resolved_path("monitor.roq"),
            Some("video/monitor.roq")
        );
        assert_eq!(player.uploaded_frames("monitor.roq"), Some(1));
        assert_eq!(
            uploaded_first_pixels(tracker.gl().calls()),
            vec![expected_rgba[0]]
        );

        // Same timestamp and intra-frame timestamp (+50 ms < 100 ms at 10 FPS):
        // must reuse cached GL texture with zero extra uploads.
        let tex0_same = player
            .resolve_texture_id("monitor.roq", 1_000, &assets, &mut tracker)
            .expect("same-timestamp resolve must succeed");
        let tex0_mid = player
            .resolve_texture_id("MONITOR.ROQ", 1_050, &assets, &mut tracker)
            .expect("intra-frame resolve must succeed");
        assert_eq!(tex0_same, tex0, "same timestamp must keep identical tex_id");
        assert_eq!(
            tex0_mid, tex0,
            "intra-frame timestamp must keep identical tex_id"
        );
        assert_eq!(
            player.uploaded_frames("monitor.roq"),
            Some(1),
            "same-frame timestamps must skip redundant GL texture uploads"
        );

        // t = 1100 ms -> frame 1, t = 1200 ms -> frame 2.
        let tex1 = player
            .resolve_texture_id("monitor.roq", 1_100, &assets, &mut tracker)
            .expect("frame 1 must upload");
        assert_ne!(tex1, tex0, "new frame upload allocates a fresh texture ID");
        let tex2 = player
            .resolve_texture_id("monitor.roq", 1_200, &assets, &mut tracker)
            .expect("frame 2 must upload");
        assert_ne!(tex2, tex1);

        // t = 1300 ms -> loops past EOF seamlessly back to frame 0!
        player.advance_all(&mut tracker, 1_300);
        let tex3 = player
            .resolve_texture_id("monitor.roq", 1_300, &assets, &mut tracker)
            .expect("looped frame 0 must resolve cleanly");
        assert_ne!(tex3, tex2);

        // t = 1400 ms -> frame 1 of second loop pass.
        player.advance_all(&mut tracker, 1_400);
        assert_eq!(player.uploaded_frames("monitor.roq"), Some(5));
        assert_eq!(
            uploaded_first_pixels(tracker.gl().calls()),
            vec![
                expected_rgba[0],
                expected_rgba[1],
                expected_rgba[2],
                expected_rgba[0],
                expected_rgba[1],
            ],
            "uploaded RGBA frames must follow 0 -> 1 -> 2 -> 0 -> 1 across EOF loop"
        );

        // Clearing releases the active GL texture and resets cached streams.
        let delete_count_before = tracker
            .gl()
            .calls()
            .iter()
            .filter(|call| matches!(call, GlCall::DeleteTexture(_)))
            .count();
        player.clear(&mut tracker);
        let delete_count_after = tracker
            .gl()
            .calls()
            .iter()
            .filter(|call| matches!(call, GlCall::DeleteTexture(_)))
            .count();
        assert_eq!(player.active_count(), 0);
        assert_eq!(player.cached_entries(), 0);
        assert_eq!(
            delete_count_after,
            delete_count_before + 1,
            "clear() must delete the active videoMap GL texture"
        );
    }

    #[test]
    fn direct_name_fallback_loads_when_not_under_video_prefix() {
        let roq_bytes = build_solid_color_roq(30, &[(200, 128, 128)]);
        let mut assets = MemoryAssets::new();
        assets.insert("direct_clip.roq", roq_bytes);

        let mut tracker = GlStateTracker::new(MockGl::new());
        let mut player = VideoMapPlayer::new();

        let tex = player.resolve_texture_id("direct_clip.roq", 0, &assets, &mut tracker);
        assert!(
            tex.is_some(),
            "bare <name> fallback must load direct_clip.roq"
        );
        assert_eq!(
            player.resolved_path("direct_clip.roq"),
            Some("direct_clip.roq")
        );
    }

    #[test]
    fn missing_and_corrupt_assets_cache_negative_result_without_panics() {
        #[derive(Debug)]
        struct CountingMissingAssets {
            reads: Cell<usize>,
        }
        impl AssetSource for CountingMissingAssets {
            fn read_file(&self, _path: &str) -> Option<Vec<u8>> {
                self.reads.set(self.reads.get() + 1);
                None
            }
        }

        let assets = CountingMissingAssets {
            reads: Cell::new(0),
        };
        let mut tracker = GlStateTracker::new(MockGl::new());
        let mut player = VideoMapPlayer::new();

        assert_eq!(
            player.resolve_texture_id("nonexistent.roq", 0, &assets, &mut tracker),
            None
        );
        let reads_after_first = assets.reads.get();
        assert!(
            reads_after_first >= 2,
            "first lookup must try video/<name> and <name>"
        );
        assert_eq!(
            player.resolve_texture_id("nonexistent.roq", 100, &assets, &mut tracker),
            None
        );
        assert_eq!(
            assets.reads.get(),
            reads_after_first,
            "subsequent frames must not re-read a cached missing videoMap asset"
        );

        // Corrupt bytes must also degrade gracefully without panicking.
        let mut corrupt_assets = MemoryAssets::new();
        corrupt_assets.insert("video/bad.roq", vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(
            player.resolve_texture_id("bad.roq", 0, &corrupt_assets, &mut tracker),
            None
        );
        assert_eq!(
            player.resolve_texture_id("", 0, &EmptyAssets, &mut tracker),
            None
        );
    }
}
