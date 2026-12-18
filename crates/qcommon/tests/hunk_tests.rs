use std::error::Error;
use std::fmt;

use ioq3_qcommon::hunk::{
    BYTES_PER_MIB, CACHE_LINE_ALIGN, DEFAULT_HUNK_ALIGN, DEFAULT_HUNK_MEGS,
    DEFAULT_SMALL_ZONE_BYTES, DEFAULT_ZONE_MEGS, EngineMemory, EngineMemoryConfig, Hunk, HunkAlign,
    HunkError, HunkPref, HunkSide, IOQ3_DEFAULT_HUNK_MEGS, IOQ3_DEFAULT_ZONE_MEGS, MemTag, MemZone,
    ZoneError,
};

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err:?}"),
    }
}

// ============================================================================
// Tagged Memory Zone (MemZone) tests
// ============================================================================

#[test]
fn zone_tag_malloc_zero_init_read_write_and_free() {
    let mut zone = MemZone::new(1024);
    assert_eq!(
        zone.capacity_bytes(),
        1024,
        "initial capacity must match budget"
    );
    assert_eq!(
        zone.available_memory(),
        1024,
        "initial available memory must equal capacity"
    );

    let handle = must_ok(zone.tag_malloc(128, MemTag::General), "allocate 128 bytes");
    assert_eq!(
        must_ok(zone.tag_of(handle), "query handle tag"),
        MemTag::General,
        "tag_of must match allocated tag"
    );
    assert_eq!(
        zone.allocated_bytes(),
        128,
        "allocated_bytes must reflect live allocation"
    );
    assert_eq!(
        zone.available_memory(),
        896,
        "available_memory must decrease by allocated bytes"
    );
    assert_eq!(
        zone.peak_bytes(),
        128,
        "peak_bytes must track high-water mark"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::General),
        128,
        "general tag byte count must match"
    );

    {
        let data = must_ok(zone.get(handle), "read initial zeroed buffer");
        assert_eq!(data.len(), 128, "slice length must match requested size");
        assert!(
            data.iter().all(|&b| b == 0),
            "tag_malloc must return zero-initialized memory"
        );
    }

    {
        let data_mut = must_ok(zone.get_mut(handle), "mutable borrow of zone block");
        for (idx, byte) in data_mut.iter_mut().enumerate() {
            *byte = must_ok(u8::try_from(idx % 251), "pattern byte fits in u8");
        }
    }

    {
        let data = must_ok(zone.get(handle), "read back written pattern");
        for (idx, &byte) in data.iter().enumerate() {
            let expected = must_ok(u8::try_from(idx % 251), "expected byte fits in u8");
            assert_eq!(byte, expected, "data mismatch at offset {idx}");
        }
    }

    must_ok(zone.free(handle), "free live zone handle");
    assert_eq!(
        zone.allocated_bytes(),
        0,
        "allocated_bytes must drop to zero after free"
    );
    assert_eq!(
        zone.available_memory(),
        1024,
        "available_memory must recover after free"
    );
    assert_eq!(
        zone.active_blocks(),
        0,
        "active_blocks must be zero after free"
    );
    assert_eq!(
        zone.peak_bytes(),
        128,
        "peak_bytes must retain prior high-water mark after free"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::General),
        0,
        "general tag bytes must be zero after free"
    );
}

#[test]
fn zone_double_free_and_slot_reuse_generation_guard() {
    let mut zone = MemZone::new(512);
    let first = must_ok(zone.tag_malloc(64, MemTag::General), "allocate first block");
    assert_eq!(first.index(), 0, "first handle should use slot 0");
    assert_eq!(first.generation(), 1, "first handle should start at gen 1");

    must_ok(zone.free(first), "free first block");

    assert_eq!(
        zone.free(first),
        Err(ZoneError::DoubleFree),
        "freeing an already freed handle must return DoubleFree"
    );
    assert_eq!(
        zone.get(first),
        Err(ZoneError::InvalidHandle),
        "get on a freed handle must return InvalidHandle"
    );
    assert_eq!(
        zone.get_mut(first),
        Err(ZoneError::InvalidHandle),
        "get_mut on a freed handle must return InvalidHandle"
    );

    // Reusing slot 0 must bump the generation so the old handle stays invalid.
    let second = must_ok(
        zone.tag_malloc(32, MemTag::Renderer),
        "allocate second block reusing slot 0",
    );
    assert_eq!(second.index(), 0, "freed slot 0 should be reused");
    assert_eq!(
        second.generation(),
        2,
        "reused slot must carry incremented generation"
    );

    must_ok(zone.get_mut(second), "borrow second block mutably").fill(0x5A);

    assert_eq!(
        zone.get(first),
        Err(ZoneError::InvalidHandle),
        "stale handle from previous generation must not alias reused slot"
    );
    assert_eq!(
        zone.free(first),
        Err(ZoneError::DoubleFree),
        "freeing stale handle after slot reuse must return DoubleFree and preserve live slot"
    );
    assert!(
        must_ok(zone.get(second), "read live second block")
            .iter()
            .all(|&b| b == 0x5A),
        "failed stale free must not disturb live allocation in reused slot"
    );

    must_ok(zone.free(second), "free second block");
    assert_eq!(
        zone.free(second),
        Err(ZoneError::DoubleFree),
        "second handle double-free must also be detected"
    );
}

#[test]
fn zone_free_tags_frees_only_target_tag() {
    let mut zone = MemZone::new(4096);

    let general_a = must_ok(zone.tag_malloc(100, MemTag::General), "alloc general_a");
    let botlib_a = must_ok(zone.tag_malloc(256, MemTag::Botlib), "alloc botlib_a");
    let renderer_a = must_ok(zone.tag_malloc(300, MemTag::Renderer), "alloc renderer_a");
    let botlib_b = must_ok(zone.tag_malloc(512, MemTag::Botlib), "alloc botlib_b");
    let general_b = must_ok(zone.tag_malloc(64, MemTag::General), "alloc general_b");
    let renderer_b = must_ok(zone.tag_malloc(128, MemTag::Renderer), "alloc renderer_b");

    must_ok(zone.get_mut(general_a), "fill general_a").fill(0x11);
    must_ok(zone.get_mut(botlib_a), "fill botlib_a").fill(0x22);
    must_ok(zone.get_mut(renderer_a), "fill renderer_a").fill(0x33);
    must_ok(zone.get_mut(botlib_b), "fill botlib_b").fill(0x44);
    must_ok(zone.get_mut(general_b), "fill general_b").fill(0x55);
    must_ok(zone.get_mut(renderer_b), "fill renderer_b").fill(0x66);

    assert_eq!(
        zone.tag_bytes(MemTag::Botlib),
        768,
        "botlib bytes before free_tags must sum both botlib blocks"
    );

    let freed = zone.free_tags(MemTag::Botlib);
    assert_eq!(
        freed, 768,
        "free_tags(Botlib) must return exact freed byte total"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::Botlib),
        0,
        "botlib bytes must be zero after free_tags(Botlib)"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::General),
        164,
        "general bytes must be untouched by free_tags(Botlib)"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::Renderer),
        428,
        "renderer bytes must be untouched by free_tags(Botlib)"
    );
    assert_eq!(
        zone.active_blocks(),
        4,
        "only the 2 botlib blocks should have been freed"
    );

    // Botlib handles are now invalidated.
    assert_eq!(
        zone.get(botlib_a),
        Err(ZoneError::InvalidHandle),
        "freed botlib_a handle must fail get"
    );
    assert_eq!(
        zone.free(botlib_b),
        Err(ZoneError::DoubleFree),
        "freed botlib_b handle must report DoubleFree on explicit free"
    );

    // General and Renderer blocks remain readable with intact contents.
    assert!(
        must_ok(zone.get(general_a), "read general_a")
            .iter()
            .all(|&b| b == 0x11),
        "general_a data must remain intact"
    );
    assert!(
        must_ok(zone.get(renderer_a), "read renderer_a")
            .iter()
            .all(|&b| b == 0x33),
        "renderer_a data must remain intact"
    );
    assert!(
        must_ok(zone.get(general_b), "read general_b")
            .iter()
            .all(|&b| b == 0x55),
        "general_b data must remain intact"
    );
    assert!(
        must_ok(zone.get(renderer_b), "read renderer_b")
            .iter()
            .all(|&b| b == 0x66),
        "renderer_b data must remain intact"
    );

    let stats = zone.stats();
    assert_eq!(stats.allocated_bytes, 592, "stats allocated_bytes mismatch");
    assert_eq!(
        stats.available_bytes, 3504,
        "stats available_bytes mismatch"
    );
    assert_eq!(stats.peak_bytes, 1360, "stats peak_bytes mismatch");
    assert_eq!(stats.active_blocks, 4, "stats active_blocks mismatch");
    assert_eq!(stats.general_bytes, 164, "stats general_bytes mismatch");
    assert_eq!(stats.botlib_bytes, 0, "stats botlib_bytes mismatch");
    assert_eq!(stats.renderer_bytes, 428, "stats renderer_bytes mismatch");
}

#[test]
fn zone_static_tag_preserved_across_free_and_free_tags() {
    let mut zone = MemZone::new(256);
    let static_handle = must_ok(zone.tag_malloc(16, MemTag::Static), "alloc static block");
    must_ok(zone.get_mut(static_handle), "write static block").copy_from_slice(b"0123456789abcdef");

    // Matching Q3A `Z_Free`: TAG_STATIC is a no-op and never released.
    must_ok(zone.free(static_handle), "free on static block is a no-op");
    assert_eq!(
        zone.free_tags(MemTag::Static),
        0,
        "free_tags(Static) must preserve static allocations"
    );
    assert_eq!(
        must_ok(zone.get(static_handle), "read static block"),
        b"0123456789abcdef",
        "static block data must stay readable after free and free_tags"
    );
    assert_eq!(
        zone.tag_bytes(MemTag::Static),
        16,
        "static tag bytes must remain accounted for"
    );

    // Full zone clear resets everything including static blocks.
    zone.clear();
    assert_eq!(
        zone.allocated_bytes(),
        0,
        "clear must reset allocated bytes"
    );
    assert_eq!(
        zone.get(static_handle),
        Err(ZoneError::InvalidHandle),
        "clear must invalidate prior handles"
    );
}

#[test]
fn zone_error_paths_and_memtag_conversions() {
    let mut zone = MemZone::new(128);

    assert_eq!(
        zone.tag_malloc(0, MemTag::General),
        Err(ZoneError::InvalidSize),
        "zero-size allocation must return InvalidSize"
    );
    assert_eq!(
        zone.tag_malloc(16, MemTag::Free),
        Err(ZoneError::InvalidTag),
        "TAG_FREE allocation must return InvalidTag"
    );
    assert_eq!(
        zone.tag_malloc(200, MemTag::General),
        Err(ZoneError::OutOfMemory {
            requested: 200,
            available: 128,
        }),
        "allocation exceeding capacity must return OutOfMemory"
    );

    let handle = must_ok(zone.malloc(64), "allocate 64 bytes");
    assert_eq!(
        zone.tag_malloc(65, MemTag::General),
        Err(ZoneError::OutOfMemory {
            requested: 65,
            available: 64,
        }),
        "allocation exceeding remaining budget must report exact available bytes"
    );

    // Cross-zone handle with an out-of-range index returns InvalidHandle.
    let mut other_zone = MemZone::new(256);
    let _other_a = must_ok(other_zone.malloc(8), "other_zone first block");
    let other_b = must_ok(other_zone.malloc(8), "other_zone second block");
    assert_eq!(
        zone.get(other_b),
        Err(ZoneError::InvalidHandle),
        "handle from another zone with out-of-bounds index must fail get"
    );
    assert_eq!(
        zone.free(other_b),
        Err(ZoneError::InvalidHandle),
        "handle from another zone with out-of-bounds index must fail free"
    );

    // Verify Display and Error impls on ZoneError.
    let msg = ZoneError::OutOfMemory {
        requested: 65,
        available: 64,
    }
    .to_string();
    assert!(
        msg.contains("65") && msg.contains("64"),
        "ZoneError Display must include requested and available sizes: {msg}"
    );
    assert!(
        ZoneError::DoubleFree.source().is_none(),
        "ZoneError implements std::error::Error with no lower source"
    );

    // Verify MemTag integer roundtrip and Display.
    let all_tags = [
        (0, MemTag::Free, "free"),
        (1, MemTag::General, "general"),
        (2, MemTag::Botlib, "botlib"),
        (3, MemTag::Renderer, "renderer"),
        (4, MemTag::Small, "small"),
        (5, MemTag::Static, "static"),
    ];
    for (raw, tag, name) in all_tags {
        assert_eq!(tag.as_i32(), raw, "as_i32 mismatch for {tag}");
        assert_eq!(
            MemTag::from_i32(raw),
            Some(tag),
            "from_i32 mismatch for {raw}"
        );
        assert_eq!(MemTag::try_from(raw), Ok(tag), "TryFrom mismatch for {raw}");
        assert_eq!(tag.to_string(), name, "Display mismatch for {tag}");
    }
    assert_eq!(
        MemTag::try_from(99),
        Err(ZoneError::InvalidTag),
        "unknown tag integer must fail TryFrom with InvalidTag"
    );

    must_ok(zone.free(handle), "free live handle");
}

// ============================================================================
// Dual-ended Hunk Arena (Hunk) tests
// ============================================================================

#[test]
fn hunk_dual_ended_low_and_high_meet_in_middle_without_overlap() {
    let total = 512;
    let mut hunk = Hunk::new(total);
    assert_eq!(
        hunk.memory_remaining(),
        total,
        "fresh hunk must have full capacity remaining"
    );

    // Alternate 64-byte allocations from Low and High until completely full (4 each = 512 bytes).
    let mut slices = Vec::new();
    for round in 0..4_usize {
        let low = must_ok(hunk.alloc(64, HunkPref::Low), "alloc low 64");
        assert_eq!(low.side(), HunkSide::Low, "Low pref must land on Low side");
        assert_eq!(
            low.offset(),
            round * 64,
            "Low slice offset must grow upward monotonically"
        );
        let low_fill = must_ok(u8::try_from(0x10 + round), "low fill fits in u8");
        must_ok(hunk.slice_mut(low), "write low slice").fill(low_fill);
        slices.push((low, low_fill));

        let high = must_ok(hunk.alloc(64, HunkPref::High), "alloc high 64");
        assert_eq!(
            high.side(),
            HunkSide::High,
            "High pref must land on High side"
        );
        assert_eq!(
            high.offset(),
            total - (round + 1) * 64,
            "High slice offset must grow downward monotonically"
        );
        let high_fill = must_ok(u8::try_from(0x80 + round), "high fill fits in u8");
        must_ok(hunk.slice_mut(high), "write high slice").fill(high_fill);
        slices.push((high, high_fill));
    }

    assert_eq!(
        hunk.memory_remaining(),
        0,
        "hunk must have 0 bytes remaining once Low and High meet"
    );

    // Further allocations on either side must return OutOfMemory without corrupting data.
    assert_eq!(
        hunk.alloc(1, HunkPref::Low),
        Err(HunkError::OutOfMemory {
            requested: 1,
            remaining: 0,
        }),
        "Low alloc on full hunk must return OutOfMemory"
    );
    assert_eq!(
        hunk.alloc(1, HunkPref::High),
        Err(HunkError::OutOfMemory {
            requested: 1,
            remaining: 0,
        }),
        "High alloc on full hunk must return OutOfMemory"
    );
    assert_eq!(
        hunk.alloc_temp(1),
        Err(HunkError::OutOfMemory {
            requested: 1,
            remaining: 0,
        }),
        "Temp alloc on full hunk must return OutOfMemory"
    );

    // Verify pairwise non-overlap and intact byte patterns for every single slice.
    for (i, &(slice_a, fill_a)) in slices.iter().enumerate() {
        let data = must_ok(hunk.slice(slice_a), "read slice_a");
        assert_eq!(data.len(), 64, "slice length mismatch at index {i}");
        assert!(
            data.iter().all(|&b| b == fill_a),
            "slice {i} data was corrupted (expected 0x{fill_a:02x})"
        );
        let a_start = slice_a.offset();
        let a_end = a_start + slice_a.len();
        for (j, &(slice_b, _)) in slices.iter().enumerate().skip(i + 1) {
            let b_start = slice_b.offset();
            let b_end = b_start + slice_b.len();
            assert!(
                a_end <= b_start || b_end <= a_start,
                "slices {i} ({a_start}..{a_end}) and {j} ({b_start}..{b_end}) must not overlap"
            );
        }
    }

    let stats = hunk.stats();
    assert_eq!(stats.low_permanent, 256, "low_permanent must be 256");
    assert_eq!(stats.high_permanent, 256, "high_permanent must be 256");
    assert_eq!(stats.total_in_use, 512, "total_in_use must be 512");
    assert_eq!(stats.remaining, 0, "stats.remaining must be 0");
}

#[test]
fn hunk_alignment_32_64_128_and_zero_initialization() {
    let mut hunk = Hunk::new(2048);

    // Default 32-byte alignment on Low and High with odd sizes.
    let low_32_a = must_ok(hunk.alloc(13, HunkPref::Low), "alloc low_32_a");
    let low_32_b = must_ok(hunk.alloc(7, HunkPref::Low), "alloc low_32_b");
    assert_eq!(
        low_32_a.offset() % DEFAULT_HUNK_ALIGN,
        0,
        "low_32_a must be 32-byte aligned"
    );
    assert_eq!(
        low_32_b.offset() % DEFAULT_HUNK_ALIGN,
        0,
        "low_32_b must be 32-byte aligned"
    );
    assert_eq!(
        low_32_b.offset(),
        32,
        "second 32-aligned low slice starts at 32"
    );
    assert_eq!(low_32_a.len(), 13, "requested length must be preserved");

    // 64-byte alignment via HunkAlign::CacheLine64 and alloc_align.
    let low_64 = must_ok(
        hunk.alloc_with_align(19, HunkAlign::CacheLine64, HunkPref::Low),
        "alloc low_64",
    );
    assert_eq!(
        low_64.offset() % CACHE_LINE_ALIGN,
        0,
        "low_64 must be 64-byte aligned"
    );
    assert_eq!(low_64.offset(), 64, "low_64 starts at 64");

    // 128-byte alignment on Low and High.
    let low_128 = must_ok(hunk.alloc_align(25, 128, HunkPref::Low), "alloc low_128");
    assert_eq!(
        low_128.offset() % 128,
        0,
        "low_128 must be 128-byte aligned"
    );
    assert_eq!(low_128.offset(), 128, "low_128 starts at 128");

    let high_32 = must_ok(hunk.alloc(11, HunkPref::High), "alloc high_32");
    assert_eq!(
        high_32.offset() % DEFAULT_HUNK_ALIGN,
        0,
        "high_32 must be 32-byte aligned"
    );
    let high_64 = must_ok(hunk.alloc_align(17, 64, HunkPref::High), "alloc high_64");
    assert_eq!(high_64.offset() % 64, 0, "high_64 must be 64-byte aligned");
    let high_128 = must_ok(hunk.alloc_align(29, 128, HunkPref::High), "alloc high_128");
    assert_eq!(
        high_128.offset() % 128,
        0,
        "high_128 must be 128-byte aligned"
    );

    // Every freshly allocated slice must be zero-initialized.
    for slice in [
        low_32_a, low_32_b, low_64, low_128, high_32, high_64, high_128,
    ] {
        assert!(
            must_ok(hunk.slice(slice), "read fresh slice")
                .iter()
                .all(|&b| b == 0),
            "fresh hunk slice at offset {} must be zero-filled",
            slice.offset()
        );
    }

    // Dirty the memory, clear, and verify reallocation is zero-filled again.
    must_ok(hunk.slice_mut(low_32_a), "dirty low_32_a").fill(0xFF);
    must_ok(hunk.slice_mut(high_128), "dirty high_128").fill(0xEE);
    hunk.clear();

    let fresh_low = must_ok(hunk.alloc(64, HunkPref::Low), "realloc fresh_low");
    let fresh_high = must_ok(
        hunk.alloc_align(128, 128, HunkPref::High),
        "realloc fresh_high",
    );
    assert!(
        must_ok(hunk.slice(fresh_low), "read fresh_low")
            .iter()
            .all(|&b| b == 0),
        "reallocated low slice after clear must be zero-filled"
    );
    assert!(
        must_ok(hunk.slice(fresh_high), "read fresh_high")
            .iter()
            .all(|&b| b == 0),
        "reallocated high slice after clear must be zero-filled"
    );

    // Non-multiple total size must still produce aligned offsets on High.
    let mut odd_hunk = Hunk::new(300);
    let odd_high = must_ok(
        odd_hunk.alloc_align(20, 128, HunkPref::High),
        "alloc odd_high",
    );
    assert_eq!(
        odd_high.offset() % 128,
        0,
        "High allocation in non-multiple hunk must still be 128-byte aligned"
    );
    assert_eq!(
        odd_high.offset(),
        256,
        "256 is highest 128-aligned start for 20 bytes in 300"
    );
}

#[test]
fn hunk_set_mark_and_clear_to_mark_invalidates_only_post_mark_handles() {
    let mut hunk = Hunk::new(1024);
    assert!(!hunk.check_mark(), "mark must initially be unset");

    // Pre-mark permanent allocations on both ends.
    let pre_low = must_ok(hunk.alloc(64, HunkPref::Low), "alloc pre_low");
    let pre_high = must_ok(hunk.alloc(64, HunkPref::High), "alloc pre_high");
    must_ok(hunk.slice_mut(pre_low), "fill pre_low").fill(0xAA);
    must_ok(hunk.slice_mut(pre_high), "fill pre_high").fill(0xBB);

    must_ok(hunk.set_mark(), "set initial mark");
    assert!(hunk.check_mark(), "mark must be active after set_mark");
    assert_eq!(
        hunk.set_mark(),
        Err(HunkError::MarkAlreadySet),
        "calling set_mark while mark is active must return MarkAlreadySet"
    );

    // Post-mark permanent allocations on both ends plus a temporary block.
    let post_low = must_ok(hunk.alloc(128, HunkPref::Low), "alloc post_low");
    let post_high = must_ok(hunk.alloc(96, HunkPref::High), "alloc post_high");
    must_ok(hunk.slice_mut(post_low), "fill post_low").fill(0xCC);
    must_ok(hunk.slice_mut(post_high), "fill post_high").fill(0xDD);
    let post_temp = must_ok(hunk.alloc_temp(64), "alloc post_temp");
    must_ok(hunk.slice_mut(post_temp), "fill post_temp").fill(0xEE);

    // Clear back to mark (like `vid_restart`).
    hunk.clear_to_mark();
    assert!(
        hunk.check_mark(),
        "clear_to_mark keeps the mark active for subsequent restarts"
    );

    // Pre-mark allocations survive and retain their contents.
    assert!(
        must_ok(hunk.slice(pre_low), "read pre_low after clear_to_mark")
            .iter()
            .all(|&b| b == 0xAA),
        "pre_low must remain readable with intact data after clear_to_mark"
    );
    assert!(
        must_ok(hunk.slice(pre_high), "read pre_high after clear_to_mark")
            .iter()
            .all(|&b| b == 0xBB),
        "pre_high must remain readable with intact data after clear_to_mark"
    );

    // Post-mark and temp handles are now stale.
    assert_eq!(
        hunk.slice(post_low),
        Err(HunkError::StaleSlice),
        "post_low must return StaleSlice after clear_to_mark"
    );
    assert_eq!(
        hunk.slice_mut(post_high),
        Err(HunkError::StaleSlice),
        "post_high must return StaleSlice after clear_to_mark"
    );
    assert_eq!(
        hunk.slice(post_temp),
        Err(HunkError::StaleSlice),
        "post_temp must return StaleSlice after clear_to_mark"
    );

    // Allocating again after clear_to_mark reuses the freed offset, is zero-filled,
    // and still rejects the old handle that pointed to the exact same offset.
    let post_low_v2 = must_ok(hunk.alloc(128, HunkPref::Low), "alloc post_low_v2");
    assert_eq!(
        post_low_v2.offset(),
        post_low.offset(),
        "new post-mark allocation should reuse the freed post-mark offset"
    );
    assert!(
        must_ok(hunk.slice(post_low_v2), "read post_low_v2")
            .iter()
            .all(|&b| b == 0),
        "reused post-mark slice must be zero-initialized"
    );
    assert_eq!(
        hunk.slice(post_low),
        Err(HunkError::StaleSlice),
        "old post-mark handle at the same offset must still return StaleSlice"
    );

    // Second clear_to_mark invalidates post_low_v2 while pre-mark slices remain live.
    hunk.clear_to_mark();
    assert_eq!(
        hunk.slice(post_low_v2),
        Err(HunkError::StaleSlice),
        "second clear_to_mark must invalidate second-generation post-mark slice"
    );
    assert!(
        must_ok(
            hunk.slice(pre_low),
            "read pre_low after second clear_to_mark"
        )
        .iter()
        .all(|&b| b == 0xAA),
        "pre_low must survive repeated clear_to_mark calls"
    );

    // Full clear invalidates everything and resets the mark.
    hunk.clear();
    assert!(!hunk.check_mark(), "clear must unset the mark");
    assert_eq!(
        hunk.slice(pre_low),
        Err(HunkError::StaleSlice),
        "pre_low must become StaleSlice after full clear"
    );
    assert_eq!(
        hunk.slice(pre_high),
        Err(HunkError::StaleSlice),
        "pre_high must become StaleSlice after full clear"
    );
    must_ok(hunk.set_mark(), "set_mark succeeds after full clear");
    assert!(
        hunk.check_mark(),
        "set_mark must succeed again after full clear"
    );
}

#[test]
fn hunk_temp_lifo_order_and_out_of_order_rejection() {
    let mut hunk = Hunk::new(1024);
    let perm = must_ok(hunk.alloc(64, HunkPref::Low), "alloc permanent block");
    must_ok(hunk.slice_mut(perm), "fill perm").fill(0x77);

    let t1 = must_ok(hunk.alloc_temp(64), "alloc temp t1");
    let t2 = must_ok(hunk.alloc_temp(128), "alloc temp t2");
    let t3 = must_ok(hunk.alloc_temp(32), "alloc temp t3");

    assert!(
        t1.is_temp() && t2.is_temp() && t3.is_temp(),
        "temp handles must report is_temp"
    );
    assert!(!perm.is_temp(), "permanent handle must not report is_temp");

    must_ok(hunk.slice_mut(t1), "fill t1").fill(0x01);
    must_ok(hunk.slice_mut(t2), "fill t2").fill(0x02);
    must_ok(hunk.slice_mut(t3), "fill t3").fill(0x03);

    // Out-of-order frees must fail with InvalidTempFreeOrder and leave stack intact.
    assert_eq!(
        hunk.free_temp(t1),
        Err(HunkError::InvalidTempFreeOrder),
        "freeing bottom temp block first must fail with InvalidTempFreeOrder"
    );
    assert_eq!(
        hunk.free_temp(t2),
        Err(HunkError::InvalidTempFreeOrder),
        "freeing middle temp block first must fail with InvalidTempFreeOrder"
    );
    assert_eq!(
        hunk.free_temp(perm),
        Err(HunkError::InvalidTempFreeOrder),
        "passing permanent slice to free_temp must fail with InvalidTempFreeOrder"
    );

    // All three temp blocks remain live and readable after rejected frees.
    assert_eq!(
        hunk.stats().active_temp_blocks,
        3,
        "stack depth must remain 3"
    );
    assert!(
        must_ok(hunk.slice(t1), "read t1")
            .iter()
            .all(|&b| b == 0x01),
        "t1 intact"
    );
    assert!(
        must_ok(hunk.slice(t2), "read t2")
            .iter()
            .all(|&b| b == 0x02),
        "t2 intact"
    );
    assert!(
        must_ok(hunk.slice(t3), "read t3")
            .iter()
            .all(|&b| b == 0x03),
        "t3 intact"
    );

    // LIFO frees succeed in reverse order: t3 -> t2 -> t1.
    must_ok(hunk.free_temp(t3), "free top temp t3");
    assert_eq!(
        hunk.slice(t3),
        Err(HunkError::StaleSlice),
        "freed t3 must return StaleSlice"
    );
    assert_eq!(
        hunk.free_temp(t3),
        Err(HunkError::StaleSlice),
        "double-freeing t3 must return StaleSlice"
    );

    // Still cannot skip t2 to free t1.
    assert_eq!(
        hunk.free_temp(t1),
        Err(HunkError::InvalidTempFreeOrder),
        "freeing t1 while t2 is on top must fail with InvalidTempFreeOrder"
    );

    must_ok(hunk.free_temp(t2), "free temp t2");
    must_ok(hunk.free_temp(t1), "free temp t1");
    assert_eq!(
        hunk.stats().active_temp_blocks,
        0,
        "all temp blocks must be freed"
    );
    assert_eq!(
        hunk.memory_remaining(),
        1024 - 64,
        "memory_remaining must recover after all temp blocks are freed"
    );
    assert!(
        hunk.stats().high_temp_highwater >= 224,
        "high_temp_highwater must retain peak temp usage after frees"
    );
}

#[test]
fn hunk_clear_temp_invalidates_temp_and_preserves_permanent() {
    let mut hunk = Hunk::new(1024);
    let perm = must_ok(hunk.alloc(64, HunkPref::Low), "alloc permanent block");
    must_ok(hunk.slice_mut(perm), "fill perm").fill(0x77);

    // clear_temp releases all active temp allocations at once while preserving highwater.
    let t4 = must_ok(hunk.alloc_temp(48), "alloc temp t4");
    let t5 = must_ok(hunk.alloc_temp(48), "alloc temp t5");
    hunk.clear_temp();
    assert_eq!(
        hunk.stats().active_temp_blocks,
        0,
        "clear_temp empties stack"
    );
    assert!(
        hunk.stats().high_temp_highwater >= 96,
        "clear_temp must retain peak temp highwater"
    );
    assert_eq!(
        hunk.slice(t4),
        Err(HunkError::StaleSlice),
        "t4 invalidated by clear_temp"
    );
    assert_eq!(
        hunk.free_temp(t5),
        Err(HunkError::StaleSlice),
        "t5 invalidated by clear_temp"
    );
    assert!(
        must_ok(hunk.slice(perm), "read perm after clear_temp")
            .iter()
            .all(|&b| b == 0x77),
        "permanent allocation must survive clear_temp"
    );
}

#[test]
fn hunk_bank_swap_and_active_temp_protection() {
    let mut hunk = Hunk::new(1024);

    // Initial layout: permanent_side = Low, temp_side = High.
    let _p1 = must_ok(hunk.alloc(64, HunkPref::Low), "alloc p1");
    let temp = must_ok(hunk.alloc_temp(256), "alloc temp on High");
    assert_eq!(
        temp.side(),
        HunkSide::High,
        "initial temp allocation must use High side"
    );

    // While temp is active on High, permanent allocations must stay on Low even if High is requested.
    let p2 = must_ok(hunk.alloc(64, HunkPref::High), "alloc p2 during temp");
    assert_eq!(
        p2.side(),
        HunkSide::Low,
        "permanent alloc while High holds active temp must remain on Low"
    );

    // After freeing temp, High has 256 bytes of unused highwater while Low has 0.
    // A DontCare permanent allocation triggers Q3A's Hunk_SwapBanks heuristic and moves to High.
    must_ok(hunk.free_temp(temp), "free temp block");
    let p3 = must_ok(hunk.alloc(64, HunkPref::DontCare), "alloc p3 DontCare");
    assert_eq!(
        p3.side(),
        HunkSide::High,
        "DontCare allocation must swap banks to reclaim High unused highwater"
    );
}

#[test]
fn hunk_validation_errors_and_display() {
    let mut hunk = Hunk::new(256);

    assert_eq!(
        hunk.alloc(0, HunkPref::Low),
        Err(HunkError::InvalidSize),
        "zero-size permanent alloc must fail with InvalidSize"
    );
    assert_eq!(
        hunk.alloc_temp(0),
        Err(HunkError::InvalidSize),
        "zero-size temp alloc must fail with InvalidSize"
    );

    for bad_align in [0_usize, 3, 6, 48, 100] {
        assert_eq!(
            hunk.alloc_align(16, bad_align, HunkPref::Low),
            Err(HunkError::InvalidAlign),
            "non-power-of-two alignment {bad_align} must fail with InvalidAlign"
        );
    }

    assert_eq!(
        hunk.alloc(usize::MAX, HunkPref::Low),
        Err(HunkError::OutOfMemory {
            requested: usize::MAX,
            remaining: 256,
        }),
        "overflowing allocation size must cleanly return OutOfMemory"
    );

    assert_eq!(HunkPref::High.as_i32(), 0, "h_high discriminant must be 0");
    assert_eq!(HunkPref::Low.as_i32(), 1, "h_low discriminant must be 1");
    assert_eq!(
        HunkPref::DontCare.as_i32(),
        2,
        "h_dontcare discriminant must be 2"
    );

    let oom_msg = HunkError::OutOfMemory {
        requested: 512,
        remaining: 256,
    }
    .to_string();
    assert!(
        oom_msg.contains("512") && oom_msg.contains("256"),
        "HunkError Display must include requested and remaining bytes: {oom_msg}"
    );
    assert!(
        HunkError::StaleSlice.source().is_none(),
        "HunkError implements std::error::Error with no lower source"
    );
}

// ============================================================================
// EngineMemory & Com_Meminfo_f formatting tests
// ============================================================================

#[test]
fn engine_memory_format_meminfo_matches_q3a_report() {
    let mut mem = EngineMemory::with_sizes(65_536, 32_768, 4_096);

    // Pre-mark low & high permanent allocations.
    let _low_pre = must_ok(mem.hunk.alloc(1024, HunkPref::Low), "alloc low_pre");
    let _high_pre = must_ok(mem.hunk.alloc(512, HunkPref::High), "alloc high_pre");
    must_ok(mem.hunk.set_mark(), "set mark");

    // Post-mark low permanent + active high temp allocation.
    let _low_post = must_ok(mem.hunk.alloc(2048, HunkPref::Low), "alloc low_post");
    let _high_temp = must_ok(mem.hunk.alloc_temp(4096), "alloc high_temp");

    // Tagged zone allocations across Botlib, Renderer, General, and Small.
    let _bot = must_ok(
        mem.main_zone.tag_malloc(1000, MemTag::Botlib),
        "alloc botlib zone block",
    );
    let _ren = must_ok(
        mem.main_zone.tag_malloc(2500, MemTag::Renderer),
        "alloc renderer zone block",
    );
    let _gen = must_ok(
        mem.main_zone.tag_malloc(750, MemTag::General),
        "alloc general zone block",
    );
    let _small = must_ok(
        mem.small_zone.tag_malloc(320, MemTag::Small),
        "alloc small zone block",
    );

    let report = mem.format_meminfo();

    let expected_fragments = [
        "   65536 bytes total hunk\n",
        "   32768 bytes total zone\n",
        "    1024 low mark\n",
        "    3072 low permanent\n",
        "       0 low tempHighwater\n",
        "     512 high mark\n",
        "     512 high permanent\n",
        "    4608 high temp\n",
        "    4608 high tempHighwater\n",
        "    3584 total hunk in use\n",
        "    4096 unused highwater\n",
        "    4250 bytes in 3 zone blocks\n",
        "            1000 bytes in dynamic botlib\n",
        "            2500 bytes in dynamic renderer\n",
        "             750 bytes in dynamic other\n",
        "             320 bytes in small Zone memory\n",
    ];

    for expected in expected_fragments {
        assert!(
            report.contains(expected),
            "meminfo report missing expected line {expected:?}\nfull report:\n{report}"
        );
    }

    // `low temp` must be omitted when `low_temp == low_permanent` (matching `Com_Meminfo_f`).
    assert!(
        !report.contains("low temp\n"),
        "meminfo must omit `low temp` when low_temp == low_permanent:\n{report}"
    );
}

#[test]
fn engine_memory_configs_and_zone_routing() {
    let q3a = EngineMemoryConfig::default();
    assert_eq!(
        q3a.hunk_bytes,
        DEFAULT_HUNK_MEGS * BYTES_PER_MIB,
        "default config hunk must be 56 MiB"
    );
    assert_eq!(
        q3a.main_zone_bytes,
        DEFAULT_ZONE_MEGS * BYTES_PER_MIB,
        "default config main zone must be 24 MiB"
    );
    assert_eq!(
        q3a.small_zone_bytes, DEFAULT_SMALL_ZONE_BYTES,
        "default config small zone must be 512 KiB"
    );

    let ioq3 = EngineMemoryConfig::ioq3_defaults();
    assert_eq!(
        ioq3.hunk_bytes,
        IOQ3_DEFAULT_HUNK_MEGS * BYTES_PER_MIB,
        "ioq3 config hunk must be 128 MiB"
    );
    assert_eq!(
        ioq3.main_zone_bytes,
        IOQ3_DEFAULT_ZONE_MEGS * BYTES_PER_MIB,
        "ioq3 config main zone must be 48 MiB"
    );

    let mut mem = EngineMemory::with_sizes(4096, 2048, 512);
    let _bot = must_ok(
        mem.zone_for_tag_mut(MemTag::Botlib)
            .tag_malloc(256, MemTag::Botlib),
        "alloc routed botlib block",
    );
    let _small = must_ok(
        mem.zone_for_tag_mut(MemTag::Small)
            .tag_malloc(128, MemTag::Small),
        "alloc routed small block",
    );

    assert_eq!(
        mem.z_available_memory(),
        2048 - 256,
        "z_available_memory must track main_zone"
    );
    assert_eq!(
        mem.small_zone.available_memory(),
        512 - 128,
        "MemTag::Small must route to small_zone"
    );

    assert_eq!(
        mem.z_free_tags(MemTag::Small),
        128,
        "z_free_tags(Small) must free from small_zone"
    );
    assert_eq!(
        mem.main_zone.allocated_bytes(),
        256,
        "z_free_tags(Small) must not touch main_zone"
    );
    assert_eq!(
        mem.z_free_tags(MemTag::Botlib),
        256,
        "z_free_tags(Botlib) must free from main_zone"
    );
    assert_eq!(
        mem.z_available_memory(),
        2048,
        "main_zone must be completely free after z_free_tags(Botlib)"
    );
}

#[test]
fn hunk_temp_lifo_on_low_side_and_temp_aba_protection() {
    let mut mem = EngineMemory::with_sizes(2048, 1024, 256);

    // Permanent allocation on High makes Low the temp side.
    let _high_perm = must_ok(mem.hunk.alloc(128, HunkPref::High), "alloc high_perm");
    let t1 = must_ok(mem.hunk.alloc_temp(64), "alloc low temp t1");
    let t2 = must_ok(mem.hunk.alloc_temp(96), "alloc low temp t2");

    assert_eq!(
        t1.side(),
        HunkSide::Low,
        "t1 must allocate on Low temp side"
    );
    assert_eq!(
        t2.side(),
        HunkSide::Low,
        "t2 must allocate on Low temp side"
    );

    let report = mem.format_meminfo();
    assert!(
        report.contains("     160 low temp\n"),
        "meminfo must report `low temp` when low temp allocations are active:\n{report}"
    );
    assert!(
        !report.contains("high temp\n"),
        "meminfo must omit `high temp` when high_temp == high_permanent:\n{report}"
    );

    assert_eq!(
        mem.hunk.free_temp(t1),
        Err(HunkError::InvalidTempFreeOrder),
        "out-of-order free on Low temp side must fail"
    );

    must_ok(mem.hunk.free_temp(t2), "free t2 on Low temp side");
    let t2_reused = must_ok(mem.hunk.alloc_temp(96), "realloc temp at same offset");
    assert_eq!(
        t2_reused.offset(),
        t2.offset(),
        "reallocated temp block reuses the same offset"
    );
    assert_eq!(
        mem.hunk.slice(t2),
        Err(HunkError::StaleSlice),
        "old temp handle at same offset must remain stale (no ABA aliasing)"
    );
    assert_eq!(
        mem.hunk.free_temp(t2),
        Err(HunkError::StaleSlice),
        "freeing old temp handle at same offset must fail with StaleSlice"
    );

    must_ok(mem.hunk.free_temp(t2_reused), "free t2_reused");
    must_ok(mem.hunk.free_temp(t1), "free t1");
    assert_eq!(
        mem.hunk.stats().low_temp,
        0,
        "low_temp must return to low_permanent after freeing all Low temp blocks"
    );
    assert_eq!(
        mem.hunk.stats().low_temp_highwater,
        160,
        "low_temp_highwater must retain peak Low temp usage"
    );
}

#[test]
fn hunk_clear_to_mark_without_mark_and_zero_capacity_edge_cases() {
    // clear_to_mark when no mark was set resets permanent allocations and invalidates handles.
    let mut hunk = Hunk::new(512);
    let a = must_ok(hunk.alloc(64, HunkPref::Low), "alloc a");
    assert!(!a.is_empty(), "non-zero slice must not be empty");
    assert_eq!(a.generation(), 1, "initial clear generation must be 1");
    hunk.clear_to_mark();
    assert_eq!(
        hunk.slice(a),
        Err(HunkError::StaleSlice),
        "clear_to_mark without mark must invalidate prior handles"
    );
    assert_eq!(
        hunk.memory_remaining(),
        512,
        "clear_to_mark without mark must restore full capacity"
    );

    // Zero-capacity hunk and zone must fail cleanly with OutOfMemory.
    let mut empty_hunk = Hunk::new(0);
    assert_eq!(empty_hunk.total_size(), 0, "empty hunk total_size is 0");
    assert_eq!(
        empty_hunk.alloc(1, HunkPref::Low),
        Err(HunkError::OutOfMemory {
            requested: 1,
            remaining: 0,
        }),
        "empty hunk alloc must return OutOfMemory"
    );

    let mut empty_zone = MemZone::new(0);
    assert_eq!(
        empty_zone.free_tags(MemTag::Free),
        0,
        "free_tags(Free) must return 0"
    );
    assert_eq!(
        empty_zone.malloc(1),
        Err(ZoneError::OutOfMemory {
            requested: 1,
            available: 0,
        }),
        "empty zone malloc must return OutOfMemory"
    );

    // Verify HunkAlign, HunkSide, and EngineMemory::default helpers.
    assert_eq!(
        usize::from(HunkAlign::default()),
        DEFAULT_HUNK_ALIGN,
        "default HunkAlign must be 32 bytes"
    );
    assert_eq!(
        HunkAlign::Custom(128).validate(),
        Ok(128),
        "power-of-two custom alignment must validate"
    );
    assert_eq!(
        HunkSide::Low.opposite(),
        HunkSide::High,
        "Low opposite must be High"
    );
    assert_eq!(
        HunkSide::High.opposite(),
        HunkSide::Low,
        "High opposite must be Low"
    );

    let from_megs = EngineMemoryConfig::from_megs(2, 1);
    let mem_cfg = EngineMemory::from_config(from_megs);
    assert_eq!(
        mem_cfg.hunk.total_size(),
        2 * BYTES_PER_MIB,
        "from_megs hunk size must be 2 MiB"
    );
    assert_eq!(
        mem_cfg.zone_for_tag(MemTag::General).capacity_bytes(),
        BYTES_PER_MIB,
        "from_megs main zone size must be 1 MiB"
    );
    assert_eq!(
        mem_cfg.zone_for_tag(MemTag::Small).capacity_bytes(),
        DEFAULT_SMALL_ZONE_BYTES,
        "from_megs small zone size must be 512 KiB"
    );

    let default_mem = EngineMemory::default();
    assert_eq!(
        default_mem.hunk.total_size(),
        DEFAULT_HUNK_MEGS * BYTES_PER_MIB,
        "EngineMemory::default hunk size must match Q3A 56 MiB default"
    );
    assert_eq!(
        default_mem.main_zone.capacity_bytes(),
        DEFAULT_ZONE_MEGS * BYTES_PER_MIB,
        "EngineMemory::default main zone must match Q3A 24 MiB default"
    );
}
