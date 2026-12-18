//! Integration tests for `ioq3_game::bg_lib` (`bg_lib.c` utilities and
//! `g_public.h` native Rust server-game ABI).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ioq3_game::bg_lib::{
    AreaPortalState, FmtArg, GAME_API_VERSION, GameBotKind, GameConnectKind, GameExport,
    GameImport, GameRestartMode, GameSnapshotView, SVF_BOT, SVF_BROADCAST, SVF_CAPSULE,
    SVF_CLIENTMASK, SVF_NOCLIENT, SVF_NOSERVERINFO, SVF_NOTSINGLECLIENT, SVF_PORTAL,
    SVF_SINGLECLIENT, SVF_USE_CURRENT_ORIGIN, q_atof, q_atoi, q_sort, q_stricmp_cmp,
    q_strnicmp_cmp, q_vsnprintf,
};
use ioq3_qcommon::entity_state::EntityState;
use ioq3_qcommon::msg::UserCmd;
use ioq3_qcommon::player_state::PlayerState;

fn assert_approx(actual: f64, expected: f64, eps: f64, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= eps,
        "{label}: expected {expected} +/- {eps}, got {actual} (diff {diff})"
    );
}

// ============================================================================
// q_vsnprintf tests
// ============================================================================

#[test]
fn vsnprintf_signed_and_unsigned_integers() {
    assert_eq!(
        q_vsnprintf(
            "%d %i %+d % d",
            &[
                FmtArg::Int(-42),
                FmtArg::Int(7),
                FmtArg::Int(5),
                FmtArg::Int(5)
            ],
            128
        ),
        "-42 7 +5  5",
        "signed decimal and sign flags"
    );
    assert_eq!(
        q_vsnprintf(
            "%04d %04d %+05d %-5d",
            &[
                FmtArg::Int(7),
                FmtArg::Int(-7),
                FmtArg::Int(42),
                FmtArg::Int(42)
            ],
            128
        ),
        "0007 -007 +0042 42   ",
        "zero-padding and left-alignment for integers"
    );
    assert_eq!(
        q_vsnprintf(
            "%5.3d %05.3d %.0d",
            &[FmtArg::Int(7), FmtArg::Int(7), FmtArg::Int(0)],
            128
        ),
        "  007   007 ",
        "precision overrides zero-pad flag and hides zero digits when .0"
    );
    assert_eq!(
        q_vsnprintf(
            "%d %u",
            &[FmtArg::Int(i64::MIN), FmtArg::Uint(u64::MAX)],
            128
        ),
        "-9223372036854775808 18446744073709551615",
        "extreme i64::MIN and u64::MAX values"
    );
}

#[test]
fn vsnprintf_hex_and_octal_specifiers() {
    assert_eq!(
        q_vsnprintf(
            "%x %X %#x %#X",
            &[
                FmtArg::Uint(0xdead),
                FmtArg::Uint(0xbeef),
                FmtArg::Uint(255),
                FmtArg::Uint(255)
            ],
            128
        ),
        "dead BEEF 0xff 0XFF",
        "lowercase/uppercase hex with and without alternate prefix"
    );
    assert_eq!(
        q_vsnprintf(
            "%08x %o %#o %#.0o",
            &[
                FmtArg::Uint(0x2a),
                FmtArg::Uint(64),
                FmtArg::Uint(64),
                FmtArg::Uint(0)
            ],
            128
        ),
        "0000002a 100 0100 0",
        "zero-padded hex and octal with alternate form"
    );
    assert_eq!(
        q_vsnprintf("%#06x", &[FmtArg::Uint(0x1f)], 128),
        "0x001f",
        "zero-padding placed after 0x prefix"
    );
}

#[test]
fn vsnprintf_floats_fixed_scientific_and_shortest() {
    assert_eq!(
        q_vsnprintf(
            "%.2f %.0f %#.0f %+07.2f",
            &[
                FmtArg::Float(4.12345),
                FmtArg::Float(3.6),
                FmtArg::Float(3.0),
                FmtArg::Float(2.5)
            ],
            128
        ),
        "4.12 4 3. +002.50",
        "fixed-point %f with precision, alternate form, sign, and zero-pad"
    );
    assert_eq!(
        q_vsnprintf(
            "%.2e %.2E",
            &[FmtArg::Float(123.45), FmtArg::Float(0.0045)],
            128
        ),
        "1.23e+02 4.50E-03",
        "scientific %e and %E with C-style signed two-digit exponent"
    );
    assert_eq!(
        q_vsnprintf(
            "%g %g %g %g %.3G",
            &[
                FmtArg::Float(0.0),
                FmtArg::Float(4.25),
                FmtArg::Float(100.0),
                FmtArg::Float(0.000_01),
                FmtArg::Float(1234.0)
            ],
            128
        ),
        "0 4.25 100 1e-05 1.23E+03",
        "shortest %g and %G representations"
    );
    assert_eq!(
        q_vsnprintf(
            "%f %F %f %f",
            &[
                FmtArg::Float(f64::INFINITY),
                FmtArg::Float(f64::INFINITY),
                FmtArg::Float(f64::NEG_INFINITY),
                FmtArg::Float(f64::NAN)
            ],
            128
        ),
        "inf INF -inf nan",
        "non-finite floating-point labels"
    );
}

#[test]
fn vsnprintf_strings_chars_percent_and_dynamic_modifiers() {
    assert_eq!(
        q_vsnprintf(
            "|%-10s|%10s|%.4s|%-6.3s|",
            &[
                FmtArg::Str("quake"),
                FmtArg::Str("q3a"),
                FmtArg::Str("railgun"),
                FmtArg::Str("rocket")
            ],
            128
        ),
        "|quake     |       q3a|rail|roc   |",
        "string width, alignment, and precision"
    );
    assert_eq!(
        q_vsnprintf(
            "%c|%4c|%-4c|100%%",
            &[FmtArg::Char('Q'), FmtArg::Char('3'), FmtArg::Char('A')],
            128
        ),
        "Q|   3|A   |100%",
        "character formatting and literal percent escape"
    );
    assert_eq!(
        q_vsnprintf(
            "%*d|%.*f|%ld|%llu",
            &[
                FmtArg::Int(5),
                FmtArg::Int(9),
                FmtArg::Int(3),
                FmtArg::Float(1.5),
                FmtArg::Int(-8),
                FmtArg::Uint(99)
            ],
            128
        ),
        "    9|1.500|-8|99",
        "dynamic * width/precision and C length modifiers"
    );
}

#[test]
fn vsnprintf_utf8_safe_truncation() {
    assert_eq!(
        q_vsnprintf("hello world", &[], 0),
        "",
        "max_len 0 returns empty string"
    );
    assert_eq!(
        q_vsnprintf("hello world", &[], 5),
        "hello",
        "ASCII truncation stops at max_len"
    );
    // 'é' is 2 bytes, '€' is 3 bytes: "a" (1) + "é" (2) + "€" (3) + "z" (1) = 7 bytes.
    let s = q_vsnprintf("%s", &[FmtArg::Str("aé€z")], 4);
    assert_eq!(
        s, "aé",
        "truncation must not split 3-byte char or append trailing ASCII 'z'"
    );
    assert!(
        s.len() <= 4,
        "truncated UTF-8 byte length must not exceed max_len"
    );

    let full = q_vsnprintf("%s", &[FmtArg::Str("aé€z")], 7);
    assert_eq!(full, "aé€z", "exact byte-length fit preserves full string");
}

#[test]
fn vsnprintf_missing_args_and_unknown_specifiers() {
    assert_eq!(
        q_vsnprintf("%d %u %x %.1f '%s' '%c'", &[], 128),
        "0 0 0 0.0 '' ''",
        "missing arguments safely produce zero/empty fallbacks"
    );
    assert_eq!(
        q_vsnprintf("before %q after %d end%", &[FmtArg::Int(12)], 128),
        "before  after 12 end",
        "unknown specifier %q does not consume arg and trailing % terminates cleanly"
    );
    assert_eq!(
        q_vsnprintf("%d %s", &[FmtArg::Str("wrong"), FmtArg::Int(5)], 128),
        "0 ",
        "mismatched argument types fall back cleanly without panicking"
    );
}

// ============================================================================
// q_atoi & q_atof tests
// ============================================================================

#[test]
fn atoi_basic_whitespace_signs_hex_and_trailing_junk() {
    assert_eq!(q_atoi("42"), 42, "plain positive decimal");
    assert_eq!(
        q_atoi(" \t\r\n  -137"),
        -137,
        "leading whitespace and minus"
    );
    assert_eq!(q_atoi("  +99"), 99, "leading plus sign");
    assert_eq!(q_atoi("08"), 8, "leading zero stays decimal, not octal");
    assert_eq!(q_atoi("0x1F"), 31, "lowercase 0x hex");
    assert_eq!(q_atoi("-0X2a"), -42, "negative uppercase 0X hex");
    assert_eq!(q_atoi("0x"), 0, "bare 0x prefix yields 0");
    assert_eq!(q_atoi("123abc456"), 123, "stops at trailing non-digits");
    assert_eq!(q_atoi("-17.89"), -17, "stops at decimal point");
    assert_eq!(q_atoi("55\099"), 55, "stops at embedded NUL");
    assert_eq!(q_atoi(""), 0, "empty string yields 0");
    assert_eq!(q_atoi("   "), 0, "whitespace-only string yields 0");
    assert_eq!(q_atoi("abc"), 0, "non-numeric string yields 0");
    assert_eq!(q_atoi("+"), 0, "bare plus yields 0");
    assert_eq!(q_atoi("-"), 0, "bare minus yields 0");
}

#[test]
fn atoi_overflow_clamping() {
    assert_eq!(q_atoi("2147483647"), i32::MAX, "exact i32::MAX");
    assert_eq!(
        q_atoi("2147483648"),
        i32::MAX,
        "i32::MAX + 1 clamps to i32::MAX"
    );
    assert_eq!(
        q_atoi("99999999999999999999"),
        i32::MAX,
        "huge positive clamps to i32::MAX"
    );
    assert_eq!(q_atoi("-2147483648"), i32::MIN, "exact i32::MIN");
    assert_eq!(
        q_atoi("-2147483649"),
        i32::MIN,
        "i32::MIN - 1 clamps to i32::MIN"
    );
    assert_eq!(
        q_atoi("-99999999999999999999"),
        i32::MIN,
        "huge negative clamps to i32::MIN"
    );
    assert_eq!(
        q_atoi("0x100000000"),
        i32::MAX,
        "hex overflow clamps to i32::MAX"
    );
    assert_eq!(q_atoi("-0x80000000"), i32::MIN, "hex exact i32::MIN");
}

#[test]
fn atof_decimals_scientific_hex_and_edge_cases() {
    assert_approx(q_atof("4.12345"), 4.12345, 1e-12, "plain float");
    assert_approx(
        q_atof("  \t\n -0.25"),
        -0.25,
        1e-12,
        "leading whitespace and negative",
    );
    assert_approx(q_atof("+42."), 42.0, 1e-12, "trailing decimal dot");
    assert_approx(q_atof(".5"), 0.5, 1e-12, "leading decimal dot");
    assert_approx(q_atof("1.5e2"), 150.0, 1e-12, "lowercase positive exponent");
    assert_approx(
        q_atof("-2.5E-3xyz"),
        -0.0025,
        1e-12,
        "uppercase negative exponent with trailing junk",
    );
    assert_approx(
        q_atof("1.5e"),
        1.5,
        1e-12,
        "incomplete exponent stops before 'e'",
    );
    assert_approx(
        q_atof("1.5e+"),
        1.5,
        1e-12,
        "incomplete signed exponent stops before 'e'",
    );
    assert_approx(q_atof("0x10"), 16.0, 1e-12, "hex integer float");
    assert_approx(
        q_atof("0x1.8p3"),
        12.0,
        1e-12,
        "hex float with binary exponent",
    );
    assert_approx(
        q_atof("-0x1p-2"),
        -0.25,
        1e-12,
        "negative hex float with negative p exponent",
    );
    assert_approx(q_atof("."), 0.0, 1e-12, "bare dot yields 0.0");
    assert_approx(q_atof(""), 0.0, 1e-12, "empty string yields 0.0");
    assert_approx(q_atof("junk"), 0.0, 1e-12, "non-numeric yields 0.0");

    assert!(
        q_atof("inf").is_infinite() && q_atof("inf").is_sign_positive(),
        "inf parses as +inf"
    );
    assert!(
        q_atof(" -INFINITY").is_infinite() && q_atof(" -INFINITY").is_sign_negative(),
        "-INFINITY parses as -inf"
    );
    assert!(q_atof("NaN").is_nan(), "NaN parses as NaN");
    assert!(
        q_atof("1e9999").is_infinite() && q_atof("1e9999").is_sign_positive(),
        "exponent overflow produces +inf"
    );
}

// ============================================================================
// q_stricmp_cmp, q_strnicmp_cmp, q_sort tests
// ============================================================================

#[test]
fn stricmp_and_strnicmp_ordering() {
    assert_eq!(
        q_stricmp_cmp("Quake3", "quake3"),
        Ordering::Equal,
        "case-insensitive equality"
    );
    assert_eq!(
        q_stricmp_cmp("arena", "BASEQ3"),
        Ordering::Less,
        "a < b ignoring case"
    );
    assert_eq!(
        q_stricmp_cmp("Q3DM17", "q3dm1"),
        Ordering::Greater,
        "longer string sorts after matching prefix"
    );
    assert_eq!(
        q_stricmp_cmp("", ""),
        Ordering::Equal,
        "empty strings are equal"
    );

    assert_eq!(
        q_strnicmp_cmp("RailGun", "rail_slug", 4),
        Ordering::Equal,
        "prefix of length 4 matches case-insensitively"
    );
    assert_eq!(
        q_strnicmp_cmp("RailGun", "rail_slug", 5),
        Ordering::Greater,
        "5th byte 'g' > '_' after case-folding"
    );
    assert_eq!(
        q_strnicmp_cmp("abc", "xyz", 0),
        Ordering::Equal,
        "n == 0 always compares equal"
    );
    assert_eq!(
        q_strnicmp_cmp("ab", "abc", 10),
        Ordering::Less,
        "shorter string is less when n exceeds length"
    );
}

#[test]
fn q_sort_is_deterministic_and_stable() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct ScoreEntry {
        score: i32,
        client_id: usize,
    }

    let mut entries = [
        ScoreEntry {
            score: 10,
            client_id: 0,
        },
        ScoreEntry {
            score: 25,
            client_id: 1,
        },
        ScoreEntry {
            score: 10,
            client_id: 2,
        },
        ScoreEntry {
            score: 25,
            client_id: 3,
        },
        ScoreEntry {
            score: 5,
            client_id: 4,
        },
        ScoreEntry {
            score: 10,
            client_id: 5,
        },
    ];

    // Sort descending by score; tied scores must keep their original client_id order.
    q_sort(&mut entries, |a, b| b.score.cmp(&a.score));

    assert_eq!(
        entries,
        [
            ScoreEntry {
                score: 25,
                client_id: 1
            },
            ScoreEntry {
                score: 25,
                client_id: 3
            },
            ScoreEntry {
                score: 10,
                client_id: 0
            },
            ScoreEntry {
                score: 10,
                client_id: 2
            },
            ScoreEntry {
                score: 10,
                client_id: 5
            },
            ScoreEntry {
                score: 5,
                client_id: 4
            },
        ],
        "q_sort preserves relative order of equal keys"
    );

    let mut empty: [i32; 0] = [];
    q_sort(&mut empty, Ord::cmp);
    assert!(empty.is_empty(), "sorting empty slice succeeds");
}

// ============================================================================
// g_public.h Constants, GameSnapshotView, GameExport & GameImport tests
// ============================================================================

#[test]
fn g_public_abi_constants_match_c_header() {
    assert_eq!(GAME_API_VERSION, 8, "GAME_API_VERSION must be 8");
    assert_eq!(SVF_NOCLIENT, 0x0000_0001, "SVF_NOCLIENT bit");
    assert_eq!(SVF_CLIENTMASK, 0x0000_0002, "SVF_CLIENTMASK bit");
    assert_eq!(SVF_BOT, 0x0000_0008, "SVF_BOT bit");
    assert_eq!(SVF_BROADCAST, 0x0000_0020, "SVF_BROADCAST bit");
    assert_eq!(SVF_PORTAL, 0x0000_0040, "SVF_PORTAL bit");
    assert_eq!(
        SVF_USE_CURRENT_ORIGIN, 0x0000_0080,
        "SVF_USE_CURRENT_ORIGIN bit"
    );
    assert_eq!(SVF_SINGLECLIENT, 0x0000_0100, "SVF_SINGLECLIENT bit");
    assert_eq!(SVF_NOSERVERINFO, 0x0000_0200, "SVF_NOSERVERINFO bit");
    assert_eq!(SVF_CAPSULE, 0x0000_0400, "SVF_CAPSULE bit");
    assert_eq!(SVF_NOTSINGLECLIENT, 0x0000_0800, "SVF_NOTSINGLECLIENT bit");
}

#[test]
fn snapshot_view_exposes_players_entities_and_configstrings() {
    let mut view = GameSnapshotView::new();
    assert!(
        view.player_state(0).is_none(),
        "empty snapshot has no player state"
    );
    assert!(
        view.shared_entities().is_empty(),
        "empty snapshot has no shared entities"
    );
    assert!(
        view.configstring(0).is_none(),
        "empty snapshot has no configstrings"
    );

    let ps = PlayerState {
        client_num: 2,
        origin: [100.0, -50.0, 24.0],
        ..PlayerState::default()
    };
    view.set_player_state(2, ps);
    view.push_entity(EntityState {
        number: 7,
        e_type: 1,
        ..EntityState::default()
    });
    view.set_configstring(0, r"\mapname\q3dm17\sv_maxclients\16");

    assert_eq!(
        view.player_state(2),
        Some(&ps),
        "client 2 player state matches"
    );
    assert!(
        view.player_state(0).is_none(),
        "unpopulated client slot returns None"
    );
    assert_eq!(
        view.shared_entities().len(),
        1,
        "one shared entity recorded"
    );
    assert_eq!(
        view.shared_entities()[0].number,
        7,
        "shared entity number preserved"
    );
    assert_eq!(
        view.configstring(0),
        Some(r"\mapname\q3dm17\sv_maxclients\16"),
        "CS_SERVERINFO configstring preserved"
    );

    let removed = view.remove_player_state(2);
    assert_eq!(removed, Some(ps), "removed player state returned");
    assert!(
        view.player_state(2).is_none(),
        "removed client no longer present"
    );
}

#[derive(Debug, Default)]
struct MockGame {
    initialized: bool,
    level_time: i32,
    random_seed: i32,
    last_restart: Option<GameRestartMode>,
    max_clients: usize,
    clients: BTreeMap<usize, MockClient>,
    events: Vec<String>,
    snapshot: GameSnapshotView,
    bot_frames: i32,
}

#[derive(Debug)]
struct MockClient {
    kind: GameConnectKind,
    bot: GameBotKind,
    userinfo: String,
    begun: bool,
    think_count: usize,
    last_server_time: i32,
}

impl MockGame {
    fn new(max_clients: usize) -> Self {
        Self {
            max_clients,
            ..Self::default()
        }
    }
}

impl GameExport for MockGame {
    fn init_game(&mut self, level_time: i32, random_seed: i32, restart: GameRestartMode) {
        self.initialized = true;
        self.level_time = level_time;
        self.random_seed = random_seed;
        self.last_restart = Some(restart);
        self.snapshot.set_configstring(0, r"\mapname\q3dm6");
        self.events.push(format!("init:{level_time}:{random_seed}"));
    }

    fn shutdown_game(&mut self, restart: GameRestartMode) {
        self.initialized = false;
        self.last_restart = Some(restart);
        self.events.push(String::from("shutdown"));
    }

    fn client_connect(
        &mut self,
        client_num: usize,
        first_time: GameConnectKind,
        bot: GameBotKind,
        userinfo: &str,
    ) -> Result<(), String> {
        if client_num >= self.max_clients {
            return Err(String::from("Server is full"));
        }
        if userinfo.contains("banned") {
            return Err(String::from("You are banned from this server"));
        }
        self.clients.insert(
            client_num,
            MockClient {
                kind: first_time,
                bot,
                userinfo: userinfo.to_owned(),
                begun: false,
                think_count: 0,
                last_server_time: 0,
            },
        );
        self.events.push(format!("connect:{client_num}"));
        Ok(())
    }

    fn client_begin(&mut self, client_num: usize) {
        if let Some(client) = self.clients.get_mut(&client_num) {
            client.begun = true;
            let ps = PlayerState {
                client_num: i32::try_from(client_num).unwrap_or(0),
                ..PlayerState::default()
            };
            self.snapshot.set_player_state(client_num, ps);
            self.events.push(format!("begin:{client_num}"));
        }
    }

    fn client_userinfo_changed(&mut self, client_num: usize, userinfo: &str) {
        if let Some(client) = self.clients.get_mut(&client_num) {
            userinfo.clone_into(&mut client.userinfo);
            self.events.push(format!("userinfo:{client_num}"));
        }
    }

    fn client_disconnect(&mut self, client_num: usize) {
        self.clients.remove(&client_num);
        self.snapshot.remove_player_state(client_num);
        self.events.push(format!("disconnect:{client_num}"));
    }

    fn client_command(&mut self, client_num: usize, cmd: &str) {
        self.events.push(format!("cmd:{client_num}:{cmd}"));
    }

    fn client_think(&mut self, client_num: usize, cmd: &UserCmd) {
        if let Some(client) = self.clients.get_mut(&client_num) {
            client.think_count += 1;
            client.last_server_time = cmd.server_time;
            self.events
                .push(format!("think:{client_num}:{}", cmd.server_time));
        }
    }

    fn run_frame(&mut self, level_time: i32) {
        self.level_time = level_time;
        self.events.push(format!("frame:{level_time}"));
    }

    fn console_command(&mut self, cmd: &str) -> bool {
        if cmd == "entitylist" || cmd.starts_with("addbot ") {
            self.events.push(format!("svcmd:{cmd}"));
            true
        } else {
            false
        }
    }

    fn bot_ai_start_frame(&mut self, time: i32) -> i32 {
        self.bot_frames += 1;
        self.events.push(format!("botai:{time}"));
        0
    }
}

#[test]
fn game_export_client_connect_rejections() {
    let mut game = MockGame::new(4);
    game.init_game(100, 12_345, GameRestartMode::Normal);

    let banned_res = game.client_connect(
        2,
        GameConnectKind::FirstTime,
        GameBotKind::Human,
        r"\name\banned",
    );
    assert_eq!(
        banned_res,
        Err(String::from("You are banned from this server")),
        "banned client rejected with reason"
    );

    let full_res = game.client_connect(
        4,
        GameConnectKind::FirstTime,
        GameBotKind::Human,
        r"\name\Extra",
    );
    assert_eq!(
        full_res,
        Err(String::from("Server is full")),
        "out-of-range client slot rejected"
    );
}

#[test]
fn game_export_full_lifecycle() {
    let mut game = MockGame::new(4);

    game.init_game(100, 12_345, GameRestartMode::Normal);
    assert!(game.initialized, "game should be initialized");
    assert_eq!(game.random_seed, 12_345, "seed recorded");
    assert_eq!(
        game.last_restart,
        Some(GameRestartMode::Normal),
        "normal init restart mode"
    );

    let human_res = game.client_connect(
        0,
        GameConnectKind::FirstTime,
        GameBotKind::Human,
        r"\name\Ranger\model\sarge",
    );
    assert_eq!(human_res, Ok(()), "human connection accepted");

    let bot_res = game.client_connect(
        1,
        GameConnectKind::FirstTime,
        GameBotKind::Bot,
        r"\name\Visor\skill\4",
    );
    assert_eq!(bot_res, Ok(()), "bot connection accepted");

    game.client_begin(0);
    game.client_begin(1);
    game.client_userinfo_changed(0, r"\name\RangerPro\model\sarge");

    let ucmd = UserCmd {
        server_time: 150,
        forward_move: 127,
        ..UserCmd::default()
    };
    game.client_think(0, &ucmd);
    game.run_frame(150);
    assert_eq!(
        game.bot_ai_start_frame(150),
        0,
        "bot AI frame returns status 0"
    );

    game.client_command(0, "say gg");
    assert!(
        game.console_command("entitylist"),
        "recognized server console command returns true"
    );
    assert!(
        !game.console_command("unknown_cmd"),
        "unrecognized server console command returns false"
    );

    assert!(
        game.snapshot.player_state(0).is_some(),
        "active client 0 has player state in snapshot view"
    );
    assert_eq!(game.bot_frames, 1, "one bot AI frame executed");

    game.client_disconnect(0);
    game.client_disconnect(1);
    assert!(
        game.snapshot.player_state(0).is_none(),
        "disconnected client removed from snapshot view"
    );

    game.shutdown_game(GameRestartMode::Normal);
    assert!(!game.initialized, "game shut down cleanly");
    assert_eq!(
        game.events,
        vec![
            "init:100:12345",
            "connect:0",
            "connect:1",
            "begin:0",
            "begin:1",
            "userinfo:0",
            "think:0:150",
            "frame:150",
            "botai:150",
            "cmd:0:say gg",
            "svcmd:entitylist",
            "disconnect:0",
            "disconnect:1",
            "shutdown",
        ],
        "lifecycle events executed in expected order"
    );
}

#[test]
fn game_export_warmup_restart_and_reconnect() {
    let mut game = MockGame::new(8);
    game.init_game(500, 77, GameRestartMode::WarmupRestart);
    assert_eq!(
        game.last_restart,
        Some(GameRestartMode::WarmupRestart),
        "warmup restart recorded"
    );

    let res = game.client_connect(
        3,
        GameConnectKind::Reconnect,
        GameBotKind::Human,
        r"\name\Anarki",
    );
    assert_eq!(res, Ok(()), "reconnect accepted");

    let Some(client) = game.clients.get(&3) else {
        panic!("expected client 3 to be registered");
    };
    assert_eq!(
        client.kind,
        GameConnectKind::Reconnect,
        "connect kind stored"
    );
    assert_eq!(client.bot, GameBotKind::Human, "bot kind stored");
    assert_eq!(client.userinfo, r"\name\Anarki", "userinfo stored");

    game.shutdown_game(GameRestartMode::WarmupRestart);
    assert_eq!(
        game.last_restart,
        Some(GameRestartMode::WarmupRestart),
        "shutdown warmup restart recorded"
    );
}

#[derive(Debug, Default)]
struct MockHost {
    prints: Vec<String>,
    errors: Vec<String>,
    cvars: BTreeMap<String, String>,
    console_cmds: Vec<String>,
    dropped: Vec<(usize, String)>,
    server_cmds: Vec<(Option<usize>, String)>,
    configstrings: BTreeMap<usize, String>,
    userinfos: BTreeMap<usize, String>,
    portals: BTreeMap<usize, AreaPortalState>,
    usercmds: BTreeMap<usize, UserCmd>,
    now_ms: i32,
}

impl GameImport for MockHost {
    fn print(&mut self, text: &str) {
        self.prints.push(text.to_owned());
    }

    fn error(&mut self, message: &str) {
        self.errors.push(message.to_owned());
    }

    fn milliseconds(&self) -> i32 {
        self.now_ms
    }

    fn cvar_set(&mut self, name: &str, value: &str) {
        self.cvars.insert(name.to_owned(), value.to_owned());
    }

    fn cvar_variable_integer(&self, name: &str) -> i32 {
        self.cvars.get(name).map_or(0, |v| q_atoi(v))
    }

    fn cvar_variable_string(&self, name: &str) -> String {
        self.cvars.get(name).cloned().unwrap_or_default()
    }

    fn send_console_command(&mut self, text: &str) {
        self.console_cmds.push(text.to_owned());
    }

    fn drop_client(&mut self, client_num: usize, reason: &str) {
        self.dropped.push((client_num, reason.to_owned()));
    }

    fn send_server_command(&mut self, client_num: Option<usize>, command: &str) {
        self.server_cmds.push((client_num, command.to_owned()));
    }

    fn set_configstring(&mut self, index: usize, value: &str) {
        self.configstrings.insert(index, value.to_owned());
    }

    fn get_configstring(&self, index: usize) -> Option<String> {
        self.configstrings.get(&index).cloned()
    }

    fn get_userinfo(&self, client_num: usize) -> Option<String> {
        self.userinfos.get(&client_num).cloned()
    }

    fn set_userinfo(&mut self, client_num: usize, userinfo: &str) {
        self.userinfos.insert(client_num, userinfo.to_owned());
    }

    fn get_serverinfo(&self) -> String {
        String::from(r"\sv_hostname\ioq3-rust")
    }

    fn adjust_area_portal_state(&mut self, entity_num: usize, state: AreaPortalState) {
        self.portals.insert(entity_num, state);
    }

    fn areas_connected(&self, area1: i32, area2: i32) -> bool {
        area1 == area2 || self.portals.values().any(|&s| s == AreaPortalState::Open)
    }

    fn get_usercmd(&self, client_num: usize) -> Option<UserCmd> {
        self.usercmds.get(&client_num).copied()
    }
}

#[test]
fn game_import_traps_round_trip() {
    let mut host = MockHost {
        now_ms: 4200,
        ..MockHost::default()
    };

    host.print("Game_Init\n");
    host.cvar_set("fraglimit", "25");
    host.set_configstring(5, "scores");
    host.set_userinfo(0, r"\name\Sarge");
    host.send_server_command(None, "cp \"Fight!\"");
    host.send_server_command(Some(0), "print \"Welcome\"");
    host.send_console_command("map_restart 0\n");
    host.drop_client(3, "timed out");
    host.adjust_area_portal_state(12, AreaPortalState::Closed);
    assert!(
        !host.areas_connected(1, 2),
        "different areas disconnected while portal is closed"
    );
    host.adjust_area_portal_state(12, AreaPortalState::Open);
    assert!(
        host.areas_connected(1, 2),
        "areas connect once portal opens"
    );

    assert_eq!(host.milliseconds(), 4200, "milliseconds trap");
    assert_eq!(host.cvar_variable_integer("fraglimit"), 25, "cvar int trap");
    assert_eq!(
        host.cvar_variable_string("fraglimit"),
        "25",
        "cvar string trap"
    );
    assert_eq!(
        host.get_configstring(5),
        Some(String::from("scores")),
        "configstring round-trip"
    );
    assert_eq!(
        host.get_userinfo(0),
        Some(String::from(r"\name\Sarge")),
        "userinfo round-trip"
    );
    assert_eq!(
        host.get_serverinfo(),
        r"\sv_hostname\ioq3-rust",
        "serverinfo trap"
    );
    assert_eq!(
        host.server_cmds.len(),
        2,
        "broadcast + unicast server commands"
    );
    assert_eq!(host.server_cmds[0].0, None, "first command was broadcast");
    assert_eq!(
        host.dropped,
        vec![(3, String::from("timed out"))],
        "drop client recorded"
    );
    assert!(host.get_usercmd(0).is_none(), "no usercmd stored yet");
}

#[test]
fn fmt_arg_conversions_and_debug_impls() {
    let args = [
        FmtArg::from(-7_i32),
        FmtArg::from(99_u32),
        FmtArg::from(1.25_f32),
        FmtArg::from("q3"),
        FmtArg::from('!'),
    ];
    let formatted = q_vsnprintf("%d %u %.2f %s%c", &args, 64);
    assert_eq!(
        formatted, "-7 99 1.25 q3!",
        "FmtArg::from conversions format cleanly"
    );

    let debug_summary = format!(
        "{:?} {:?} {:?} {:?}",
        GameConnectKind::FirstTime,
        GameBotKind::Bot,
        GameRestartMode::Normal,
        AreaPortalState::Open
    );
    assert!(
        debug_summary.contains("FirstTime") && debug_summary.contains("Open"),
        "public enums implement Debug"
    );
}
