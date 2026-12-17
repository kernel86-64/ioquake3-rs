use ioq3_q3ui::gameinfo::{MAX_ARENAS, POOL_SIZE, UiMemoryPool};

fn align32(size: usize) -> usize {
    (size + 31) & !31
}

#[test]
fn new_pool_is_zeroed() {
    let pool = UiMemoryPool::new();
    assert_eq!(pool.memory.len(), POOL_SIZE, "pool memory size");
    assert!(
        pool.memory.iter().all(|&byte| byte == 0),
        "new pool must be zeroed"
    );
    assert_eq!(pool.alloc_point, 0);
    assert!(!pool.out_of_memory);
    assert_eq!(pool.messages, Vec::<String>::new());
    assert_eq!(pool.infos, Vec::<Vec<u8>>::new());
}

#[test]
fn alloc_alignment_and_overflow() {
    let mut pool = UiMemoryPool::new();

    assert_eq!(pool.ui_alloc(1), Some(0));
    assert_eq!(pool.alloc_point, 32);
    assert_eq!(pool.ui_alloc(32), Some(32));
    assert_eq!(pool.alloc_point, 64);
    assert_eq!(pool.ui_alloc(0), Some(64));
    assert_eq!(pool.alloc_point, 64);
    assert!(!pool.out_of_memory);

    // Size that fits exactly in the remaining pool space succeeds.
    assert_eq!(pool.ui_alloc(POOL_SIZE - 64), Some(64));
    assert_eq!(pool.alloc_point, POOL_SIZE);
    assert!(!pool.out_of_memory);
    assert_eq!(pool.ui_alloc(1), None);
    assert!(pool.out_of_memory);
}

#[test]
fn alloc_overflow_is_safe() {
    let mut pool = UiMemoryPool::new();
    assert_eq!(pool.ui_alloc(usize::MAX), None);
    assert!(pool.out_of_memory);
    assert_eq!(pool.alloc_point, 0);
    assert_eq!(pool.ui_alloc(POOL_SIZE + 1), None);
    assert_eq!(pool.alloc_point, 0);
}

#[test]
fn init_memory_resets_alloc_point_and_flag() {
    let mut pool = UiMemoryPool::new();
    assert_eq!(pool.ui_alloc(POOL_SIZE), Some(0));
    assert_eq!(pool.ui_alloc(1), None);
    assert!(pool.out_of_memory);
    pool.messages.push("kept".to_string());
    pool.infos.push(b"info".to_vec());

    pool.ui_init_memory();
    assert_eq!(pool.alloc_point, 0);
    assert!(!pool.out_of_memory);
    // C's UI_InitMemory only resets these two fields.
    assert_eq!(pool.messages, vec!["kept".to_string()]);
    assert_eq!(pool.infos, vec![b"info".to_vec()]);
    assert_eq!(pool.ui_alloc(1), Some(0));
}

#[test]
fn parse_two_infos_with_duplicates_and_empty_value() {
    let mut pool = UiMemoryPool::new();
    let buf = br#"
        {
            name "Arena One"
            longname "Arena One"
            name "Arena Two"
            empty ""
        }
        {
            name "Arena Three"
            key "value"
        }
    "#;

    let count = pool.ui_parse_infos(buf, MAX_ARENAS);
    assert_eq!(count, 2);
    assert_eq!(pool.messages, Vec::<String>::new());
    assert_eq!(pool.infos.len(), 2);

    // An empty token (including "") falls back to "<NULL>" like C.
    let first = b"\\empty\\<NULL>\\name\\Arena Two\\longname\\Arena One";
    let second = b"\\key\\value\\name\\Arena Three";
    assert_eq!(pool.infos[0], first);
    assert_eq!(pool.infos[1], second);

    let first_size = first.len() + 10;
    let second_offset = align32(first_size);
    assert_eq!(pool.memory[..first.len()], first[..]);
    assert_eq!(
        pool.memory[second_offset..second_offset + second.len()],
        second[..]
    );
    assert_eq!(pool.alloc_point, second_offset + align32(second.len() + 10));
}

#[test]
fn parse_handles_comments_and_braces_in_values() {
    let mut pool = UiMemoryPool::new();
    let buf = br#"
        // line comment before block
        {
            /* block comment with { and } */
            name "Arena" // trailing comment
            brace "}"
        }
        /* trailing */
    "#;

    let count = pool.ui_parse_infos(buf, MAX_ARENAS);
    assert_eq!(count, 1);
    assert_eq!(pool.messages, Vec::<String>::new());
    assert_eq!(pool.infos[0], b"\\brace\\}\\name\\Arena");
}

#[test]
fn parse_max_infos_exceeded() {
    let mut pool = UiMemoryPool::new();
    let buf = b"{ name \"One\" } { name \"Two\" }";

    let count = pool.ui_parse_infos(buf, 1);
    assert_eq!(count, 1);
    assert_eq!(pool.infos.len(), 1);
    assert_eq!(pool.infos[0], b"\\name\\One");
    assert_eq!(pool.messages, vec!["Max infos exceeded".to_string()]);

    let mut zero = UiMemoryPool::new();
    let count = zero.ui_parse_infos(buf, 0);
    assert_eq!(count, 0);
    assert_eq!(zero.infos, Vec::<Vec<u8>>::new());
    assert_eq!(zero.messages, vec!["Max infos exceeded".to_string()]);
}

#[test]
fn parse_missing_open_brace() {
    let mut pool = UiMemoryPool::new();
    let count = pool.ui_parse_infos(b"name \"Arena\"", MAX_ARENAS);
    assert_eq!(count, 0);
    assert_eq!(pool.infos, Vec::<Vec<u8>>::new());
    assert_eq!(pool.messages, vec!["Missing { in info file".to_string()]);
}

#[test]
fn parse_unexpected_end_of_info_file() {
    let mut pool = UiMemoryPool::new();
    let count = pool.ui_parse_infos(b"{ name \"Arena\"", MAX_ARENAS);
    assert_eq!(count, 1);
    assert_eq!(pool.infos[0], b"\\name\\Arena");
    assert_eq!(
        pool.messages,
        vec!["Unexpected end of info file".to_string()]
    );

    // Missing value falls back to <NULL>, then hits EOF.
    let mut pool = UiMemoryPool::new();
    let count = pool.ui_parse_infos(b"{ key", MAX_ARENAS);
    assert_eq!(count, 1);
    assert_eq!(pool.infos[0], b"\\key\\<NULL>");
    assert_eq!(
        pool.messages,
        vec!["Unexpected end of info file".to_string()]
    );
}

#[test]
fn parse_allocates_align32_of_info_len_plus_10() {
    let mut pool = UiMemoryPool::new();
    // "\k\<22 bytes>" has length 3 + 22 = 25; allocation size is 35 -> 64.
    let value = "v".repeat(22);
    let buf = format!("{{ k {value} }}");
    let count = pool.ui_parse_infos(buf.as_bytes(), MAX_ARENAS);
    assert_eq!(count, 1);
    let info = &pool.infos[0];
    assert_eq!(info.len(), 25);
    assert_eq!(pool.alloc_point, align32(info.len() + 10));
    assert_eq!(pool.alloc_point, 64);
    assert_eq!(pool.memory[..info.len()], info[..]);
    assert!(
        pool.memory[info.len()..64].iter().all(|&byte| byte == 0),
        "allocation only copies the info string"
    );
}

#[test]
fn parse_long_tokens_and_overflow_leave_info_unchanged() {
    let mut pool = UiMemoryPool::new();
    let long_value = "v".repeat(2000);
    let buf = format!("{{ k {long_value} }}");
    let count = pool.ui_parse_infos(buf.as_bytes(), MAX_ARENAS);
    assert_eq!(count, 1);
    assert_eq!(pool.messages, Vec::<String>::new());
    // Parser truncates the token to 1023 bytes; the info string then exceeds
    // MAX_INFO_STRING, so Info_SetValueForKey fails and leaves it empty.
    assert_eq!(pool.infos[0], Vec::<u8>::new());
    assert_eq!(pool.alloc_point, 32);
}

#[test]
fn parse_long_key_is_truncated_like_q_strncpyz() {
    let mut pool = UiMemoryPool::new();
    let long_key = "k".repeat(2000);
    let buf = format!("{{ {long_key} value }}");
    let count = pool.ui_parse_infos(buf.as_bytes(), MAX_ARENAS);
    assert_eq!(count, 1);
    // Truncated key (1023 bytes) still cannot fit with a value, so info stays empty.
    assert_eq!(pool.infos[0], Vec::<u8>::new());
    assert_eq!(pool.alloc_point, 32);
}

#[test]
fn parse_max_value_that_fits() {
    let mut pool = UiMemoryPool::new();
    let value = "v".repeat(1020);
    let buf = format!("{{ k {value} }}");
    let count = pool.ui_parse_infos(buf.as_bytes(), MAX_ARENAS);
    assert_eq!(count, 1);
    let mut expected = b"\\k\\".to_vec();
    expected.extend_from_slice(value.as_bytes());
    assert_eq!(expected.len(), 1023);
    assert_eq!(pool.infos[0], expected);
    assert_eq!(pool.alloc_point, align32(expected.len() + 10));
}

#[test]
fn parse_pool_exhaustion_skips_storing() {
    let mut pool = UiMemoryPool::new();
    pool.alloc_point = POOL_SIZE;
    let count = pool.ui_parse_infos(b"{ name \"Arena\" }", MAX_ARENAS);
    assert_eq!(count, 0);
    assert_eq!(pool.infos, Vec::<Vec<u8>>::new());
    assert!(pool.out_of_memory);
    assert_eq!(pool.messages, Vec::<String>::new());
}
