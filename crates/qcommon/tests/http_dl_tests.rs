use std::error::Error;
use std::fmt;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};

use ioq3_qcommon::http_dl::{
    DLF_ENABLE, DLF_NO_DISCONNECT, DLF_NO_REDIRECT, DLF_NO_UDP, DownloadPolicy, HttpDlError,
    HttpDownloadSession, HttpDownloadState, LanBroadcastQuery, MAX_OOB_CHALLENGE_LEN,
    MAX_REDIRECTS, OOB_HEADER, OobQueryHeader, PORT_SERVER, PakDownloadQueue, PakDownloadRequest,
    ResponseAction, build_pak_download_url, default_lan_scan_ports, encode_getinfo_query,
    encode_getstatus_query, is_local_ipv6, is_rfc1918_or_local_ipv4, pak_md4_checksum,
    parse_oob_query_header, validate_redirect_base_url,
};

fn must_ok<T, E: fmt::Debug>(result: Result<T, E>, context: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{context}: unexpected error {err:?}"),
    }
}

fn must_err<T: fmt::Debug, E>(result: Result<T, E>, context: &str) -> E {
    match result {
        Ok(value) => panic!("{context}: expected error, got Ok({value:?})"),
        Err(err) => err,
    }
}

#[test]
fn download_policy_cvar_bitmask_round_trips() {
    assert_eq!(DLF_ENABLE, 1, "DLF_ENABLE must be 1");
    assert_eq!(DLF_NO_REDIRECT, 2, "DLF_NO_REDIRECT must be 2");
    assert_eq!(DLF_NO_UDP, 4, "DLF_NO_UDP must be 4");
    assert_eq!(DLF_NO_DISCONNECT, 8, "DLF_NO_DISCONNECT must be 8");

    let policies = [
        (DownloadPolicy::Disabled, 0),
        (DownloadPolicy::UdpOnly, DLF_ENABLE | DLF_NO_REDIRECT),
        (DownloadPolicy::HttpPreferred, DLF_ENABLE),
        (DownloadPolicy::HttpOnly, DLF_ENABLE | DLF_NO_UDP),
    ];

    for (policy, expected_flags) in policies {
        assert_eq!(
            policy.to_cvar_flags(),
            expected_flags,
            "canonical flags for {policy:?}"
        );
        assert_eq!(
            DownloadPolicy::from_cvar_flags(expected_flags),
            policy,
            "round-trip from canonical flags for {policy:?}"
        );
    }

    assert_eq!(
        DownloadPolicy::from_cvar_flags(DLF_ENABLE | DLF_NO_REDIRECT | DLF_NO_UDP),
        DownloadPolicy::Disabled,
        "disabling both redirect and UDP leaves no transport"
    );
    assert_eq!(
        DownloadPolicy::from_cvar_flags(DLF_NO_REDIRECT | DLF_NO_DISCONNECT),
        DownloadPolicy::Disabled,
        "clearing DLF_ENABLE disables downloads regardless of other bits"
    );
    assert_eq!(
        DownloadPolicy::from_cvar_flags(DLF_ENABLE | DLF_NO_DISCONNECT),
        DownloadPolicy::HttpPreferred,
        "DLF_NO_DISCONNECT preserves HttpPreferred policy"
    );
    assert!(
        DownloadPolicy::HttpPreferred.allows_http() && DownloadPolicy::HttpPreferred.allows_udp(),
        "HttpPreferred allows both HTTP and UDP"
    );
    assert!(
        DownloadPolicy::HttpOnly.allows_http() && !DownloadPolicy::HttpOnly.allows_udp(),
        "HttpOnly allows only HTTP"
    );
    assert!(
        !DownloadPolicy::UdpOnly.allows_http() && DownloadPolicy::UdpOnly.allows_udp(),
        "UdpOnly allows only UDP"
    );
    assert!(
        DownloadPolicy::disconnects_for_http(DLF_ENABLE),
        "default flags disconnect before HTTP download"
    );
    assert!(
        !DownloadPolicy::disconnects_for_http(DLF_ENABLE | DLF_NO_DISCONNECT),
        "DLF_NO_DISCONNECT keeps connection alive during HTTP download"
    );
}

#[test]
fn validate_redirect_base_url_accepts_valid_http_https_and_normalizes() {
    assert_eq!(
        must_ok(
            validate_redirect_base_url("https://dl.example.com/quake3/"),
            "valid https with trailing slash"
        ),
        "https://dl.example.com/quake3",
        "trailing slash should be stripped"
    );
    assert_eq!(
        must_ok(
            validate_redirect_base_url("HTTP://192.168.1.50:8080/paks///"),
            "uppercase scheme and port"
        ),
        "http://192.168.1.50:8080/paks",
        "scheme should normalize to lowercase and strip trailing slashes"
    );
    assert_eq!(
        must_ok(
            validate_redirect_base_url("https://[::1]:8443/mirror"),
            "bracketed IPv6 literal with port"
        ),
        "https://[::1]:8443/mirror",
        "IPv6 authority should be accepted"
    );
    assert_eq!(
        must_ok(
            validate_redirect_base_url("http://files.lan"),
            "bare host without trailing slash"
        ),
        "http://files.lan",
        "bare host without path should be accepted"
    );
}

#[test]
fn validate_redirect_base_url_rejects_invalid_and_dangerous_urls() {
    let invalid_urls = [
        "",
        "file:///etc/passwd",
        "ftp://mirror.example.com/q3",
        "javascript:alert(1)",
        "http://",
        "https:///baseq3",
        "http://user:pass@example.com/q3",
        "https://admin@example.com",
        "https://example.com/my paks",
        "https://example.com/q3\r\nX-Injected: yes",
        "https://example.com/q3\0evil",
        "https://example.com\\baseq3",
        "https://example.com:0/q3",
        "https://example.com:99999/q3",
        "https://example.com:/q3",
        "https://example.com/q3?foo=bar",
        "https://example.com/q3#frag",
        "https://example.com/q3/../secret",
        "https://[::1/q3",
        "https://..example.com/q3",
    ];

    for url in invalid_urls {
        let err = must_err(
            validate_redirect_base_url(url),
            &format!("expected rejection for {url:?}"),
        );
        assert!(
            matches!(err, HttpDlError::InvalidBaseUrl(_)),
            "expected InvalidBaseUrl for {url:?}, got {err:?}"
        );
    }
}

#[test]
fn build_pak_download_url_builds_and_percent_encodes_safely() {
    assert_eq!(
        must_ok(
            build_pak_download_url("https://cdn.example.com/q3/", "baseq3", "q3dm17.pk3"),
            "standard pk3 url"
        ),
        "https://cdn.example.com/q3/baseq3/q3dm17.pk3",
        "standard pk3 URL should match expected layout"
    );
    assert_eq!(
        must_ok(
            build_pak_download_url("https://cdn.example.com/q3", "cpma", "z-cpma-pak152"),
            "bare stem appends .pk3"
        ),
        "https://cdn.example.com/q3/cpma/z-cpma-pak152.pk3",
        "bare pak stem should receive .pk3 suffix"
    );
    assert_eq!(
        must_ok(
            build_pak_download_url("http://dl.example.com", "osp", "map.v2.PK3"),
            "multi-dot uppercase PK3"
        ),
        "http://dl.example.com/osp/map.v2.pk3",
        "case-insensitive .PK3 extension should normalize to .pk3"
    );
    assert_eq!(
        must_ok(
            build_pak_download_url("https://dl.example.com", "my mod", "arena +1%.pk3"),
            "percent encoding spaces and reserved bytes"
        ),
        "https://dl.example.com/my%20mod/arena%20%2B1%25.pk3",
        "non-unreserved bytes should be percent-encoded"
    );
}

#[test]
fn build_pak_download_url_rejects_traversal_and_bad_extensions() {
    let unsafe_cases = [
        ("baseq3", "../secret.pk3"),
        ("baseq3", "..\\secret.pk3"),
        ("baseq3", "/etc/passwd.pk3"),
        ("baseq3", "sub/map.pk3"),
        ("baseq3", "sub\\map.pk3"),
        ("baseq3", "q3config.cfg"),
        ("baseq3", "payload.exe"),
        ("baseq3", ".pk3"),
        ("baseq3", ""),
        ("baseq3", "map\0.pk3"),
        ("../evil", "map.pk3"),
        ("baseq3/sub", "map.pk3"),
        (".", "map.pk3"),
        ("", "map.pk3"),
        ("c:baseq3", "map.pk3"),
    ];

    for (game_dir, pak_name) in unsafe_cases {
        let err = must_err(
            build_pak_download_url("https://dl.example.com/q3", game_dir, pak_name),
            &format!("expected UnsafePakPath for ({game_dir:?}, {pak_name:?})"),
        );
        assert!(
            matches!(err, HttpDlError::UnsafePakPath(_)),
            "expected UnsafePakPath for ({game_dir:?}, {pak_name:?}), got {err:?}"
        );
    }
}

#[test]
fn build_pak_download_url_blocks_official_id_paks() {
    for idx in 0..=8 {
        let pak = format!("pak{idx}.pk3");
        let err = must_err(
            build_pak_download_url("https://dl.example.com/q3", "baseq3", &pak),
            &format!("baseq3/{pak} must be blocked"),
        );
        assert!(
            matches!(err, HttpDlError::ForbiddenIdPak(_)),
            "expected ForbiddenIdPak for baseq3/{pak}, got {err:?}"
        );
    }

    let upper_err = must_err(
        build_pak_download_url("https://dl.example.com/q3", "BASEQ3", "PAK0.PK3"),
        "uppercase BASEQ3/PAK0.PK3 must be blocked",
    );
    assert!(
        matches!(upper_err, HttpDlError::ForbiddenIdPak(_)),
        "id pak check must be case-insensitive"
    );

    let ta_err = must_err(
        build_pak_download_url("https://dl.example.com/q3", "missionpack", "pak3"),
        "missionpack/pak3 must be blocked",
    );
    assert!(
        matches!(ta_err, HttpDlError::ForbiddenIdPak(_)),
        "Team Arena official pak0..pak3 must be blocked"
    );

    // pak9 in baseq3, pak4 in missionpack, and pak0 in a third-party mod are permitted.
    assert!(
        build_pak_download_url("https://dl.example.com/q3", "baseq3", "pak9.pk3").is_ok(),
        "baseq3/pak9.pk3 is not an official id pak"
    );
    assert!(
        build_pak_download_url("https://dl.example.com/q3", "missionpack", "pak4.pk3").is_ok(),
        "missionpack/pak4.pk3 is not an official TA pak"
    );
    assert!(
        build_pak_download_url("https://dl.example.com/q3", "cpma", "pak0.pk3").is_ok(),
        "cpma/pak0.pk3 is a mod pak and should be allowed"
    );
}

#[test]
fn session_200_ok_chunked_download_and_md4_verification_succeeds() {
    let payload: Vec<u8> = (0..4000_u32)
        .map(|i| u8::try_from((i.wrapping_mul(31) ^ (i >> 3)) & 0xff).unwrap_or(0))
        .collect();
    let expected_checksum = pak_md4_checksum(&payload);
    let total_len = u64::try_from(payload.len()).unwrap_or(0);

    let mut session = HttpDownloadSession::new();
    assert_eq!(
        *session.state(),
        HttpDownloadState::Idle,
        "new session starts Idle"
    );
    assert!(
        (session.progress_fraction() - 0.0).abs() < f32::EPSILON,
        "idle progress should be 0.0"
    );

    let url = must_ok(
        session.start(
            "https://dl.example.com/q3/",
            PakDownloadRequest::new("baseq3", "q3tourney7.pk3", expected_checksum, 65_536),
        ),
        "start session",
    );
    assert_eq!(
        url, "https://dl.example.com/q3/baseq3/q3tourney7.pk3",
        "built initial URL"
    );
    assert_eq!(
        session.current_url(),
        Some("https://dl.example.com/q3/baseq3/q3tourney7.pk3"),
        "current_url matches built URL"
    );

    let action = must_ok(
        session.begin_response(200, Some(total_len), None),
        "begin_response 200 OK",
    );
    assert_eq!(
        action,
        ResponseAction::ReceiveBody,
        "200 OK instructs caller to receive body"
    );

    must_ok(session.push_chunk(&payload[..1000]), "chunk 1");
    assert!(
        (session.progress_fraction() - 0.25).abs() < 1e-6,
        "progress after 1000/4000 bytes should be 0.25"
    );

    must_ok(session.push_chunk(&payload[1000..3000]), "chunk 2");
    assert!(
        (session.progress_fraction() - 0.75).abs() < 1e-6,
        "progress after 3000/4000 bytes should be 0.75"
    );

    must_ok(session.push_chunk(&payload[3000..]), "chunk 3");
    assert!(
        (session.progress_fraction() - 1.0).abs() < 1e-6,
        "progress after 4000/4000 bytes should be 1.0"
    );

    let downloaded = must_ok(session.finish(), "finish verified transfer");
    assert_eq!(downloaded, payload, "downloaded bytes must match payload");
    assert_eq!(
        *session.state(),
        HttpDownloadState::Completed {
            bytes_received: total_len,
            md4_checksum: expected_checksum,
        },
        "state must be Completed with verified checksum"
    );
    assert!(
        (session.progress_fraction() - 1.0).abs() < f32::EPSILON,
        "completed progress must be 1.0"
    );
}

#[test]
fn session_unknown_content_length_chunked_transfer_succeeds() {
    let payload = b"PK\x03\x04minimal-pk3-payload-streamed-without-content-length".to_vec();
    let checksum = pak_md4_checksum(&payload);

    let mut session = HttpDownloadSession::new();
    must_ok(
        session.start(
            "http://mirror.example.com",
            PakDownloadRequest::new("cpma", "z-map.pk3", checksum, 1024),
        ),
        "start",
    );
    assert_eq!(
        must_ok(session.begin_response(200, None, None), "200 without CL"),
        ResponseAction::ReceiveBody,
        "200 OK without Content-Length should be accepted"
    );
    must_ok(session.push_chunk(&payload[..16]), "first chunk");
    assert!(
        (session.progress_fraction() - 0.0).abs() < f32::EPSILON,
        "progress is 0.0 while total_bytes is unknown"
    );
    must_ok(session.push_chunk(&payload[16..]), "second chunk");

    let out = must_ok(session.finish(), "finish unknown CL transfer");
    assert_eq!(out, payload, "assembled bytes must match");
    assert!(
        (session.progress_fraction() - 1.0).abs() < f32::EPSILON,
        "progress becomes 1.0 on completion"
    );
}

#[test]
fn session_follows_redirect_chain_302_301_307_308_to_200() {
    let payload = b"PK\x03\x04redirected-custom-arena-archive".to_vec();
    let checksum = pak_md4_checksum(&payload);
    let len = u64::try_from(payload.len()).unwrap_or(0);

    let mut session = HttpDownloadSession::new();
    must_ok(
        session.start(
            "http://origin.example.com/q3",
            PakDownloadRequest::new("baseq3", "arena.pk3", checksum, 4096),
        ),
        "start redirect session",
    );

    let hop1 = must_ok(
        session.begin_response(
            302,
            None,
            Some("https://edge1.example.com/paks/baseq3/arena.pk3"),
        ),
        "302 redirect hop 1",
    );
    assert_eq!(
        hop1,
        ResponseAction::FollowRedirect {
            url: "https://edge1.example.com/paks/baseq3/arena.pk3".into(),
            redirect_count: 1,
        },
        "first redirect hop should update URL"
    );

    let hop2 = must_ok(
        session.begin_response(301, None, Some("/cdn/v2/arena.pk3?token=abc123")),
        "301 origin-relative redirect hop 2",
    );
    assert_eq!(
        hop2,
        ResponseAction::FollowRedirect {
            url: "https://edge1.example.com/cdn/v2/arena.pk3?token=abc123".into(),
            redirect_count: 2,
        },
        "origin-relative redirect should resolve against current origin"
    );

    let hop3 = must_ok(
        session.begin_response(
            307,
            None,
            Some("https://edge2.example.com/storage/arena.pk3"),
        ),
        "307 redirect hop 3",
    );
    assert_eq!(
        hop3,
        ResponseAction::FollowRedirect {
            url: "https://edge2.example.com/storage/arena.pk3".into(),
            redirect_count: 3,
        },
        "307 redirect hop"
    );

    let hop4 = must_ok(
        session.begin_response(308, None, Some("https://edge3.example.com/final/arena.pk3")),
        "308 redirect hop 4",
    );
    assert_eq!(
        hop4,
        ResponseAction::FollowRedirect {
            url: "https://edge3.example.com/final/arena.pk3".into(),
            redirect_count: 4,
        },
        "308 redirect hop"
    );
    assert_eq!(session.redirect_count(), 4, "4 redirects recorded");

    assert_eq!(
        must_ok(session.begin_response(200, Some(len), None), "final 200 OK"),
        ResponseAction::ReceiveBody,
        "200 OK after redirect chain"
    );
    must_ok(session.push_chunk(&payload), "push final payload");
    let finished = must_ok(session.finish(), "finish redirected download");
    assert_eq!(finished, payload, "redirected payload must match");
}

#[test]
fn session_rejects_redirect_loop_exceeding_max_redirects() {
    assert_eq!(
        MAX_REDIRECTS, 5,
        "MAX_REDIRECTS must match CURLOPT_MAXREDIRS (5)"
    );

    let mut session = HttpDownloadSession::new();
    must_ok(
        session.start(
            "https://loop.example.com",
            PakDownloadRequest::new("baseq3", "loop.pk3", 0, 1024),
        ),
        "start loop session",
    );

    for hop in 1..=MAX_REDIRECTS {
        let next = format!("https://loop.example.com/hop/{hop}/loop.pk3");
        let action = must_ok(
            session.begin_response(302, None, Some(&next)),
            &format!("redirect hop {hop}"),
        );
        assert_eq!(
            action,
            ResponseAction::FollowRedirect {
                url: next,
                redirect_count: hop,
            },
            "hop {hop} within limit should succeed"
        );
    }

    let err = must_err(
        session.begin_response(302, None, Some("https://loop.example.com/hop/6/loop.pk3")),
        "6th redirect must exceed MAX_REDIRECTS",
    );
    assert!(
        matches!(err, HttpDlError::TooManyRedirects { max: 5, .. }),
        "expected TooManyRedirects {{ max: 5 }}, got {err:?}"
    );
    assert!(
        matches!(session.state(), HttpDownloadState::Failed(_)),
        "session must enter Failed state on redirect loop"
    );
}

#[test]
fn session_rejects_unsafe_redirect_targets_and_missing_location() {
    let bad_locations: [Option<&str>; 5] = [
        None,
        Some(""),
        Some("file:///etc/passwd"),
        Some("ftp://mirror.example.com/map.pk3"),
        Some("//evil.example.com/map.pk3"),
    ];

    for loc in bad_locations {
        let mut session = HttpDownloadSession::new();
        must_ok(
            session.start(
                "https://dl.example.com",
                PakDownloadRequest::new("baseq3", "map.pk3", 0, 1024),
            ),
            "start",
        );
        let err = must_err(
            session.begin_response(302, None, loc),
            &format!("redirect to {loc:?} must fail"),
        );
        assert!(
            matches!(err, HttpDlError::InvalidBaseUrl(_)),
            "expected InvalidBaseUrl for redirect {loc:?}, got {err:?}"
        );
        assert!(
            matches!(session.state(), HttpDownloadState::Failed(_)),
            "session should transition to Failed on unsafe redirect"
        );
    }
}

#[test]
fn session_handles_http_error_status_codes() {
    for code in [403_u16, 404, 500, 503] {
        let mut session = HttpDownloadSession::new();
        must_ok(
            session.start(
                "https://dl.example.com/q3",
                PakDownloadRequest::new("baseq3", "missing.pk3", 0, 1024),
            ),
            "start",
        );
        let err = must_err(
            session.begin_response(code, None, None),
            &format!("HTTP {code} must fail"),
        );
        assert!(
            matches!(
                err,
                HttpDlError::HttpStatus {
                    status_code,
                    ..
                } if status_code == code
            ),
            "expected HttpStatus({code}), got {err:?}"
        );
        assert!(
            matches!(session.state(), HttpDownloadState::Failed(_)),
            "session must be Failed after HTTP {code}"
        );
    }
}

#[test]
fn session_rejects_md4_checksum_mismatch_and_discards_payload() {
    let genuine = b"PK\x03\x04genuine-server-pak-contents".to_vec();
    let expected_checksum = pak_md4_checksum(&genuine);

    let mut tampered = genuine;
    tampered[8] ^= 0x01;
    let actual_checksum = pak_md4_checksum(&tampered);
    assert_ne!(
        expected_checksum, actual_checksum,
        "flipped bit must change MD4 checksum"
    );

    let mut session = HttpDownloadSession::new();
    must_ok(
        session.start(
            "https://dl.example.com/q3",
            PakDownloadRequest::new("baseq3", "custom.pk3", expected_checksum, 4096),
        ),
        "start",
    );
    must_ok(
        session.begin_response(200, Some(u64::try_from(tampered.len()).unwrap_or(0)), None),
        "200 OK",
    );
    must_ok(session.push_chunk(&tampered), "push tampered payload");

    let err = must_err(session.finish(), "tampered payload must fail checksum");
    assert!(
        matches!(
            err,
            HttpDlError::ChecksumMismatch { expected, actual }
                if expected == expected_checksum && actual == actual_checksum
        ),
        "expected ChecksumMismatch({expected_checksum} vs {actual_checksum}), got {err:?}"
    );
    assert!(
        matches!(session.state(), HttpDownloadState::Failed(_)),
        "session must enter Failed state on checksum mismatch"
    );
}

#[test]
fn session_enforces_max_bytes_on_header_and_chunks() {
    // Case 1: Content-Length header exceeds max_bytes.
    let mut header_session = HttpDownloadSession::new();
    must_ok(
        header_session.start(
            "https://dl.example.com",
            PakDownloadRequest::new("baseq3", "huge.pk3", 0, 100),
        ),
        "start header limit session",
    );
    let header_err = must_err(
        header_session.begin_response(200, Some(101), None),
        "Content-Length > max_bytes must fail",
    );
    assert!(
        matches!(
            header_err,
            HttpDlError::SizeExceeded {
                limit: 100,
                actual: 101
            }
        ),
        "expected SizeExceeded(100, 101), got {header_err:?}"
    );

    // Case 2: Streamed chunks without Content-Length exceed max_bytes.
    let mut stream_session = HttpDownloadSession::new();
    must_ok(
        stream_session.start(
            "https://dl.example.com",
            PakDownloadRequest::new("baseq3", "stream.pk3", 0, 10),
        ),
        "start stream limit session",
    );
    must_ok(
        stream_session.begin_response(200, None, None),
        "200 OK without Content-Length",
    );
    must_ok(stream_session.push_chunk(&[0_u8; 6]), "first 6 bytes");
    let stream_err = must_err(
        stream_session.push_chunk(&[0_u8; 5]),
        "total 11 bytes > 10 must fail",
    );
    assert!(
        matches!(
            stream_err,
            HttpDlError::SizeExceeded {
                limit: 10,
                actual: 11
            }
        ),
        "expected SizeExceeded(10, 11), got {stream_err:?}"
    );

    // Case 3: Chunks exceed announced Content-Length even though under max_bytes.
    let mut announced_session = HttpDownloadSession::new();
    must_ok(
        announced_session.start(
            "https://dl.example.com",
            PakDownloadRequest::new("baseq3", "announced.pk3", 0, 100),
        ),
        "start announced limit session",
    );
    must_ok(
        announced_session.begin_response(200, Some(8), None),
        "200 OK with Content-Length 8",
    );
    let over_err = must_err(
        announced_session.push_chunk(&[1_u8; 9]),
        "9 bytes > Content-Length 8 must fail",
    );
    assert!(
        matches!(
            over_err,
            HttpDlError::SizeExceeded {
                limit: 8,
                actual: 9
            }
        ),
        "expected SizeExceeded(8, 9), got {over_err:?}"
    );
}

#[test]
fn session_rejects_invalid_state_transitions_and_truncated_body() {
    let mut session = HttpDownloadSession::new();
    assert!(
        matches!(
            must_err(session.push_chunk(b"abc"), "push_chunk while Idle"),
            HttpDlError::InvalidState(_)
        ),
        "push_chunk while Idle must return InvalidState"
    );
    assert!(
        matches!(
            must_err(session.finish(), "finish while Idle"),
            HttpDlError::InvalidState(_)
        ),
        "finish while Idle must return InvalidState"
    );

    let payload = b"abcdefgh".to_vec();
    let checksum = pak_md4_checksum(&payload);
    must_ok(
        session.start(
            "https://dl.example.com",
            PakDownloadRequest::new("baseq3", "trunc.pk3", checksum, 1024),
        ),
        "start",
    );
    assert!(
        matches!(
            must_err(session.push_chunk(b"abcd"), "push before begin_response"),
            HttpDlError::InvalidState(_)
        ),
        "push_chunk before begin_response(200) must fail"
    );
    assert!(
        matches!(
            must_err(
                session.start(
                    "https://dl.example.com",
                    PakDownloadRequest::new("baseq3", "other.pk3", 0, 1024),
                ),
                "start while already Downloading"
            ),
            HttpDlError::InvalidState(_)
        ),
        "start while Downloading must return InvalidState"
    );

    must_ok(session.begin_response(200, Some(8), None), "200 OK");
    must_ok(session.push_chunk(b"abcd"), "partial body");
    assert!(
        matches!(
            must_err(session.finish(), "truncated body must fail finish"),
            HttpDlError::InvalidState(_)
        ),
        "truncated body must return InvalidState"
    );

    session.reset();
    assert_eq!(
        *session.state(),
        HttpDownloadState::Idle,
        "reset must return session to Idle"
    );
}

#[test]
fn pak_download_queue_fifo_dedup_and_validation() {
    let mut queue = PakDownloadQueue::new();
    assert!(queue.is_empty(), "new queue must be empty");

    let req1 = PakDownloadRequest::new("baseq3", "map_a.pk3", 111, 2048);
    let req1_dup = PakDownloadRequest::new("BASEQ3", "MAP_A", 111, 2048);
    let req2 = PakDownloadRequest::new("cpma", "map_b.pk3", 222, 4096);

    assert!(
        must_ok(queue.enqueue(req1.clone()), "enqueue req1"),
        "first enqueue returns true"
    );
    assert!(
        !must_ok(queue.enqueue(req1_dup), "enqueue duplicate"),
        "case-insensitive duplicate returns false"
    );
    assert!(
        must_ok(queue.enqueue(req2.clone()), "enqueue req2"),
        "distinct pak returns true"
    );
    assert_eq!(queue.len(), 2, "queue should contain 2 unique entries");

    assert!(
        matches!(
            must_err(
                queue.enqueue(PakDownloadRequest::new("baseq3", "pak0.pk3", 0, 1024)),
                "id pak rejected on enqueue"
            ),
            HttpDlError::ForbiddenIdPak(_)
        ),
        "queue must reject official id paks"
    );
    assert!(
        matches!(
            must_err(
                queue.enqueue(PakDownloadRequest::new("baseq3", "../evil.pk3", 0, 1024)),
                "traversal rejected on enqueue"
            ),
            HttpDlError::UnsafePakPath(_)
        ),
        "queue must reject path traversal"
    );

    assert_eq!(queue.peek(), Some(&req1), "peek returns first item");
    assert_eq!(queue.pop_next(), Some(req1), "FIFO pop 1");
    assert_eq!(queue.pop_next(), Some(req2), "FIFO pop 2");
    assert_eq!(queue.pop_next(), None, "empty pop returns None");
}

#[test]
fn lan_oob_getinfo_and_getstatus_encode_decode_roundtrip() {
    let query = LanBroadcastQuery::new("xxx", 68);
    assert_eq!(query.protocol, 68, "protocol field preserved");

    let info_pkt = query.encode_getinfo_query();
    assert_eq!(
        info_pkt, b"\xff\xff\xff\xffgetinfo xxx",
        "getinfo packet must match CL_LocalServers_f wire format"
    );
    assert_eq!(
        encode_getinfo_query(&query),
        info_pkt,
        "free function and method must produce identical bytes"
    );
    let parsed_info = parse_oob_query_header(&info_pkt);
    assert_eq!(
        parsed_info,
        Some(OobQueryHeader {
            command: "getinfo",
            challenge: Some("xxx"),
        }),
        "parsed getinfo header"
    );
    assert!(
        parsed_info.is_some_and(|hdr| hdr.has_valid_challenge_len()),
        "short challenge is within 128-byte limit"
    );

    let status_pkt = encode_getstatus_query(&LanBroadcastQuery::new("chal99", 71));
    assert_eq!(
        status_pkt, b"\xff\xff\xff\xffgetstatus chal99",
        "getstatus packet wire format"
    );
    assert_eq!(
        LanBroadcastQuery::parse_oob_query_header(&status_pkt),
        Some(OobQueryHeader {
            command: "getstatus",
            challenge: Some("chal99"),
        }),
        "parsed getstatus header"
    );

    // Empty challenge omits trailing space.
    let no_chal = LanBroadcastQuery::new("", 68).encode_getstatus_query();
    assert_eq!(
        no_chal, b"\xff\xff\xff\xffgetstatus",
        "empty challenge emits bare getstatus"
    );
    assert_eq!(
        parse_oob_query_header(&no_chal),
        Some(OobQueryHeader {
            command: "getstatus",
            challenge: None,
        }),
        "bare getstatus parses with challenge = None"
    );

    // Multiline OOB response parses only the first header line.
    let response_pkt = b"\xff\xff\xff\xffinfoResponse\n\\hostname\\Q3 LAN\\mapname\\q3dm17";
    assert_eq!(
        parse_oob_query_header(response_pkt),
        Some(OobQueryHeader {
            command: "infoResponse",
            challenge: None,
        }),
        "multiline OOB response extracts command line"
    );

    // Oversized challenge (>128 bytes) flagged by has_valid_challenge_len.
    let mut long_pkt = OOB_HEADER.to_vec();
    long_pkt.extend_from_slice(b"getinfo ");
    long_pkt.extend_from_slice(&[b'a'; MAX_OOB_CHALLENGE_LEN + 1]);
    let parsed_long = parse_oob_query_header(&long_pkt);
    assert!(
        parsed_long.is_some_and(|hdr| !hdr.has_valid_challenge_len()),
        "challenge exceeding 128 bytes must fail length check"
    );

    // Invalid / non-OOB packets return None.
    assert_eq!(
        parse_oob_query_header(b"getinfo xxx"),
        None,
        "missing 0xffffffff header returns None"
    );
    assert_eq!(
        parse_oob_query_header(b"\xff\xff\xff"),
        None,
        "truncated header returns None"
    );
    assert_eq!(
        parse_oob_query_header(b"\xff\xff\xff\xff   \n"),
        None,
        "whitespace-only command returns None"
    );
}

#[test]
fn lan_ip_classification_and_default_scan_ports() {
    assert_eq!(
        default_lan_scan_ports(),
        [
            PORT_SERVER,
            PORT_SERVER + 1,
            PORT_SERVER + 2,
            PORT_SERVER + 3
        ],
        "default LAN scan ports must match PORT_SERVER..=PORT_SERVER+3"
    );
    assert_eq!(
        default_lan_scan_ports(),
        [27960, 27961, 27962, 27963],
        "default LAN scan ports must be 27960..=27963"
    );

    let local_v4 = [
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(10, 255, 255, 254),
        Ipv4Addr::new(172, 16, 0, 1),
        Ipv4Addr::new(172, 31, 255, 254),
        Ipv4Addr::new(192, 168, 0, 1),
        Ipv4Addr::new(192, 168, 255, 254),
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::new(127, 42, 0, 9),
        Ipv4Addr::new(169, 254, 10, 20),
    ];
    for ip in local_v4 {
        assert!(
            is_rfc1918_or_local_ipv4(ip),
            "{ip} should be classified as local/RFC1918 IPv4"
        );
    }

    let public_v4 = [
        Ipv4Addr::new(8, 8, 8, 8),
        Ipv4Addr::new(1, 1, 1, 1),
        Ipv4Addr::new(11, 0, 0, 1),
        Ipv4Addr::new(172, 15, 255, 255),
        Ipv4Addr::new(172, 32, 0, 0),
        Ipv4Addr::new(192, 169, 0, 1),
        Ipv4Addr::new(128, 0, 0, 1),
    ];
    for ip in public_v4 {
        assert!(
            !is_rfc1918_or_local_ipv4(ip),
            "{ip} should NOT be classified as local/RFC1918 IPv4"
        );
    }

    let local_v6 = [
        Ipv6Addr::LOCALHOST,
        Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1),
        Ipv6Addr::new(0xfebf, 0xffff, 0, 0, 0, 0, 0, 1),
        Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1),
        Ipv6Addr::new(0xfd12, 0x3456, 0x789a, 0, 0, 0, 0, 1),
        Ipv4Addr::new(192, 168, 1, 25).to_ipv6_mapped(),
        Ipv4Addr::LOCALHOST.to_ipv6_mapped(),
    ];
    for ip in local_v6 {
        assert!(is_local_ipv6(ip), "{ip} should be classified as local IPv6");
    }

    let public_v6 = [
        Ipv6Addr::UNSPECIFIED,
        Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1),
        Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111),
        Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 1),
        Ipv6Addr::new(0xfe00, 0, 0, 0, 0, 0, 0, 1),
        Ipv4Addr::new(8, 8, 8, 8).to_ipv6_mapped(),
    ];
    for ip in public_v6 {
        assert!(
            !is_local_ipv6(ip),
            "{ip} should NOT be classified as local IPv6"
        );
    }
}

#[test]
fn http_dl_error_display_and_io_source() {
    let io_err = HttpDlError::from(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
    assert!(
        io_err.source().is_some(),
        "HttpDlError::Io must expose source error"
    );
    assert!(
        io_err.to_string().contains("pipe closed"),
        "Io Display should include source message"
    );

    let checksum_err = HttpDlError::ChecksumMismatch {
        expected: -123,
        actual: 456,
    };
    assert!(
        checksum_err.source().is_none(),
        "ChecksumMismatch has no inner error source"
    );
    assert!(
        checksum_err.to_string().contains("-123") && checksum_err.to_string().contains("456"),
        "ChecksumMismatch Display should include expected and actual values"
    );
}
