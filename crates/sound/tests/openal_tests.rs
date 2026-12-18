use std::path::Path;

use ioq3_qcommon::pak::PakSet;
use ioq3_sound::openal::{
    AlApi, AlAudioBackend, AlCall, AlConfig, AlDistanceModel, AlFormat, AlMuteState, AlSfxHandle,
    AlSourceState, MAX_SOURCES, MockAl, SrcLifecycle, SrcLockState, SrcLoopMode, SrcPriority,
    SrcSpatialMode, al_to_q3_vec3, q3_to_al_vec3, sanitize_vec3,
};
use ioq3_sound::wav::{SoundError, WAV_FORMAT_PCM};

const EPS: f32 = 1.0e-5;
const Q3A_BASEQ3_DIR: &str = "/mnt/TOSHIBA2TB/Games/q3a/baseq3";
const ROCKET_WAV_PATH: &str = "sound/weapons/rocket/rocklf1a.wav";
const JUMPPAD_WAV_PATH: &str = "sound/world/jumppad.wav";

fn assert_approx(actual: f32, expected: f32, label: &str) {
    assert!(
        (actual - expected).abs() <= EPS,
        "{label}: expected {expected}, got {actual}"
    );
}

fn assert_vec3_approx(actual: [f32; 3], expected: [f32; 3], label: &str) {
    for i in 0..3 {
        assert!(
            (actual[i] - expected[i]).abs() <= EPS,
            "{label}[{i}]: expected {expected:?}, got {actual:?}"
        );
    }
}

fn make_wav(channels: u16, rate: u32, bits_per_sample: u16, data: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");

    // "fmt " chunk (16-byte PCM header)
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16_u32.to_le_bytes());
    body.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    let byte_width = bits_per_sample / 8;
    let byte_rate = rate * u32::from(channels) * u32::from(byte_width);
    let block_align = channels * byte_width;
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&bits_per_sample.to_le_bytes());

    // "data" chunk
    body.extend_from_slice(b"data");
    let Ok(data_len) = u32::try_from(data.len()) else {
        panic!("test WAV payload length fits in u32");
    };
    body.extend_from_slice(&data_len.to_le_bytes());
    body.extend_from_slice(data);

    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(b"RIFF");
    let Ok(riff_len) = u32::try_from(body.len()) else {
        panic!("test RIFF length fits in u32");
    };
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn sample_mono16_wav(rate: u32, frame_count: usize) -> Vec<u8> {
    let mut raw = Vec::with_capacity(frame_count * 2);
    for i in 0..frame_count {
        let sample = if i % 2 == 0 { 4096_i16 } else { -4096_i16 };
        raw.extend_from_slice(&sample.to_le_bytes());
    }
    make_wav(1, rate, 16, &raw)
}

fn load_real_q3a_rocket_and_jumppad() -> Option<(Vec<u8>, Vec<u8>)> {
    let baseq3 = Path::new(Q3A_BASEQ3_DIR);
    if !baseq3.join("pak0.pk3").is_file() {
        return None;
    }

    let Ok(pak) = PakSet::open(baseq3) else {
        panic!("should open baseq3 pk3 archives at {}", baseq3.display());
    };
    let Ok(Some(rocket_wav)) = pak.read_file(ROCKET_WAV_PATH) else {
        panic!("expected {ROCKET_WAV_PATH} inside pak0.pk3");
    };
    let Ok(Some(jumppad_wav)) = pak.read_file(JUMPPAD_WAV_PATH) else {
        panic!("expected {JUMPPAD_WAV_PATH} inside pak0.pk3");
    };
    Some((rocket_wav, jumppad_wav))
}

#[test]
fn converts_q3a_z_up_coordinates_to_openal_y_up_and_sanitizes_nan() {
    assert_vec3_approx(
        q3_to_al_vec3([1.0, 0.0, 0.0]),
        [0.0, 0.0, -1.0],
        "Q3A +X forward maps to OpenAL -Z",
    );
    assert_vec3_approx(
        q3_to_al_vec3([0.0, 1.0, 0.0]),
        [-1.0, 0.0, 0.0],
        "Q3A +Y left maps to OpenAL -X",
    );
    assert_vec3_approx(
        q3_to_al_vec3([0.0, -1.0, 0.0]),
        [1.0, 0.0, 0.0],
        "Q3A -Y right maps to OpenAL +X",
    );
    assert_vec3_approx(
        q3_to_al_vec3([0.0, 0.0, 1.0]),
        [0.0, 1.0, 0.0],
        "Q3A +Z up maps to OpenAL +Y",
    );

    let q3_vec = [120.5, -45.25, 310.75];
    let al_vec = q3_to_al_vec3(q3_vec);
    assert_vec3_approx(al_vec, [45.25, 310.75, -120.5], "arbitrary Q3A -> OpenAL");
    assert_vec3_approx(
        al_to_q3_vec3(al_vec),
        q3_vec,
        "round-trip OpenAL -> Q3A restores input",
    );

    assert_vec3_approx(
        sanitize_vec3([f32::NAN, 10.0, 20.0]),
        [0.0, 0.0, 0.0],
        "NaN vector sanitizes to zero",
    );
    assert_vec3_approx(
        q3_to_al_vec3([1.0, f32::INFINITY, 3.0]),
        [0.0, 0.0, 0.0],
        "infinite vector sanitizes to zero before coordinate conversion",
    );
}

#[test]
fn respatialize_updates_listener_pose_and_orientation_in_openal_coordinates() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());

    // Identity Q3A orientation: forward = +X, left = +Y, up = +Z.
    backend.respatialize(
        0,
        [100.0, 200.0, 300.0],
        [10.0, -20.0, 30.0],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );

    let listener = *backend.al().listener();
    assert_vec3_approx(
        listener.position,
        [-200.0, 300.0, -100.0],
        "listener position converted to [-y, z, -x]",
    );
    assert_vec3_approx(
        listener.velocity,
        [20.0, 30.0, -10.0],
        "listener velocity converted to [-y, z, -x]",
    );
    assert_vec3_approx(
        listener.orientation_at,
        [0.0, 0.0, -1.0],
        "identity Q3A forward maps to OpenAL -Z",
    );
    assert_vec3_approx(
        listener.orientation_up,
        [0.0, 1.0, 0.0],
        "identity Q3A up maps to OpenAL +Y",
    );
    assert_eq!(
        backend.listener_entity(),
        Some(0),
        "listener entity should be recorded"
    );

    // Rotated 90 degrees left in Q3A: forward = +Y, left = -X, up = +Z.
    backend.respatialize(
        3,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    );
    assert_vec3_approx(
        backend.al().listener().orientation_at,
        [-1.0, 0.0, 0.0],
        "Q3A +Y forward maps to OpenAL -X",
    );
    assert_vec3_approx(
        backend.al().listener().orientation_up,
        [0.0, 1.0, 0.0],
        "Q3A +Z up stays OpenAL +Y",
    );

    // Looking straight up in Q3A: forward = +Z, left = +Y, up = -X, with NaN/Inf inputs.
    backend.respatialize(
        3,
        [f32::NAN, 5.0, 6.0],
        [0.0, f32::NEG_INFINITY, 0.0],
        [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]],
    );
    assert_vec3_approx(
        backend.al().listener().position,
        [0.0, 0.0, 0.0],
        "NaN listener origin sanitizes to zero",
    );
    assert_vec3_approx(
        backend.al().listener().velocity,
        [0.0, 0.0, 0.0],
        "infinite listener velocity sanitizes to zero",
    );
    assert_vec3_approx(
        backend.al().listener().orientation_at,
        [0.0, 1.0, 0.0],
        "Q3A +Z forward maps to OpenAL +Y",
    );
    assert_vec3_approx(
        backend.al().listener().orientation_up,
        [0.0, 0.0, 1.0],
        "Q3A -X up maps to OpenAL +Z",
    );
}

#[test]
fn initializes_openal_parameters_and_respects_source_caps() {
    let config = AlConfig {
        max_sources: 200, // exceeds MAX_SOURCES (128)
        master_gain: 0.75,
        doppler_factor: 1.5,
        doppler_speed: 8500.0,
        gain_scale: 0.9,
        reference_distance: 150.0,
        rolloff_factor: 2.5,
    };

    let mut backend = AlAudioBackend::new(MockAl::new(), config);
    assert_eq!(
        backend.total_source_count(),
        MAX_SOURCES,
        "source pool should cap at MAX_SOURCES"
    );
    assert_eq!(
        backend.al().distance_model_value(),
        AlDistanceModel::InverseDistanceClamped,
        "backend should configure InverseDistanceClamped"
    );
    assert_approx(
        backend.al().doppler_factor_value(),
        1.5,
        "doppler factor configured",
    );
    assert_approx(
        backend.al().speed_of_sound_value(),
        8500.0,
        "speed of sound configured",
    );
    assert_approx(
        backend.al().listener().gain,
        0.75,
        "listener master gain configured",
    );

    backend.set_master_gain(0.5);
    backend.set_doppler(0.25, 12_000.0);
    assert_approx(
        backend.al().listener().gain,
        0.5,
        "set_master_gain updates listener gain",
    );
    assert_approx(
        backend.al().doppler_factor_value(),
        0.25,
        "set_doppler updates doppler factor",
    );
    assert_approx(
        backend.al().speed_of_sound_value(),
        12_000.0,
        "set_doppler updates speed of sound",
    );

    let limited = AlAudioBackend::new(MockAl::with_limits(Some(5), None), AlConfig::default());
    assert_eq!(
        limited.total_source_count(),
        5,
        "source pool should stop gracefully at hardware source limit"
    );
    assert_eq!(
        limited.al().live_source_count(),
        5,
        "MockAl should hold exactly 5 generated sources"
    );
}

#[test]
fn mock_al_emulates_source_properties_distance_models_and_call_log() {
    let mut mock = MockAl::with_limits(Some(1), Some(1));
    let Some(buf) = mock.gen_buffer() else {
        panic!("first buffer should succeed");
    };
    assert_eq!(mock.gen_buffer(), None, "second buffer hits limit");
    let Some(src) = mock.gen_source() else {
        panic!("first source should succeed");
    };
    assert_eq!(mock.gen_source(), None, "second source hits limit");

    mock.distance_model(AlDistanceModel::LinearDistanceClamped);
    mock.source_pitch(src, 1.25);
    mock.source_reference_distance(src, 64.0);
    mock.source_rolloff_factor(src, 3.0);
    mock.source_buffer(src, Some(buf));
    mock.source_play(src);

    assert_eq!(
        mock.distance_model_value(),
        AlDistanceModel::LinearDistanceClamped,
        "distance model updated to LinearDistanceClamped"
    );
    let Some(src_state) = mock.source(src) else {
        panic!("source state should exist");
    };
    assert_approx(src_state.pitch, 1.25, "source pitch recorded");
    assert_approx(
        src_state.reference_distance,
        64.0,
        "source reference distance recorded",
    );
    assert_approx(
        src_state.rolloff_factor,
        3.0,
        "source rolloff factor recorded",
    );
    assert_eq!(
        mock.source_state(src),
        AlSourceState::Playing,
        "source transitions to Playing"
    );

    let taken = mock.take_calls();
    assert!(!taken.is_empty(), "take_calls returns recorded AlCall log");
    assert!(
        mock.calls().is_empty(),
        "calls buffer is empty after take_calls"
    );
}

#[test]
fn registers_wav_formats_deduplicates_names_and_rejects_bad_input() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());

    let mono8 = make_wav(1, 11_025, 8, &[0, 128, 255, 64]);
    let stereo8 = make_wav(2, 11_025, 8, &[10, 20, 30, 40]);
    let mono16 = sample_mono16_wav(22_050, 16);
    let stereo16 = make_wav(2, 44_100, 16, &[1, 2, 3, 4, 5, 6, 7, 8]);
    let empty_data = make_wav(1, 22_050, 16, &[]);

    let Ok(mono8_handle) = backend.register_wav("sound\\test\\Mono8.WAV", &mono8) else {
        panic!("8-bit mono WAV should register");
    };
    let Ok(mono8_cached) = backend.register_wav("sound/test/mono8.wav", &mono8) else {
        panic!("duplicate case-insensitive path should return cached handle");
    };
    assert_eq!(
        mono8_handle, mono8_cached,
        "normalized case-insensitive names should return cached handle"
    );

    let Ok(stereo8_handle) = backend.register_wav("sound/test/stereo8.wav", &stereo8) else {
        panic!("8-bit stereo WAV should register");
    };
    let Ok(mono16_handle) = backend.register_wav("sound/test/mono16.wav", &mono16) else {
        panic!("16-bit mono WAV should register");
    };
    let Ok(stereo16_handle) = backend.register_wav("sound/test/stereo16.wav", &stereo16) else {
        panic!("16-bit stereo WAV should register");
    };
    let Ok(empty_handle) = backend.register_wav("sound/test/empty.wav", &empty_data) else {
        panic!("empty-data WAV should register with silence fallback");
    };

    assert_eq!(
        backend.sfx_count(),
        5,
        "five unique sounds should be registered"
    );
    assert_eq!(
        backend.al().live_buffer_count(),
        5,
        "five OpenAL buffers should be allocated without duplicates"
    );

    let Some(mono8_info) = backend.sfx_info(mono8_handle) else {
        panic!("mono8 sfx info should exist");
    };
    assert_eq!(mono8_info.format, AlFormat::Mono8, "mono8 format matches");
    let Some(mono8_buf) = backend.al().buffer(mono8_info.buffer_id) else {
        panic!("mono8 MockAl buffer should exist");
    };
    assert_eq!(
        mono8_buf.data,
        vec![0, 128, 255, 64],
        "8-bit unsigned payload uploaded verbatim"
    );

    assert_eq!(
        backend.sfx_info(stereo8_handle).map(|i| i.format),
        Some(AlFormat::Stereo8),
        "stereo8 format matches"
    );
    assert_eq!(
        backend.sfx_info(mono16_handle).map(|i| i.format),
        Some(AlFormat::Mono16),
        "mono16 format matches"
    );
    assert_eq!(
        backend
            .sfx_info(stereo16_handle)
            .map(|i| (i.format, i.sample_rate)),
        Some((AlFormat::Stereo16, 44_100)),
        "stereo16 format and rate match"
    );

    let Some(empty_buf_id) = backend.sfx_info(empty_handle).map(|i| i.buffer_id) else {
        panic!("empty sfx info should exist");
    };
    assert_eq!(
        backend.al().buffer(empty_buf_id).map(|b| b.data.as_slice()),
        Some([0_u8, 0_u8].as_slice()),
        "empty WAV uploads 2 bytes of Mono16 silence"
    );

    assert_eq!(
        backend.register_wav("sound/bad.wav", b"not a wav"),
        Err(SoundError::InvalidRiffHeader),
        "malformed WAV should return SoundError::InvalidRiffHeader"
    );
}

#[test]
fn source_pool_preempts_by_priority_order() {
    assert!(
        SrcPriority::Ambient < SrcPriority::Entity
            && SrcPriority::Entity < SrcPriority::OneShot
            && SrcPriority::OneShot < SrcPriority::Local
            && SrcPriority::Local < SrcPriority::Stream,
        "SrcPriority must strictly increase from Ambient to Stream"
    );

    let config = AlConfig {
        max_sources: 3,
        ..AlConfig::default()
    };
    let mut backend = AlAudioBackend::new(MockAl::new(), config);
    let wav = sample_mono16_wav(22_050, 32);
    let Ok(sfx_a) = backend.register_wav("sound/a.wav", &wav) else {
        panic!("sfx_a should register");
    };
    let Ok(sfx_b) = backend.register_wav("sound/b.wav", &wav) else {
        panic!("sfx_b should register");
    };

    // Fill 3-slot pool: OneShot (t=100), Entity loop (t=150), Ambient loop (t=200).
    let Some(oneshot_slot) = backend.start_sound(Some([50.0, 0.0, 0.0]), 1, 0, sfx_a, 100) else {
        panic!("slot should allocate for OneShot");
    };
    backend.add_looping_sound(2, [100.0, 0.0, 0.0], [0.0; 3], sfx_a, 150);
    let Some(entity_slot) = backend.entity_loop_source(2) else {
        panic!("slot should allocate for Entity loop");
    };
    backend.add_real_looping_sound(3, [200.0, 0.0, 0.0], [0.0; 3], sfx_a, 200);
    let Some(ambient_slot) = backend.entity_loop_source(3) else {
        panic!("slot should allocate for Ambient loop");
    };
    assert_eq!(backend.active_source_count(), 3, "all 3 slots active");

    // Local preempts lowest-priority Ambient first (even though Ambient is newest).
    let Some(local_slot_1) = backend.start_local_sound(sfx_b, 300) else {
        panic!("Local sound should preempt Ambient slot");
    };
    assert_eq!(
        local_slot_1, ambient_slot,
        "Local should evict Ambient loop first"
    );
    assert_eq!(
        backend.entity_loop_source(3),
        None,
        "evicted Ambient entity loop reference should be cleared"
    );
    assert_eq!(
        backend
            .source(local_slot_1)
            .map(|s| (s.priority, s.spatial_mode)),
        Some((SrcPriority::Local, SrcSpatialMode::HeadRelative)),
        "preempting local slot should carry Local priority and HeadRelative mode"
    );

    // Second Local preempts Entity loop; third Local preempts OneShot.
    assert_eq!(
        backend.start_local_sound(sfx_b, 310),
        Some(entity_slot),
        "second Local should evict Entity loop before OneShot"
    );
    assert_eq!(
        backend.start_local_sound(sfx_b, 320),
        Some(oneshot_slot),
        "third Local should evict OneShot"
    );

    // Lower-priority OneShot must never evict higher-priority Local sources.
    assert_eq!(
        backend.start_sound(Some([10.0, 0.0, 0.0]), 9, 0, sfx_a, 400),
        None,
        "OneShot must not preempt higher-priority Local sources"
    );
}

#[test]
fn source_pool_preempts_oldest_equal_priority_oneshot_without_loop_thrashing() {
    let config = AlConfig {
        max_sources: 3,
        ..AlConfig::default()
    };
    let mut backend = AlAudioBackend::new(MockAl::new(), config);
    let wav = sample_mono16_wav(22_050, 32);
    let Ok(sfx_a) = backend.register_wav("sound/a.wav", &wav) else {
        panic!("sfx_a should register");
    };
    let Ok(sfx_b) = backend.register_wav("sound/b.wav", &wav) else {
        panic!("sfx_b should register");
    };

    let Some(slot_t500) = backend.start_sound(Some([10.0, 0.0, 0.0]), 10, 0, sfx_a, 500) else {
        panic!("t=500 OneShot should allocate");
    };
    let Some(slot_t450) = backend.start_sound(Some([20.0, 0.0, 0.0]), 11, 0, sfx_a, 450) else {
        panic!("t=450 OneShot should allocate");
    };
    let Some(_slot_t600) = backend.start_sound(Some([30.0, 0.0, 0.0]), 12, 0, sfx_a, 600) else {
        panic!("t=600 OneShot should allocate");
    };
    assert_ne!(slot_t500, slot_t450, "distinct slots allocated");

    let Some(preempted) = backend.start_sound(Some([40.0, 0.0, 0.0]), 13, 0, sfx_b, 700) else {
        panic!("equal-priority OneShot should preempt oldest OneShot");
    };
    assert_eq!(
        preempted, slot_t450,
        "oldest OneShot (t=450) should be evicted before t=500 and t=600"
    );

    // Same-priority looping sounds must not thrash/evict one another on a full pool.
    backend.stop_all_sounds();
    backend.add_looping_sound(20, [10.0, 0.0, 0.0], [0.0; 3], sfx_a, 800);
    backend.add_looping_sound(21, [20.0, 0.0, 0.0], [0.0; 3], sfx_a, 810);
    backend.add_looping_sound(22, [30.0, 0.0, 0.0], [0.0; 3], sfx_a, 820);
    backend.add_looping_sound(23, [40.0, 0.0, 0.0], [0.0; 3], sfx_b, 830);
    assert_eq!(
        backend.entity_loop_source(23),
        None,
        "fourth Entity loop should not evict existing equal-priority Entity loops"
    );
    assert!(
        backend.entity_loop_source(20).is_some()
            && backend.entity_loop_source(21).is_some()
            && backend.entity_loop_source(22).is_some(),
        "original three Entity loops should remain intact"
    );
}

#[test]
fn locked_and_stream_sources_are_never_evicted() {
    let config = AlConfig {
        max_sources: 3,
        ..AlConfig::default()
    };
    let mut backend = AlAudioBackend::new(MockAl::new(), config);
    let wav = sample_mono16_wav(22_050, 32);
    let Ok(sfx_a) = backend.register_wav("sound/a.wav", &wav) else {
        panic!("sfx_a should register");
    };
    let Ok(sfx_b) = backend.register_wav("sound/b.wav", &wav) else {
        panic!("sfx_b should register");
    };

    let Some(locked_slot) = backend.start_sound(Some([1.0, 0.0, 0.0]), 20, 0, sfx_a, 800) else {
        panic!("locked candidate should allocate");
    };
    assert!(
        backend.lock_source(locked_slot),
        "locking valid slot should succeed"
    );
    let Some(stream_slot_1) =
        backend.raw_samples(0, AlFormat::Mono16, &[0, 1, 2, 3], 22_050, 1.0, 810)
    else {
        panic!("stream 0 should allocate");
    };
    let Some(stream_slot_2) =
        backend.raw_samples(1, AlFormat::Mono16, &[4, 5, 6, 7], 22_050, 1.0, 820)
    else {
        panic!("stream 1 should allocate");
    };
    assert_ne!(locked_slot, stream_slot_1, "distinct slots allocated");
    assert_ne!(stream_slot_1, stream_slot_2, "distinct stream slots");
    assert_eq!(
        backend.source(locked_slot).map(|s| s.lock_state),
        Some(SrcLockState::Locked),
        "user-locked source is marked Locked"
    );
    assert_eq!(
        backend.source(stream_slot_1).map(|s| s.priority),
        Some(SrcPriority::Stream),
        "stream source carries SrcPriority::Stream"
    );

    assert_eq!(
        backend.start_local_sound(sfx_b, 900),
        None,
        "Local must never evict locked or Stream sources"
    );
    assert_eq!(
        backend.raw_samples(2, AlFormat::Mono16, &[8, 9, 10, 11], 22_050, 1.0, 910),
        None,
        "new Stream must never evict locked or Stream sources"
    );

    assert!(
        backend.unlock_source(locked_slot),
        "unlocking valid slot should succeed"
    );
    assert_eq!(
        backend.start_local_sound(sfx_b, 920),
        Some(locked_slot),
        "only the unlocked slot should be reclaimed by Local"
    );
}

#[test]
fn looping_sound_deduplicates_and_updates_pose_and_velocity() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());
    let wav = sample_mono16_wav(22_050, 24);
    let Ok(sfx) = backend.register_wav("sound/world/hum1.wav", &wav) else {
        panic!("sfx should register");
    };

    backend.clear_looping_sounds();
    backend.add_looping_sound(42, [100.0, 50.0, 25.0], [10.0, 0.0, 0.0], sfx, 100);
    let Some(slot_42) = backend.entity_loop_source(42) else {
        panic!("entity 42 should have a looping source");
    };
    let Some(al_src_42) = backend.source(slot_42).map(|s| s.al_source) else {
        panic!("entity 42 slot should exist");
    };

    // Second call for entity 42 in same frame reuses slot and updates pose/velocity.
    backend.add_looping_sound(42, [200.0, -80.0, 40.0], [0.0, 15.0, -5.0], sfx, 105);
    assert_eq!(
        backend.entity_loop_source(42),
        Some(slot_42),
        "deduplicated entity loop must keep the same slot"
    );
    assert_eq!(
        backend.active_source_count(),
        1,
        "duplicate add_looping_sound must not allocate a second source"
    );

    let Some(mock_42) = backend.al().source(al_src_42) else {
        panic!("MockAl source for entity 42 should exist");
    };
    assert_eq!(
        mock_42.state,
        AlSourceState::Playing,
        "entity 42 loop should be playing"
    );
    assert_eq!(
        mock_42.loop_mode,
        SrcLoopMode::Looping,
        "entity 42 should have AL_LOOPING enabled"
    );
    assert_vec3_approx(
        mock_42.position,
        [80.0, 40.0, -200.0],
        "entity 42 OpenAL position converted from [200, -80, 40]",
    );
    assert_vec3_approx(
        mock_42.velocity,
        [-15.0, -5.0, 0.0],
        "entity 42 OpenAL velocity converted from [0, 15, -5]",
    );
}

#[test]
fn looping_sound_switches_sfx_and_stops_when_stale_or_explicitly_stopped() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());
    let wav1 = sample_mono16_wav(22_050, 24);
    let wav2 = sample_mono16_wav(11_025, 24);
    let Ok(sfx1) = backend.register_wav("sound/world/hum1.wav", &wav1) else {
        panic!("sfx1 should register");
    };
    let Ok(sfx2) = backend.register_wav("sound/world/hum2.wav", &wav2) else {
        panic!("sfx2 should register");
    };

    backend.clear_looping_sounds();
    backend.add_looping_sound(42, [100.0, 0.0, 0.0], [0.0; 3], sfx1, 100);
    backend.add_looping_sound(43, [10.0, 20.0, 30.0], [0.0; 3], sfx1, 100);
    backend.add_looping_sound(44, [50.0, 0.0, 0.0], [0.0; 3], sfx1, 100);
    let Some(al_src_42) = backend
        .entity_loop_source(42)
        .and_then(|idx| backend.source(idx))
        .map(|s| s.al_source)
    else {
        panic!("entity 42 OpenAL source should exist");
    };
    let Some(al_src_43) = backend
        .entity_loop_source(43)
        .and_then(|idx| backend.source(idx))
        .map(|s| s.al_source)
    else {
        panic!("entity 43 OpenAL source should exist");
    };
    backend.update(110);
    assert_eq!(
        backend.active_source_count(),
        3,
        "all three refreshed loops survive Frame 1 update"
    );

    // Explicit stop_looping_sound stops entity 44 immediately.
    backend.stop_looping_sound(44);
    assert_eq!(
        backend.entity_loop_source(44),
        None,
        "explicitly stopped entity 44 loop should be released"
    );

    // Frame 2: only entity 42 is refreshed (switching to sfx2); entity 43 becomes stale.
    backend.clear_looping_sounds();
    backend.add_looping_sound(42, [300.0, 0.0, 0.0], [0.0; 3], sfx2, 200);
    backend.update(200);

    assert_eq!(
        backend.active_source_count(),
        1,
        "stale entity 43 loop should stop automatically on update"
    );
    assert_eq!(
        backend.entity_loop_source(43),
        None,
        "entity 43 loop slot should be released"
    );
    assert_eq!(
        backend.al().source_state(al_src_43),
        AlSourceState::Stopped,
        "entity 43 OpenAL source should be stopped"
    );
    assert_eq!(
        backend.al().source(al_src_43).and_then(|s| s.buffer),
        None,
        "stopped stale loop should detach its OpenAL buffer"
    );

    let Some(sfx2_buf) = backend.sfx_info(sfx2).map(|i| i.buffer_id) else {
        panic!("sfx2 buffer id should exist");
    };
    assert_eq!(
        backend.al().source(al_src_42).and_then(|s| s.buffer),
        Some(sfx2_buf),
        "entity 42 loop should switch to sfx2 buffer"
    );

    // Frame 3: entity 42 is no longer added -> stops on next update.
    backend.update(300);
    assert_eq!(
        backend.active_source_count(),
        0,
        "unrefreshed entity 42 loop stops on Frame 3 update"
    );
    assert_eq!(
        backend.al().source_state(al_src_42),
        AlSourceState::Stopped,
        "entity 42 OpenAL source stopped"
    );
}

#[test]
fn updates_entity_tracked_sources_hearing_through_entity_and_retires_finished_oneshots() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());
    let wav = sample_mono16_wav(22_050, 16);
    let Ok(sfx) = backend.register_wav("sound/footstep.wav", &wav) else {
        panic!("footstep WAV should register");
    };

    backend.respatialize(
        0,
        [100.0, 0.0, 0.0],
        [0.0; 3],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );

    // Entity 0 within 48 units of listener -> first-person HeadRelative local sound.
    backend.update_entity_position(0, [110.0, 0.0, 0.0]);
    let Some(self_slot) = backend.start_sound(None, 0, 1, sfx, 100) else {
        panic!("self entity sound should allocate");
    };
    assert_eq!(
        backend
            .source(self_slot)
            .map(|s| (s.spatial_mode, s.priority)),
        Some((SrcSpatialMode::HeadRelative, SrcPriority::Local)),
        "first-person self entity sound should be HeadRelative with Local priority"
    );

    // Entity 5 is another actor -> tracked World3D source.
    backend.update_entity_position(5, [200.0, 50.0, 10.0]);
    let Some(ent5_slot) = backend.start_sound(None, 5, 2, sfx, 110) else {
        panic!("entity 5 tracked sound should allocate");
    };
    let Some(ent5_al) = backend.source(ent5_slot).map(|s| s.al_source) else {
        panic!("entity 5 al source should exist");
    };
    assert_vec3_approx(
        backend
            .al()
            .source(ent5_al)
            .map_or([0.0; 3], |s| s.position),
        [-50.0, 10.0, -200.0],
        "initial entity 5 position in OpenAL space",
    );

    // Move entity 5 and run update -> OpenAL source position follows entity 5.
    backend.update_entity_position(5, [250.0, -30.0, 40.0]);
    backend.update(120);
    assert_vec3_approx(
        backend
            .al()
            .source(ent5_al)
            .map_or([0.0; 3], |s| s.position),
        [30.0, 40.0, -250.0],
        "entity 5 tracked source moved on update",
    );

    // Mute and unmute affect active source gain cleanly.
    backend.set_mute_state(AlMuteState::Muted);
    assert_approx(
        backend.al().source(ent5_al).map_or(-1.0, |s| s.gain),
        0.0,
        "muted source gain becomes 0.0",
    );
    backend.set_mute_state(AlMuteState::Active);
    assert_approx(
        backend.al().source(ent5_al).map_or(-1.0, |s| s.gain),
        backend.config().gain_scale,
        "unmuted source gain restores gain_scale",
    );

    // Simulate entity 5's one-shot finishing playback -> retired on update.
    backend.al_mut().finish_source(ent5_al);
    backend.update(200);
    assert_eq!(
        backend.source(ent5_slot).map(|s| s.lifecycle),
        Some(SrcLifecycle::Inactive),
        "finished one-shot should be retired to Inactive"
    );
    assert_eq!(
        backend.active_source_count(),
        1,
        "only the unfinished self sound remains active"
    );

    // Invalid handles and out-of-range entity numbers are ignored cleanly.
    assert_eq!(
        backend.start_sound(Some([0.0; 3]), 1, 0, AlSfxHandle(999), 210),
        None,
        "invalid sfx handle should return None"
    );
    assert_eq!(
        backend.start_sound(None, -5, 0, sfx, 210),
        None,
        "negative entity_num with origin=None should return None"
    );
}

#[test]
fn streams_raw_pcm_queues_recycles_processed_buffers_and_cleans_up() {
    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());

    let Some(slot_idx) =
        backend.raw_samples(0, AlFormat::Stereo16, &[1, 2, 3, 4], 44_100, 0.5, 100)
    else {
        panic!("first raw stream packet should allocate stream slot");
    };
    let Some(stream_al) = backend.source(slot_idx).map(|s| s.al_source) else {
        panic!("stream slot should exist");
    };
    let _ = backend.raw_samples(0, AlFormat::Stereo16, &[5, 6, 7, 8], 44_100, 0.5, 110);

    assert_eq!(
        backend.al().live_buffer_count(),
        2,
        "two stream buffers allocated for two queued chunks"
    );
    assert_eq!(
        backend
            .al()
            .source(stream_al)
            .map(|s| s.queued_buffers.len()),
        Some(2),
        "two buffers queued on stream source"
    );
    assert_eq!(
        backend.al().source_state(stream_al),
        AlSourceState::Playing,
        "stream source should be playing"
    );

    // Recycle processed buffer instead of allocating a third buffer.
    backend.al_mut().advance_processed_buffers(stream_al, 1);
    let _ = backend.raw_samples(0, AlFormat::Stereo16, &[9, 10, 11, 12], 44_100, 0.5, 120);
    assert_eq!(
        backend.al().live_buffer_count(),
        2,
        "processed stream buffer should be recycled without allocating a third buffer"
    );

    // Mark all queued buffers finished -> update drains and releases stream resources cleanly.
    backend.al_mut().finish_source(stream_al);
    backend.update(200);
    assert_eq!(
        backend.active_source_count(),
        0,
        "drained stream slot should be unlocked and released"
    );
    assert_eq!(
        backend.al().live_buffer_count(),
        0,
        "drained stream buffers should be deleted"
    );
}

#[test]
fn loads_real_q3a_wav_assets_from_pak0_and_uploads_buffers() {
    let Some((rocket_wav, jumppad_wav)) = load_real_q3a_rocket_and_jumppad() else {
        return;
    };

    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());

    let Ok(rocket_sfx) = backend.register_wav(ROCKET_WAV_PATH, &rocket_wav) else {
        panic!("real Q3A {ROCKET_WAV_PATH} should decode and upload to OpenAL buffer");
    };
    let Ok(rocket_sfx_cached) =
        backend.register_wav("SOUND\\WEAPONS\\ROCKET\\ROCKLF1A.WAV", &rocket_wav)
    else {
        panic!("re-registering cached Q3A WAV should succeed");
    };
    assert_eq!(
        rocket_sfx, rocket_sfx_cached,
        "duplicate registration should reuse cached AlSfxHandle"
    );

    let Ok(jumppad_sfx) = backend.register_wav(JUMPPAD_WAV_PATH, &jumppad_wav) else {
        panic!("real Q3A {JUMPPAD_WAV_PATH} should decode and upload to OpenAL buffer");
    };

    for (label, handle) in [
        (ROCKET_WAV_PATH, rocket_sfx),
        (JUMPPAD_WAV_PATH, jumppad_sfx),
    ] {
        let Some(info) = backend.sfx_info(handle) else {
            panic!("metadata missing for {label}");
        };
        assert!(info.sample_rate > 0, "{label} sample rate must be positive");
        assert!(
            info.samples > 0,
            "{label} sample frame count must be positive"
        );
        let Some(buf) = backend.al().buffer(info.buffer_id) else {
            panic!("MockAl buffer missing for {label}");
        };
        assert!(
            !buf.data.is_empty(),
            "{label} uploaded PCM bytes must be non-empty"
        );
        assert_eq!(
            buf.format,
            Some(info.format),
            "{label} buffer format matches"
        );
        assert_eq!(
            buf.sample_rate, info.sample_rate,
            "{label} buffer rate matches"
        );
    }

    assert_eq!(
        backend.al().live_buffer_count(),
        2,
        "two real Q3A WAV assets occupy exactly two OpenAL buffers"
    );
}

#[test]
fn plays_spatializes_and_shuts_down_real_q3a_wav_assets_cleanly() {
    let Some((rocket_wav, jumppad_wav)) = load_real_q3a_rocket_and_jumppad() else {
        return;
    };

    let mut backend = AlAudioBackend::new(MockAl::new(), AlConfig::default());
    let Ok(rocket_sfx) = backend.register_wav(ROCKET_WAV_PATH, &rocket_wav) else {
        panic!("real Q3A rocket WAV should register");
    };
    let Ok(jumppad_sfx) = backend.register_wav(JUMPPAD_WAV_PATH, &jumppad_wav) else {
        panic!("real Q3A jumppad WAV should register");
    };

    backend.respatialize(
        0,
        [256.0, -128.0, 64.0],
        [320.0, 0.0, 0.0],
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    );
    assert_vec3_approx(
        backend.al().listener().position,
        [128.0, 64.0, -256.0],
        "listener position converted to OpenAL Y-up",
    );

    let Some(rocket_slot) = backend.start_sound(Some([512.0, 64.0, 96.0]), 7, 2, rocket_sfx, 1000)
    else {
        panic!("3D rocket fire sound should start");
    };
    let Some(jumppad_slot) = backend.start_local_sound(jumppad_sfx, 1010) else {
        panic!("local jumppad sound should start");
    };
    backend.clear_looping_sounds();
    backend.add_looping_sound(
        12,
        [400.0, -200.0, 32.0],
        [900.0, 0.0, 0.0],
        rocket_sfx,
        1020,
    );
    backend.update(1020);
    assert_eq!(backend.active_source_count(), 3, "three sounds active");

    let Some(rocket_al) = backend.source(rocket_slot).map(|s| s.al_source) else {
        panic!("rocket slot should exist");
    };
    let Some(jumppad_al) = backend.source(jumppad_slot).map(|s| s.al_source) else {
        panic!("jumppad slot should exist");
    };
    let rocket_pos = backend
        .al()
        .source(rocket_al)
        .map_or([0.0; 3], |s| s.position);
    assert_vec3_approx(rocket_pos, [-64.0, 96.0, -512.0], "rocket OpenAL position");
    assert_eq!(
        backend.al().source(jumppad_al).map(|s| s.spatial_mode),
        Some(SrcSpatialMode::HeadRelative),
        "jumppad local source is HeadRelative"
    );
    let jumppad_rolloff = backend
        .al()
        .source(jumppad_al)
        .map_or(-1.0, |s| s.rolloff_factor);
    assert_approx(jumppad_rolloff, 0.0, "HeadRelative source has zero rolloff");

    let calls = backend.al().calls();
    assert!(
        calls.iter().any(|c| matches!(c, AlCall::BufferData { .. }))
            && calls.iter().any(|c| matches!(c, AlCall::SourcePlay(_))),
        "MockAl recorded BufferData uploads and SourcePlay calls"
    );

    backend.stop_all_sounds();
    assert_eq!(backend.active_source_count(), 0, "all sounds stopped");
    assert_eq!(
        backend.al().source_state(rocket_al),
        AlSourceState::Stopped,
        "rocket OpenAL source stopped"
    );

    backend.shutdown();
    assert_eq!(backend.total_source_count(), 0, "shutdown clears sources");
    assert_eq!(backend.sfx_count(), 0, "shutdown clears sfx registry");
    assert_eq!(
        backend.al().live_source_count(),
        0,
        "zero leaked AL sources"
    );
    assert_eq!(
        backend.al().live_buffer_count(),
        0,
        "zero leaked AL buffers"
    );
}
