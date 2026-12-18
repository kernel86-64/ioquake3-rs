//! Comprehensive unit and Q3A asset-gated integration tests for
//! `ai_chat_engine` (`code/botlib/be_ai_chat.c`).

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::Path;
use std::rc::Rc;

use ioq3_botlib::ai_chat_engine::{
    BotChatAi, BotChatState, BotConsoleMessage, BotMatch, BotMatchVariable, CHAT_ALL,
    CHAT_GENDERFEMALE, CHAT_GENDERLESS, CHAT_GENDERMALE, CHAT_TEAM, CHAT_TELL,
    CHATMESSAGE_RECENTTIME, CMS_CHAT, CMS_NORMAL, CaseSensitivity, ChatCommand, ChatContexts,
    ChatEngine, ChatError, ChatExpansionMode, ChatFile, ChatGender, ESCAPE_CHAR, KeyModifier,
    MAX_CHAT_NAME_SIZE, MAX_CHATTYPE_NAME, MAX_CLIENTS, MAX_CONSOLE_HANDLE, MAX_MATCHVARIABLES,
    MAX_MESSAGE_SIZE, MT_STRING, MT_VARIABLE, MatchPiece, MatchTemplates, RCKFL_AND,
    RCKFL_BOTNAMES, RCKFL_GENDERFEMALE, RCKFL_GENDERLESS, RCKFL_GENDERMALE, RCKFL_NAME, RCKFL_NOT,
    RCKFL_STRING, RCKFL_VARIABLES, RandomStrings, ReplyChats, ReplyKeyMatcher, Synonyms,
    bot_match_variable, bot_remove_tildes, is_white_space, replace_gender_pronouns,
    string_contains, string_contains_word, string_replace_words, strings_match, unify_white_spaces,
};
use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};

// Q3A `botfiles/match.h` constants for real asset tests.
const EC: &str = "\x19";
const MTCONTEXT_MISC: u64 = 2;
const MTCONTEXT_INITIALTEAMCHAT: u64 = 4;
const MTCONTEXT_TIME: u64 = 8;
const MTCONTEXT_ADDRESSEE: u64 = 32;
const MTCONTEXT_REPLYCHAT: u64 = 128;
const MTCONTEXT_CTF: u64 = 256;

const MSG_NEWLEADER: i32 = 1;
const MSG_ENTERGAME: i32 = 2;
const MSG_GETFLAG: i32 = 7;
const MSG_KILL: i32 = 25;
const MSG_SUICIDE: i32 = 33;
const MSG_EVERYONE: i32 = 101;
const MSG_MULTIPLENAMES: i32 = 102;
const MSG_MINUTES: i32 = 105;
const MSG_SECONDS: i32 = 106;
const MSG_CHATALL: i32 = 200;
const MSG_CHATTEAM: i32 = 201;
const MSG_CHATTELL: i32 = 202;
const MSG_CTF: i32 = 300;

const ST_ADDRESSED: i32 = 2;
const ST_GOTFLAG: i32 = 4096;
const ST_CAPTUREDFLAG: i32 = 8192;
const ST_RETURNEDFLAG: i32 = 16384;
const ST_TEAM: i32 = 32768;

const VAR_NETNAME: usize = 0;
const VAR_PLACE: usize = 1;
const VAR_FLAG: usize = 1;
const VAR_MESSAGE: usize = 2;
const VAR_ADDRESSEE: usize = 2;
const VAR_TEAMMATE: usize = 4;
const VAR_ENEMY: usize = 4;
const VAR_TIME: usize = 6;
const VAR_MORE: usize = 6;

// Q3A `botfiles/syn.h` context masks.
const CONTEXT_NORMAL: u64 = 1;
const CONTEXT_NEARBYITEM: u64 = 2;
const CONTEXT_CTFREDTEAM: u64 = 4;
const CONTEXT_REPLY: u64 = 16;
const CONTEXT_NAMES: u64 = 1024;

fn map_loader(files: &[(&str, &str)]) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let map: HashMap<String, Vec<u8>> = files
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.as_bytes().to_vec()))
        .collect();
    move |path: &str| map.get(path).cloned()
}

fn pak_loader(pak: &Rc<PakSet>) -> impl FnMut(&str) -> Option<Vec<u8>> + 'static {
    let pak = Rc::clone(pak);
    move |path: &str| pak.read_file(path).ok().flatten()
}

fn open_q3_paks() -> Option<Rc<PakSet>> {
    let basedir = Path::new(DEFAULT_BASEDIR);
    if !basedir.exists() {
        eprintln!("skipping Q3A asset test: {DEFAULT_BASEDIR} not found");
        return None;
    }
    match PakSet::open(basedir) {
        Ok(paks) => Some(Rc::new(paks)),
        Err(err) => panic!("failed to open local Q3A baseq3 PakSet: {err}"),
    }
}

// =========================================================================
// Constants, enums, and core value types
// =========================================================================

#[test]
fn c_constants_and_gender_conversions() {
    assert_eq!(MAX_MESSAGE_SIZE, 256, "MAX_MESSAGE_SIZE mismatch");
    assert_eq!(MAX_CHATTYPE_NAME, 32, "MAX_CHATTYPE_NAME mismatch");
    assert_eq!(MAX_MATCHVARIABLES, 8, "MAX_MATCHVARIABLES mismatch");
    assert_eq!(CHAT_GENDERLESS, 0, "CHAT_GENDERLESS mismatch");
    assert_eq!(CHAT_GENDERFEMALE, 1, "CHAT_GENDERFEMALE mismatch");
    assert_eq!(CHAT_GENDERMALE, 2, "CHAT_GENDERMALE mismatch");
    assert_eq!(CHAT_ALL, 0, "CHAT_ALL mismatch");
    assert_eq!(CHAT_TEAM, 1, "CHAT_TEAM mismatch");
    assert_eq!(CHAT_TELL, 2, "CHAT_TELL mismatch");
    assert_eq!(CMS_NORMAL, 0, "CMS_NORMAL mismatch");
    assert_eq!(CMS_CHAT, 1, "CMS_CHAT mismatch");

    assert_eq!(
        ChatGender::from_raw(CHAT_GENDERLESS),
        ChatGender::Genderless,
        "genderless from_raw"
    );
    assert_eq!(
        ChatGender::from_raw(CHAT_GENDERFEMALE),
        ChatGender::Female,
        "female from_raw"
    );
    assert_eq!(
        ChatGender::from_raw(CHAT_GENDERMALE),
        ChatGender::Male,
        "male from_raw"
    );
    assert_eq!(
        ChatGender::from_raw(99),
        ChatGender::Genderless,
        "unknown gender falls back to genderless"
    );
    assert_eq!(
        ChatGender::from_name("FEMALE"),
        ChatGender::Female,
        "female from_name"
    );
    assert_eq!(
        ChatGender::from_name("Male"),
        ChatGender::Male,
        "male from_name"
    );
    assert_eq!(
        ChatGender::from_name("it"),
        ChatGender::Genderless,
        "it from_name"
    );

    assert_eq!(ChatGender::Male.as_raw(), CHAT_GENDERMALE, "male raw");
    assert_eq!(ChatGender::Male.key_name(), "male", "male key");
    assert_eq!(ChatGender::Male.subject_pronoun(), "he", "male subject");
    assert_eq!(ChatGender::Male.object_pronoun(), "him", "male object");
    assert_eq!(
        ChatGender::Male.possessive_pronoun(),
        "his",
        "male possessive"
    );
    assert_eq!(
        ChatGender::Male.reflexive_pronoun(),
        "himself",
        "male reflexive"
    );

    assert_eq!(ChatGender::Female.key_name(), "female", "female key");
    assert_eq!(
        ChatGender::Female.subject_pronoun(),
        "she",
        "female subject"
    );
    assert_eq!(ChatGender::Female.object_pronoun(), "her", "female object");
    assert_eq!(
        ChatGender::Female.possessive_pronoun(),
        "her",
        "female possessive"
    );
    assert_eq!(
        ChatGender::Female.reflexive_pronoun(),
        "herself",
        "female reflexive"
    );

    assert_eq!(ChatGender::Genderless.key_name(), "it", "genderless key");
    assert_eq!(
        ChatGender::Genderless.subject_pronoun(),
        "it",
        "genderless subject"
    );
    assert_eq!(
        ChatGender::Genderless.object_pronoun(),
        "it",
        "genderless object"
    );
    assert_eq!(
        ChatGender::Genderless.possessive_pronoun(),
        "its",
        "genderless possessive"
    );
    assert_eq!(
        ChatGender::Genderless.reflexive_pronoun(),
        "itself",
        "genderless reflexive"
    );
}

#[test]
fn chat_error_display_and_source() {
    let err = ChatError::ChatNotFound {
        filename: "bots/sarge_t.c".to_string(),
        chat_name: "ghost".to_string(),
    };
    assert!(
        err.to_string().contains("couldn't find chat ghost"),
        "display should name missing chat: {err}"
    );
    assert!(err.source().is_none(), "ChatNotFound has no nested source");

    let var_err = ChatError::VariableOutOfRange { variable: 9 };
    assert!(
        var_err.to_string().contains('9'),
        "VariableOutOfRange display should contain index: {var_err}"
    );
}

// =========================================================================
// Console message queue & BotChatState identity/output
// =========================================================================

#[test]
fn console_message_queue_fifo_remove_and_wrap() {
    let mut state = BotChatState::new();
    assert_eq!(state.num_console_messages(), 0, "new queue is empty");
    assert!(
        state.next_console_message().is_none(),
        "next on empty queue returns None"
    );

    let h1 = state
        .queue_console_message(CMS_NORMAL, "Sarge entered the game", 1.5)
        .expect("enqueue msg 1");
    let h2 = state
        .queue_console_message(CMS_CHAT, "Visor: hello", 2.0)
        .expect("enqueue msg 2");
    let h3 = state
        .queue_console_message(CMS_NORMAL, "Ranger got the Red flag!", 3.25)
        .expect("enqueue msg 3");

    assert_eq!((h1, h2, h3), (1, 2, 3), "handles increment starting at 1");
    assert_eq!(state.num_console_messages(), 3, "queue count is 3");

    // Peek does NOT pop the message.
    let peeked = state
        .next_console_message()
        .expect("peek returns oldest message");
    assert_eq!(
        peeked,
        BotConsoleMessage {
            handle: 1,
            time: 1.5,
            message_type: CMS_NORMAL,
            message: "Sarge entered the game".to_string(),
        },
        "first message fields match"
    );
    assert_eq!(
        state.num_console_messages(),
        3,
        "peek leaves count unchanged"
    );

    // Remove middle message by handle.
    assert!(
        state.remove_console_message(h2),
        "removing middle handle succeeds"
    );
    assert!(
        !state.remove_console_message(h2),
        "removing already-removed handle returns false"
    );
    assert_eq!(state.num_console_messages(), 2, "count decremented to 2");

    // Remove head -> next becomes h3.
    assert!(
        state.remove_console_message(h1),
        "removing head handle succeeds"
    );
    let next = state
        .next_console_message()
        .expect("remaining message should be h3");
    assert_eq!(next.handle, h3, "remaining handle should be h3");
    assert_eq!(
        next.message, "Ranger got the Red flag!",
        "remaining message text"
    );

    state.clear_console_messages();
    assert_eq!(state.num_console_messages(), 0, "cleared queue is empty");

    // Verify handle wrap-around past MAX_CONSOLE_HANDLE (8192 -> 1).
    let mut wrapped = BotChatState::with_max_console_messages(2);
    let mut last_handle = 0;
    for i in 0..MAX_CONSOLE_HANDLE {
        let handle = wrapped
            .queue_console_message(CMS_NORMAL, "tick", 0.0)
            .expect("enqueue within capacity");
        assert!(
            wrapped.remove_console_message(handle),
            "remove handle {handle} at iteration {i}"
        );
        last_handle = handle;
    }
    assert_eq!(
        last_handle, MAX_CONSOLE_HANDLE,
        "last handle before wrap should equal MAX_CONSOLE_HANDLE"
    );
    let after_wrap = wrapped
        .queue_console_message(CMS_NORMAL, "wrap", 0.0)
        .expect("enqueue after wrap");
    assert_eq!(after_wrap, 1, "handle wraps from 8192 back to 1");
}

#[test]
fn console_message_capacity_and_truncation() {
    let mut state = BotChatState::with_max_console_messages(2);
    let long_msg = "X".repeat(MAX_MESSAGE_SIZE + 40);
    let h1 = state
        .queue_console_message(CMS_CHAT, &long_msg, 10.0)
        .expect("slot 1 available");
    let _h2 = state
        .queue_console_message(CMS_NORMAL, "second", 11.0)
        .expect("slot 2 available");
    assert!(
        state
            .queue_console_message(CMS_NORMAL, "overflow", 12.0)
            .is_none(),
        "queue at capacity rejects additional message"
    );
    assert_eq!(state.num_console_messages(), 2, "queue stays at capacity");

    let front = state.next_console_message().expect("front message exists");
    assert_eq!(front.handle, h1, "front handle");
    assert_eq!(
        front.message.len(),
        MAX_MESSAGE_SIZE - 1,
        "queued message truncated to MAX_MESSAGE_SIZE - 1"
    );
}

#[test]
fn chat_state_identity_truncation_and_gender() {
    let mut state = BotChatState::new();
    let long_name = "VeryLongBotCharacterNameExceeding32Bytes";
    state.set_chat_name(long_name, 7);
    assert_eq!(state.client(), 7, "client slot stored");
    assert_eq!(
        state.chat_name().len(),
        MAX_CHAT_NAME_SIZE - 1,
        "chat name truncated to 31 bytes"
    );

    state.set_chat_gender(CHAT_GENDERFEMALE);
    assert_eq!(state.chat_gender(), CHAT_GENDERFEMALE, "female gender set");
    state.set_chat_gender(CHAT_GENDERMALE);
    assert_eq!(state.chat_gender(), CHAT_GENDERMALE, "male gender set");
    state.set_chat_gender(1234);
    assert_eq!(
        state.chat_gender(),
        CHAT_GENDERLESS,
        "unknown gender defaults to genderless"
    );
}

#[test]
fn chat_state_enter_chat_and_get_chat_message_targets() {
    let mut state = BotChatState::new();
    state.set_chat_name("Sarge", 7);
    let engine = ChatEngine::new();
    let match_data = BotMatch::new();
    let mut seed = 1;

    // CHAT_ALL strips tildes and emits `say ...`.
    let passes = state
        .construct_chat(
            &engine,
            "~TEN-SHUN! ~Sarge is ready.",
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect("construct literal message");
    assert_eq!(passes, 1, "single pass when no randoms expanded");
    assert_eq!(
        state.pending_chat_message(),
        "~TEN-SHUN! ~Sarge is ready.",
        "tildes remain until output"
    );
    assert_eq!(
        state.chat_length(),
        "~TEN-SHUN! ~Sarge is ready.".len(),
        "chat_length reports pending buffer length"
    );

    let cmd = state
        .enter_chat(0, CHAT_ALL)
        .expect("enter_chat produces command");
    assert_eq!(
        cmd,
        ChatCommand {
            client: 7,
            client_to: 0,
            send_to: CHAT_ALL,
            message: "TEN-SHUN! Sarge is ready.".to_string(),
            command: "say TEN-SHUN! Sarge is ready.".to_string(),
        },
        "CHAT_ALL strips tildes and formats say command"
    );
    assert_eq!(state.chat_length(), 0, "enter_chat clears pending buffer");
    assert!(
        state.enter_chat(0, CHAT_ALL).is_none(),
        "second enter_chat returns None when empty"
    );

    // CHAT_TEAM and CHAT_TELL.
    state
        .construct_chat(
            &engine,
            "Defend ~our base!",
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect("construct team message");
    let team_cmd = state
        .enter_chat(0, CHAT_TEAM)
        .expect("enter_chat CHAT_TEAM");
    assert_eq!(
        team_cmd.command, "say_team Defend our base!",
        "CHAT_TEAM formats say_team"
    );

    state
        .construct_chat(
            &engine,
            "Watch your back",
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect("construct tell message");
    let tell_cmd = state
        .enter_chat(3, CHAT_TELL)
        .expect("enter_chat CHAT_TELL");
    assert_eq!(
        tell_cmd.command, "tell 3 Watch your back",
        "CHAT_TELL formats tell <client>"
    );

    // get_chat_message & get_chat_message_truncated.
    state
        .construct_chat(
            &engine,
            "~Hello ~World",
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect("construct message for get_chat_message");
    assert_eq!(
        state.get_chat_message_truncated(6),
        "Hello",
        "truncated message capped to size - 1 bytes"
    );
    assert_eq!(
        state.chat_length(),
        0,
        "get_chat_message_truncated clears pending buffer"
    );
}

// =========================================================================
// String utilities
// =========================================================================

#[test]
fn string_utilities_whitespace_tildes_and_word_matching() {
    assert!(!is_white_space(b'a'), "letters are not whitespace");
    assert!(!is_white_space(b'7'), "digits are not whitespace");
    assert!(!is_white_space(b':'), "colon is not whitespace");
    assert!(!is_white_space(b'?'), "question mark is not whitespace");
    assert!(is_white_space(b' '), "space is whitespace");
    assert!(is_white_space(b'\t'), "tab is whitespace");
    assert!(
        is_white_space(b'!'),
        "exclamation is whitespace in C IsWhiteSpace"
    );
    assert!(
        is_white_space(b'~'),
        "tilde is whitespace in C IsWhiteSpace"
    );

    let mut s = "  hello   world!  ".to_string();
    BotChatState::unify_white_spaces(&mut s);
    assert_eq!(
        s, "hello world",
        "unify trims ends and collapses whitespace"
    );

    // Verify fix for C's memmove/ptr bug on short words after multi-space gaps.
    let mut short_words = "   a   b   c   ".to_string();
    unify_white_spaces(&mut short_words);
    assert_eq!(
        short_words, "a b c",
        "short words between long whitespace runs collapse cleanly"
    );

    let mut tildes = "~~Sarge ~one ~~two~".to_string();
    bot_remove_tildes(&mut tildes);
    assert_eq!(tildes, "Sarge one two", "all tildes removed");

    assert_eq!(
        string_contains("Hello Sarge", "sarge", CaseSensitivity::Insensitive),
        Some(6),
        "case-insensitive substring match"
    );
    assert_eq!(
        string_contains("Hello Sarge", "sarge", CaseSensitivity::Sensitive),
        None,
        "case-sensitive substring rejects wrong case"
    );
    assert_eq!(
        string_contains("abc", "", CaseSensitivity::Sensitive),
        Some(0),
        "empty needle matches at 0"
    );

    // Word boundary matching.
    assert_eq!(
        string_contains_word("hello, world!", "world", CaseSensitivity::Insensitive),
        Some(7),
        "word after ', ' and before '!' matches"
    );
    assert_eq!(
        string_contains_word("Sarge is here", "Sarge", CaseSensitivity::Sensitive),
        Some(0),
        "word at start of string matches"
    );
    assert_eq!(
        string_contains_word("~Sarge is here", "Sarge", CaseSensitivity::Insensitive),
        None,
        "tilde-protected word does not match"
    );
    assert_eq!(
        string_contains_word("Sarges are here", "Sarge", CaseSensitivity::Insensitive),
        None,
        "partial prefix inside longer word does not match"
    );

    // Word replacement prevents double-expanding abbreviations already inside replacement.
    let mut text = "Take the flag to Red Flag!".to_string();
    string_replace_words(&mut text, "flag", "Red Flag");
    assert_eq!(
        text, "Take the Red Flag to Red Flag!",
        "replaces bare flag without duplicating existing Red Flag"
    );
}

#[test]
fn gender_pronoun_replacement_handles_all_genders_and_case() {
    let tpl =
        "He/she/it dropped his/her/its railgun, tell him/her/it to defend himself/herself/itself.";
    assert_eq!(
        replace_gender_pronouns(tpl, ChatGender::Male),
        "He dropped his railgun, tell him to defend himself.",
        "male pronoun replacement"
    );
    assert_eq!(
        replace_gender_pronouns(tpl, ChatGender::Female),
        "She dropped her railgun, tell her to defend herself.",
        "female pronoun replacement"
    );
    assert_eq!(
        replace_gender_pronouns(tpl, ChatGender::Genderless),
        "It dropped its railgun, tell it to defend itself.",
        "genderless pronoun replacement"
    );

    let plain = "I smell victory in the air today.";
    assert_eq!(
        replace_gender_pronouns(plain, ChatGender::Female),
        plain,
        "plain prose without placeholders is unchanged"
    );
}

// =========================================================================
// Synonyms, RandomStrings, MatchTemplates, ReplyChats, ChatFile
// =========================================================================

#[test]
fn synonyms_parsing_context_and_all_three_replacement_modes() {
    let syn_src = r#"
        #define CTX_NORMAL 1
        #define CTX_ITEMS  2
        #define CTX_REPLY  16

        CTX_ITEMS
        {
            [("Rocket Launcher", 1), ("rl", 0.5), ("RL", 0.5)]
            CTX_NORMAL
            {
                [("Quad Damage", 1), ("quad", 1)]
            }
        }

        CTX_NORMAL
        {
            [("do not", 1), ("don't", 1), ("dont", 0)]
            [("zero weight", 0), ("zw", 0)]
        }

        CTX_REPLY
        {
            [("that I", 0), ("that you", 0)]
            [("that you", 0), ("that I", 0)]
            [("you", 0), ("I", 0)]
            [("my", 0), ("your", 0)]
            [("your", 0), ("my", 0)]
            [("am", 0), ("are", 0)]
            [("are", 0), ("am", 0)]
        }
    "#;

    let syns = Synonyms::load_from_str("syn.c", syn_src).expect("parse synthetic syn.c");
    assert_eq!(syns.len(), 11, "11 synonym groups parsed");
    // Nested block combines CTX_ITEMS | CTX_NORMAL.
    assert_eq!(
        syns.lists[1].context,
        1 | 2,
        "nested synonym context ORs parent and child masks"
    );

    // 1. Canonical replacement (`BotReplaceSynonyms`).
    let mut msg = "I dont want rl or ~rl near quad".to_string();
    syns.replace_synonyms(&mut msg, 1 | 2);
    assert_eq!(
        msg, "I do not want Rocket Launcher or ~rl near Quad Damage",
        "replaces synonyms while respecting ~ protection"
    );

    // 2. Weighted replacement (`BotReplaceWeightedSynonyms`): zero-weight skipped, non-zero selected.
    let mut wmsg = "I do not carry zw".to_string();
    syns.replace_weighted_synonyms_with_rng(&mut wmsg, 1, || 0.75);
    assert_eq!(
        wmsg, "I don't carry zw",
        "weight 0.75 * 2.0 = 1.5 picks second entry ('don't'); zero-weight skipped"
    );

    // 3. Reply synonym flipping (`BotReplaceReplySynonyms`).
    let mut reply_var = "I am sure that you stole my rocket".to_string();
    syns.replace_reply_synonyms(&mut reply_var, 16);
    assert_eq!(
        reply_var, "you are sure that I stole your rocket",
        "single-pass reply synonym swap flips I->you, am->are, that you->that I, my->your"
    );

    // Error handling.
    assert!(
        Synonyms::load_from_str("bad.c", r#"1 { [("only_one", 1)] }"#).is_err(),
        "fewer than 2 entries must fail"
    );
    assert!(
        Synonyms::load_from_str("bad.c", r#"1 { [("", 1), ("a", 1)] }"#).is_err(),
        "empty synonym string must fail"
    );
    assert!(
        Synonyms::load_from_str("bad.c", r#"1 { [("a", 1), ("b", 1)]"#).is_err(),
        "missing closing brace must fail"
    );
    assert!(
        Synonyms::load_from_str("bad.c", "}").is_err(),
        "stray closing brace must fail"
    );
}

#[test]
fn random_strings_nested_expansion_and_missing_check() {
    let rnd_src = r#"
        greeting = {
            "Hey ", target, "!";
        }
        target = {
            0, " the ", title;
        }
        title = {
            "champion";
            "fragbait";
        }
    "#;
    let randoms = RandomStrings::load_from_str("rnd.c", rnd_src).expect("parse rnd.c");
    assert_eq!(randoms.len(), 3, "3 random groups");
    assert!(
        randoms.get("title").is_some_and(|list| list.len() == 2),
        "title has 2 entries"
    );

    let missing = randoms.find_missing_randoms(&format!(
        "{ESCAPE_CHAR}rtitle{ESCAPE_CHAR} {ESCAPE_CHAR}rdoes_not_exist{ESCAPE_CHAR}"
    ));
    assert_eq!(
        missing,
        vec!["does_not_exist".to_string()],
        "reports only missing random keywords"
    );

    let engine = ChatEngine {
        random_strings: randoms,
        ..ChatEngine::new()
    };
    let mut match_data = BotMatch::new();
    match_data.string = "Ranger".to_string();
    match_data.variables[0] = BotMatchVariable {
        offset: 0,
        length: 6,
    };

    let mut seed = 42;
    let template = format!("{ESCAPE_CHAR}rgreeting{ESCAPE_CHAR}");
    let (expanded, passes) = engine
        .construct_chat_message(
            &template,
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect("construct nested random message");
    assert!(
        expanded == "Hey Ranger the champion!" || expanded == "Hey Ranger the fragbait!",
        "unexpected nested expansion: {expanded}"
    );
    assert_eq!(
        passes, 4,
        "3 random expansions + 1 terminating pass with no randoms"
    );
}

#[test]
fn match_templates_variable_capture_alternations_and_errors() {
    let match_src = r#"
        #define CTX_FRAG 1
        #define CTX_CHAT 2
        #define MSG_FRAG 10
        #define MSG_CHAT 20
        #define ST_RAIL  4
        #define ST_DIRECT 8

        CTX_FRAG
        {
            0, " was railed"|" was sniped", " by ", 1, "!"|"" = (MSG_FRAG, $evalint(ST_RAIL|ST_DIRECT));
            0, " chewed on ", 1, "'s rocket" = (MSG_FRAG, 0);
        }

        CTX_CHAT
        {
            0, ": ", 1, " go"|"", " capture the ", 2, " flag" = (MSG_CHAT, 1);
        }
    "#;
    let templates = MatchTemplates::load_from_str("match.c", match_src).expect("parse match.c");
    assert_eq!(templates.len(), 3, "3 match templates loaded");

    // Trailing newline stripped, case-insensitive alternation, optional trailing '!'.
    let m1 = templates
        .match_message("Visor WAS RAILED by Sarge!\n\n", 1)
        .expect("match frag message");
    assert_eq!(m1.match_type, 10, "MSG_FRAG");
    assert_eq!(m1.subtype, 12, "$evalint(4|8) == 12");
    assert_eq!(m1.variable(0), Some("Visor"), "victim variable 0");
    assert_eq!(m1.variable(1), Some("Sarge"), "killer variable 1");
    assert_eq!(m1.variable(2), None, "unset variable 2 returns None");
    assert_eq!(
        bot_match_variable(&m1, 0, 4),
        "Vis",
        "bot_match_variable truncates to size - 1 bytes"
    );

    // Optional empty string before non-empty string keeps last_variable active.
    let m2 = templates
        .find_match("Ranger: Sarge capture the Red flag", 2)
        .expect("match optional empty alternative");
    assert_eq!(m2.variable(0), Some("Ranger"), "speaker");
    assert_eq!(
        m2.variable(1),
        Some("Sarge"),
        "addressee before optional ' go'"
    );
    assert_eq!(m2.variable(2), Some("Red"), "flag color");

    let m2_with_go = templates
        .find_match("Ranger: Sarge go capture the Blue flag", 2)
        .expect("match with ' go' present");
    assert_eq!(m2_with_go.variable(0), Some("Ranger"), "speaker with go");
    assert_eq!(m2_with_go.variable(1), Some("Sarge"), "addressee with go");
    assert_eq!(m2_with_go.variable(2), Some("Blue"), "flag color with go");

    // Wrong context does not match.
    assert!(
        templates
            .find_match("Visor was railed by Sarge!", 2)
            .is_none(),
        "template context filter rejects mismatching context"
    );

    // Direct strings_match test.
    let pieces = vec![
        MatchPiece::Variable(0),
        MatchPiece::String(vec![" fragged ".to_string()]),
        MatchPiece::Variable(7),
    ];
    assert_eq!(pieces[0].piece_type(), MT_VARIABLE, "MT_VARIABLE code");
    assert_eq!(pieces[1].piece_type(), MT_STRING, "MT_STRING code");
    let mut direct = BotMatch::new();
    direct.string = "Sarge fragged Xaero".to_string();
    assert!(
        strings_match(&pieces, &mut direct),
        "direct strings_match succeeds"
    );
    assert_eq!(direct.variable(0), Some("Sarge"), "direct var 0");
    assert_eq!(direct.variable(7), Some("Xaero"), "direct var 7");

    // Error cases: variable >= 8, adjacent variables, optional empty between variables.
    assert!(
        MatchTemplates::load_from_str("bad.c", r#"1 { 8, "x" = (1, 0); }"#).is_err(),
        "variable 8 exceeds MAX_MATCHVARIABLES"
    );
    assert!(
        MatchTemplates::load_from_str("bad.c", "1 { 0, 1 = (1, 0); }").is_err(),
        "adjacent variables must error"
    );
    assert!(
        MatchTemplates::load_from_str("bad.c", r#"1 { 0, "a"|"", 1 = (1, 0); }"#).is_err(),
        "optional empty string between variables counts as adjacent variables"
    );
}

fn synthetic_reply_engine() -> ChatEngine {
    let rchat_src = r#"
        ["hello", "hi", !"bye"] = 4
        {
            "Hello there, ", 7, "!";
        }

        ["hello", &name] = 8
        {
            "Yes ", 7, ", ", 6, " is listening.";
        }

        ["gender", &male] = 6
        {
            "All male here.";
        }

        ["gender", &female] = 6
        {
            "Female warrior reporting.";
        }

        ["gender", &it] = 6
        {
            "I am a machine.";
        }

        [("my ", 0, " hurts"|" hurt")] = 5
        {
            "What is wrong with your ", 0, ", ", 7, "?";
        }

        [<"sarge", "visor">, &"squad"] = 9
        {
            "Squad ready!";
        }
    "#;

    let syn_src = r#"
        16
        {
            [("your", 0), ("my", 0)]
            [("you", 0), ("I", 0)]
        }
    "#;

    let synonyms = match Synonyms::load_from_str("syn.c", syn_src) {
        Ok(syns) => syns,
        Err(err) => panic!("failed to parse synthetic syn.c: {err}"),
    };
    let reply_chats = match ReplyChats::load_from_str("rchat.c", rchat_src) {
        Ok(chats) => chats,
        Err(err) => panic!("failed to parse synthetic rchat.c: {err}"),
    };

    ChatEngine {
        synonyms,
        reply_chats,
        ..ChatEngine::new()
    }
}

#[test]
fn reply_chats_key_flags_and_validation() {
    let engine = synthetic_reply_engine();
    let reply_chats = &engine.reply_chats;
    assert_eq!(reply_chats.len(), 7, "7 reply rules parsed");
    assert_eq!(
        reply_chats.chats[0].keys[2].flags(),
        RCKFL_NOT | RCKFL_STRING,
        "!string flags"
    );
    assert_eq!(
        reply_chats.chats[1].keys[1].flags(),
        RCKFL_AND | RCKFL_NAME,
        "&name flags"
    );
    assert_eq!(
        reply_chats.chats[2].keys[1].flags(),
        RCKFL_AND | RCKFL_GENDERMALE,
        "&male flags"
    );
    assert_eq!(
        reply_chats.chats[3].keys[1].flags(),
        RCKFL_AND | RCKFL_GENDERFEMALE,
        "&female flags"
    );
    assert_eq!(
        reply_chats.chats[4].keys[1].flags(),
        RCKFL_AND | RCKFL_GENDERLESS,
        "&it flags"
    );
    assert_eq!(
        reply_chats.chats[5].keys[0].flags(),
        RCKFL_VARIABLES,
        "(...) flags"
    );
    assert_eq!(
        reply_chats.chats[6].keys[0].flags(),
        RCKFL_BOTNAMES,
        "<...> flags"
    );
    assert_eq!(
        reply_chats.chats[6].keys[0].modifier,
        KeyModifier::Or,
        "botnames key modifier"
    );
    assert!(
        matches!(
            reply_chats.chats[6].keys[0].matcher,
            ReplyKeyMatcher::BotNames(_)
        ),
        "botnames matcher variant"
    );

    let warn_chats = ReplyChats::load_from_str(
        "warn.c",
        r#"
            [&"only_and", !"only_not"] = 1 { "unreachable"; }
            ["hello world", !"world"] = 1 { "conflict"; }
        "#,
    )
    .expect("warnings do not fail parsing");
    assert!(
        !warn_chats.chats[0].validate_key_set().is_empty(),
        "all-prefixed rule emits warning"
    );
    assert!(
        !warn_chats.chats[1].validate_key_set().is_empty(),
        "!word inside positive word emits warning"
    );
}

#[test]
fn reply_chats_priorities_variables_and_botnames() {
    let mut engine = synthetic_reply_engine();
    let mut sarge = BotChatState::new();
    sarge.set_chat_name("Sarge", 1);
    sarge.set_chat_gender(CHAT_GENDERMALE);
    let mut seed = 10;
    let caller_vars = [
        None,
        None,
        None,
        None,
        None,
        None,
        Some("Sarge"),
        Some("Ranger"),
    ];

    assert!(
        !sarge.reply_chat(
            &mut engine,
            "hello and bye",
            ChatContexts::new(0, 16),
            &caller_vars,
            1.0,
            &mut seed,
        ),
        "!bye must block hello rule"
    );

    assert!(
        sarge.reply_chat(
            &mut engine,
            "hello Sarge",
            ChatContexts::new(0, 16),
            &caller_vars,
            2.0,
            &mut seed,
        ),
        "hello Sarge should match"
    );
    assert_eq!(
        sarge.get_chat_message(),
        "Yes Ranger, Sarge is listening.",
        "higher priority &name rule wins and binds vars 6 and 7"
    );

    assert!(
        sarge.reply_chat(
            &mut engine,
            "my own my knee hurt",
            ChatContexts::new(0, 16),
            &caller_vars,
            3.0,
            &mut seed,
        ),
        "variable pattern with alternation matches"
    );
    assert_eq!(
        sarge.get_chat_message(),
        "What is wrong with your own your knee, Ranger?",
        "captured var 0 undergoes CONTEXT_REPLY synonym replacement"
    );

    assert!(
        sarge.reply_chat(
            &mut engine,
            "form squad",
            ChatContexts::new(0, 16),
            &[],
            4.0,
            &mut seed,
        ),
        "botnames + &squad matches Sarge"
    );
    assert_eq!(sarge.get_chat_message(), "Squad ready!", "botnames reply");
}

#[test]
fn reply_chats_gender_filtering() {
    let mut engine = synthetic_reply_engine();
    let mut seed = 10;

    let cases = [
        ("Sarge", 1, CHAT_GENDERMALE, "All male here."),
        ("Hunter", 2, CHAT_GENDERFEMALE, "Female warrior reporting."),
        ("Orbb", 3, CHAT_GENDERLESS, "I am a machine."),
    ];
    for (name, client, gender, expected) in cases {
        let mut bot = BotChatState::new();
        bot.set_chat_name(name, client);
        bot.set_chat_gender(gender);
        assert!(
            bot.reply_chat(
                &mut engine,
                "what gender",
                ChatContexts::default(),
                &[],
                5.0,
                &mut seed,
            ),
            "{name} should match gender rule"
        );
        assert_eq!(bot.get_chat_message(), expected, "{name} reply mismatch");
    }
}

fn synthetic_bot_chat_files() -> [(&'static str, &'static str); 6] {
    [
        (
            "botfiles/teamplay.h",
            r#"
                type "whois"
                {
                    "Who is ", 0, "?";
                }
            "#,
        ),
        (
            "botfiles/bots/testbot_t.c",
            r#"
                chat "other"
                {
                    type "game_enter"
                    {
                        "Wrong bot.";
                    }
                }
                chat "TestBot"
                {
                    #include "teamplay.h"
                    type "game_enter"
                    {
                        "Line one for ", 0, ".";
                        "Line ~two with ", noun, ".";
                        "He/she/it enters ", 4, ".";
                    }
                }
            "#,
        ),
        ("botfiles/rnd.c", r#"noun = { "glory"; }"#),
        ("botfiles/syn.c", r#"1 { [("2", 1), ("two", 1)] }"#),
        ("botfiles/match.c", ""),
        ("botfiles/rchat.c", ""),
    ]
}

#[test]
fn chat_file_loading_includes_and_cooldown_rotation() {
    let files = synthetic_bot_chat_files();
    let mut ai = BotChatAi::setup(map_loader(&files)).expect("setup BotChatAi");
    let handle = ai.alloc_chat_state().expect("allocate chat state 1");
    assert_eq!(handle.raw(), 1, "first handle is 1");

    ai.state_mut(handle)
        .expect("borrow state")
        .load_chat_file("bots/testbot_t.c", "testbot", map_loader(&files))
        .expect("load testbot chat case-insensitively");
    ai.state_mut(handle)
        .expect("borrow state")
        .set_chat_gender(CHAT_GENDERFEMALE);

    assert_eq!(
        ai.state(handle)
            .expect("state")
            .num_initial_chats("game_enter"),
        3,
        "3 game_enter lines"
    );
    assert_eq!(
        ai.state(handle).expect("state").num_initial_chats("whois"),
        1,
        "included teamplay.h whois type loaded"
    );

    let mut seen = HashSet::new();
    for _ in 0..3 {
        let ok = ai
            .initial_chat(
                handle,
                "game_enter",
                1,
                &[Some("Ranger"), None, None, None, Some("q3dm17")],
                10.0,
            )
            .expect("initial_chat call succeeds");
        assert!(ok, "initial_chat produced a line");
        ai.state_mut(handle).expect("state").apply_gender_pronouns();
        let line = ai.state_mut(handle).expect("state").get_chat_message();
        assert!(
            !line.contains('~') && !line.contains(ESCAPE_CHAR),
            "output must have no tildes or escapes: {line:?}"
        );
        seen.insert(line);
    }
    assert_eq!(seen.len(), 3, "all 3 lines visited before any repeat");
    assert!(
        seen.contains("Line one for Ranger."),
        "variable 0 substituted: {seen:?}"
    );
    assert!(
        seen.contains("Line two with glory."),
        "~two protected from synonym '2' and random noun expanded: {seen:?}"
    );
    assert!(
        seen.contains("She enters q3dm17."),
        "female pronoun replaced and variable 4 substituted: {seen:?}"
    );

    let mut local_seed = 7;
    assert!(
        ai.state_mut(handle)
            .expect("state")
            .get_initial_chat("game_enter", 10.0, &mut local_seed)
            .is_some(),
        "LRU fallback returns a line"
    );
    assert!(
        ai.state_mut(handle)
            .expect("state")
            .get_initial_chat(
                "game_enter",
                10.0 + CHATMESSAGE_RECENTTIME + 1.0,
                &mut local_seed,
            )
            .is_some(),
        "line eligible after cooldown"
    );
}

#[test]
fn bot_chat_ai_handle_lifecycle_and_shutdown() {
    let files = synthetic_bot_chat_files();
    let mut ai = BotChatAi::setup(map_loader(&files)).expect("setup BotChatAi");
    let handle = ai.alloc_chat_state().expect("allocate handle 1");
    ai.free_chat_state(handle).expect("free handle 1");
    assert!(
        ai.state(handle).is_err(),
        "freed handle returns InvalidChatState"
    );
    let reused = ai.alloc_chat_state().expect("reallocate slot 1");
    assert_eq!(reused.raw(), 1, "freed slot 1 reused");

    let mut handles = vec![reused];
    for _ in 1..MAX_CLIENTS {
        handles.push(ai.alloc_chat_state().expect("allocate remaining slot"));
    }
    assert!(
        ai.alloc_chat_state().is_none(),
        "allocating beyond MAX_CLIENTS returns None"
    );

    ai.reset();
    ai.shutdown();
    assert!(
        ai.engine.random_strings.is_empty(),
        "shutdown clears engine tables"
    );
}

#[test]
fn chat_expansion_errors_on_unknown_random_and_bad_var() {
    let engine = ChatEngine::new();
    let match_data = BotMatch::new();
    let mut seed = 1;

    let err_random = engine
        .expand_chat_message(
            &format!("{ESCAPE_CHAR}rmissing{ESCAPE_CHAR}"),
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect_err("unknown random must fail");
    assert!(
        matches!(err_random, ChatError::UnknownRandomString { ref name } if name == "missing"),
        "expected UnknownRandomString, got {err_random:?}"
    );

    let err_var = engine
        .expand_chat_message(
            &format!("{ESCAPE_CHAR}v8{ESCAPE_CHAR}"),
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect_err("variable 8 must fail");
    assert!(
        matches!(err_var, ChatError::VariableOutOfRange { variable: 8 }),
        "expected VariableOutOfRange(8), got {err_var:?}"
    );

    let err_esc = engine
        .expand_chat_message(
            &format!("{ESCAPE_CHAR}z"),
            &match_data,
            ChatContexts::default(),
            ChatExpansionMode::Initial,
            &mut seed,
        )
        .expect_err("invalid escape must fail");
    assert!(
        matches!(err_esc, ChatError::InvalidEscape { .. }),
        "expected InvalidEscape, got {err_esc:?}"
    );
}

// =========================================================================
// Asset-gated real Quake III Arena PakSet tests
// =========================================================================

#[test]
fn q3a_real_chat_tables_parse_completely() {
    let Some(pak) = open_q3_paks() else {
        return;
    };

    let engine =
        ChatEngine::setup(pak_loader(&pak)).expect("parse real Q3A syn.c, rnd.c, match.c, rchat.c");

    assert!(
        engine.synonyms.len() > 80,
        "real Q3A syn.c should have >80 synonym lists, got {}",
        engine.synonyms.len()
    );
    assert!(
        engine.random_strings.len() > 100,
        "real Q3A rnd.c should have >100 random string lists, got {}",
        engine.random_strings.len()
    );
    assert!(
        engine.match_templates.len() > 100,
        "real Q3A match.c should have >100 match templates, got {}",
        engine.match_templates.len()
    );
    assert!(
        engine.reply_chats.len() > 400,
        "real Q3A rchat.c should have >400 reply rules, got {}",
        engine.reply_chats.len()
    );

    // Parse real Sarge and Visor chat files (including #include "teamplay.h").
    let sarge_chat = ChatFile::load("bots/sarge_t.c", "sarge", pak_loader(&pak))
        .expect("parse real botfiles/bots/sarge_t.c");
    assert_eq!(sarge_chat.chat_name, "sarge", "sarge chat name");
    assert!(
        sarge_chat.num_initial_chats("game_enter") >= 5,
        "sarge has game_enter lines"
    );
    assert!(
        sarge_chat.num_initial_chats("kill_insult") >= 5,
        "sarge has kill_insult lines"
    );
    assert!(
        sarge_chat.num_initial_chats("death_rail") >= 3,
        "sarge has death_rail lines"
    );
    assert!(
        sarge_chat.num_initial_chats("whois") >= 3,
        "sarge includes teamplay.h whois lines"
    );

    let visor_chat = ChatFile::load("bots/visor_t.c", "visor", pak_loader(&pak))
        .expect("parse real botfiles/bots/visor_t.c");
    assert_eq!(visor_chat.chat_name, "visor", "visor chat name");
    assert!(
        visor_chat.num_initial_chats("game_enter") >= 5,
        "visor has game_enter lines"
    );
    assert!(
        visor_chat.num_initial_chats("level_end_victory") >= 4,
        "visor has level_end_victory lines"
    );
    assert!(
        visor_chat.num_initial_chats("whereareyou") >= 3,
        "visor includes teamplay.h whereareyou lines"
    );

    // Every random keyword referenced in sarge_t.c and visor_t.c must exist in rnd.c.
    let sarge_missing = sarge_chat.check_integrity(&engine.random_strings);
    assert!(
        sarge_missing.is_empty(),
        "sarge_t.c should have no missing random keys: {sarge_missing:?}"
    );
    let visor_missing = visor_chat.check_integrity(&engine.random_strings);
    assert!(
        visor_missing.is_empty(),
        "visor_t.c should have no missing random keys: {visor_missing:?}"
    );
}

#[test]
fn q3a_real_match_templates_misc_ctf_and_chat() {
    let Some(pak) = open_q3_paks() else {
        return;
    };
    let engine = ChatEngine::setup(pak_loader(&pak)).expect("setup real Q3A chat engine");

    let enter = engine
        .match_message("Sarge entered the game\n", MTCONTEXT_MISC)
        .expect("match enter game");
    assert_eq!(enter.match_type, MSG_ENTERGAME, "MSG_ENTERGAME");
    assert_eq!(enter.variable(VAR_NETNAME), Some("Sarge"), "enter netname");

    let leader = engine
        .match_message("Visor is the new team leader", MTCONTEXT_MISC)
        .expect("match new team leader");
    assert_eq!(leader.match_type, MSG_NEWLEADER, "MSG_NEWLEADER");
    assert_eq!(
        leader.variable(VAR_NETNAME),
        Some("Visor"),
        "leader netname"
    );

    let got_flag = engine
        .match_message("Sarge got the Red flag!", MTCONTEXT_CTF)
        .expect("match CTF got flag");
    assert_eq!(got_flag.match_type, MSG_CTF, "MSG_CTF");
    assert_eq!(got_flag.subtype, ST_GOTFLAG, "ST_GOTFLAG");
    assert_eq!(got_flag.variable(VAR_NETNAME), Some("Sarge"), "flag taker");
    assert_eq!(got_flag.variable(VAR_FLAG), Some("Red"), "flag team");

    let cap_flag = engine
        .match_message("Visor captured the Blue flag!", MTCONTEXT_CTF)
        .expect("match CTF captured flag");
    assert_eq!(cap_flag.subtype, ST_CAPTUREDFLAG, "ST_CAPTUREDFLAG");
    assert_eq!(cap_flag.variable(VAR_NETNAME), Some("Visor"), "flag capper");
    assert_eq!(cap_flag.variable(VAR_FLAG), Some("Blue"), "captured flag");

    let ret_flag = engine
        .match_message("Ranger returned the Red flag", MTCONTEXT_CTF)
        .expect("match CTF returned flag without trailing !");
    assert_eq!(ret_flag.subtype, ST_RETURNEDFLAG, "ST_RETURNEDFLAG");
    assert_eq!(
        ret_flag.variable(VAR_NETNAME),
        Some("Ranger"),
        "flag returner"
    );

    let chat_all = engine
        .match_message(
            &format!("Ranger{EC}: you look strange today"),
            MTCONTEXT_REPLYCHAT,
        )
        .expect("match global chat");
    assert_eq!(chat_all.match_type, MSG_CHATALL, "MSG_CHATALL");
    assert_eq!(chat_all.variable(VAR_NETNAME), Some("Ranger"), "speaker");
    assert_eq!(
        chat_all.variable(VAR_MESSAGE),
        Some("you look strange today"),
        "chat body"
    );

    let chat_team = engine
        .match_message(
            &format!("{EC}(Ranger{EC}) (Red Base){EC}: get the blue flag"),
            MTCONTEXT_REPLYCHAT,
        )
        .expect("match team chat");
    assert_eq!(chat_team.match_type, MSG_CHATTEAM, "MSG_CHATTEAM");
    assert_eq!(chat_team.subtype, ST_TEAM, "ST_TEAM");
    assert_eq!(
        chat_team.variable(VAR_PLACE),
        Some(" (Red Base)"),
        "team place"
    );

    let chat_tell = engine
        .match_message(
            &format!("{EC}[Ranger{EC}] (Hall){EC}: watch out"),
            MTCONTEXT_REPLYCHAT,
        )
        .expect("match tell chat");
    assert_eq!(chat_tell.match_type, MSG_CHATTELL, "MSG_CHATTELL");
    assert_eq!(chat_tell.subtype, ST_TEAM, "tell ST_TEAM");
}

#[test]
fn q3a_real_team_commands_and_synonyms() {
    let Some(pak) = open_q3_paks() else {
        return;
    };
    let engine = ChatEngine::setup(pak_loader(&pak)).expect("setup real Q3A chat engine");

    let kill_cmd = engine
        .match_message(
            &format!("{EC}(Ranger{EC}) (Base){EC}: Sarge kill Visor"),
            MTCONTEXT_INITIALTEAMCHAT,
        )
        .expect("match addressed kill command");
    assert_eq!(kill_cmd.match_type, MSG_KILL, "MSG_KILL");
    assert_eq!(kill_cmd.subtype, ST_ADDRESSED, "ST_ADDRESSED");
    assert_eq!(kill_cmd.variable(VAR_NETNAME), Some("Ranger"), "commander");
    assert_eq!(kill_cmd.variable(VAR_ADDRESSEE), Some("Sarge"), "addressee");
    assert_eq!(kill_cmd.variable(VAR_ENEMY), Some("Visor"), "target enemy");

    let flag_cmd = engine
        .match_message(
            &format!("{EC}(Ranger{EC}) {EC}: get the enemy flag"),
            MTCONTEXT_INITIALTEAMCHAT,
        )
        .expect("match get flag command");
    assert_eq!(flag_cmd.match_type, MSG_GETFLAG, "MSG_GETFLAG");

    let suicide_cmd = engine
        .match_message(
            &format!("{EC}(Ranger{EC}) {EC}: Visor suicide"),
            MTCONTEXT_INITIALTEAMCHAT,
        )
        .expect("match suicide command");
    assert_eq!(suicide_cmd.match_type, MSG_SUICIDE, "MSG_SUICIDE");
    assert_eq!(suicide_cmd.subtype, ST_ADDRESSED, "ST_ADDRESSED");

    let mins = engine
        .match_message("5 minutes", MTCONTEXT_TIME)
        .expect("match minutes");
    assert_eq!(mins.match_type, MSG_MINUTES, "MSG_MINUTES");
    assert_eq!(mins.variable(VAR_TIME), Some("5"), "minutes count");

    let secs = engine
        .match_message("30 secs", MTCONTEXT_TIME)
        .expect("match secs");
    assert_eq!(secs.match_type, MSG_SECONDS, "MSG_SECONDS");
    assert_eq!(secs.variable(VAR_TIME), Some("30"), "seconds count");

    let everyone = engine
        .match_message("everyone", MTCONTEXT_ADDRESSEE)
        .expect("match everyone");
    assert_eq!(everyone.match_type, MSG_EVERYONE, "MSG_EVERYONE");

    let multi = engine
        .match_message("Sarge and Visor", MTCONTEXT_ADDRESSEE)
        .expect("match multiple names");
    assert_eq!(multi.match_type, MSG_MULTIPLENAMES, "MSG_MULTIPLENAMES");
    assert_eq!(
        multi.variable(VAR_TEAMMATE),
        Some("Sarge"),
        "first teammate"
    );
    assert_eq!(multi.variable(VAR_MORE), Some("Visor"), "remaining names");

    let mut item_msg = "grab ra and rl near our base".to_string();
    engine.replace_synonyms(&mut item_msg, CONTEXT_NEARBYITEM | CONTEXT_CTFREDTEAM);
    assert_eq!(
        item_msg, "grab Heavy Armor and Rocket Launcher near Red Flag",
        "real Q3A item and CTF synonyms normalize cleanly"
    );

    let mut contraction = "I don't think you're ready".to_string();
    engine.replace_synonyms(&mut contraction, CONTEXT_NORMAL);
    assert_eq!(
        contraction, "I do not think you are ready",
        "real Q3A contractions normalize cleanly"
    );
}

#[test]
fn q3a_real_sarge_and_visor_initial_chats() {
    let Some(pak) = open_q3_paks() else {
        return;
    };
    let engine = ChatEngine::setup(pak_loader(&pak)).expect("setup real Q3A chat engine");

    let mut sarge = BotChatState::new();
    sarge.set_chat_name("Sarge", 1);
    sarge.set_chat_gender(CHAT_GENDERMALE);
    sarge
        .load_chat_file("bots/sarge_t.c", "sarge", pak_loader(&pak))
        .expect("load sarge_t.c");

    let mut visor = BotChatState::new();
    visor.set_chat_name("Visor", 2);
    visor.set_chat_gender(CHAT_GENDERMALE);
    visor
        .load_chat_file("bots/visor_t.c", "visor", pak_loader(&pak))
        .expect("load visor_t.c");

    let mut seed = 1337;
    let sarge_vars = [
        Some("Ranger"),
        Some("Visor"),
        Some("Xaero"),
        Some("Crash"),
        Some("Q3DM17"),
        Some("Railgun"),
    ];
    for chat_type in [
        "game_enter",
        "level_start",
        "kill_insult",
        "kill_rail",
        "death_bfg",
        "death_rail",
        "death_insult",
        "random_misc",
        "whois",
    ] {
        let count = sarge.num_initial_chats(chat_type);
        assert!(count > 0, "Sarge must have chats of type {chat_type}");
        for i in 0..count {
            assert!(
                sarge.initial_chat(
                    &engine,
                    chat_type,
                    CONTEXT_NORMAL | CONTEXT_NAMES,
                    &sarge_vars,
                    100.0,
                    &mut seed,
                ),
                "Sarge initial_chat({chat_type}) #{i} should succeed"
            );
            let cmd = sarge
                .enter_chat(0, CHAT_ALL)
                .expect("Sarge enter_chat produces command");
            assert!(
                !cmd.message.is_empty()
                    && !cmd.message.contains(ESCAPE_CHAR)
                    && !cmd.message.contains('~')
                    && cmd.command.starts_with("say "),
                "Sarge {chat_type} #{i} clean command: {:?}",
                cmd.command
            );
        }
    }

    let visor_count = visor.num_initial_chats("level_end_victory");
    assert!(visor_count > 0, "Visor has level_end_victory chats");
    let visor_vars = [
        Some("Visor"),
        Some("Sarge"),
        Some("Visor"),
        Some("Sarge"),
        Some("Q3DM6"),
    ];
    for i in 0..visor_count {
        assert!(
            visor.initial_chat(
                &engine,
                "level_end_victory",
                CONTEXT_NORMAL,
                &visor_vars,
                200.0,
                &mut seed,
            ),
            "Visor level_end_victory #{i} should succeed"
        );
        let msg = visor.get_chat_message();
        assert!(
            !msg.is_empty() && !msg.contains(ESCAPE_CHAR) && !msg.contains('~'),
            "Visor level_end_victory #{i} clean output: {msg:?}"
        );
    }
}

#[test]
fn q3a_real_console_pipeline_and_sarge_replies() {
    let Some(pak) = open_q3_paks() else {
        return;
    };
    let mut engine = ChatEngine::setup(pak_loader(&pak)).expect("setup real Q3A chat engine");

    let mut sarge = BotChatState::new();
    sarge.set_chat_name("Sarge", 1);
    sarge.set_chat_gender(CHAT_GENDERMALE);
    let mut seed = 1337;

    let console_line = format!("Ranger{EC}:   you look   STRANGE today");
    let cm_handle = sarge
        .queue_console_message(CMS_CHAT, &console_line, 300.0)
        .expect("queue CMS_CHAT");
    let queued = sarge.next_console_message().expect("peek console message");
    assert_eq!(queued.handle, cm_handle, "console handle matches");

    let chat_match = engine
        .find_match(&queued.message, MTCONTEXT_REPLYCHAT)
        .expect("match queued CMS_CHAT");
    let speaker = chat_match
        .variable(VAR_NETNAME)
        .expect("extract speaker")
        .to_string();
    let mut body = chat_match
        .variable(VAR_MESSAGE)
        .expect("extract body")
        .to_string();
    assert_eq!(speaker, "Ranger", "speaker is Ranger");

    unify_white_spaces(&mut body);
    engine.replace_synonyms(&mut body, CONTEXT_NORMAL);
    assert_eq!(body, "you look STRANGE today", "normalized chat body");

    let vars = [
        None,
        None,
        None,
        None,
        None,
        None,
        Some("Sarge"),
        Some(speaker.as_str()),
    ];
    assert!(
        sarge.reply_chat(
            &mut engine,
            &body,
            ChatContexts::new(CONTEXT_NORMAL, CONTEXT_REPLY),
            &vars,
            305.0,
            &mut seed,
        ),
        "Sarge replies to real rchat keyword 'strange'"
    );
    let reply_cmd = sarge.enter_chat(0, CHAT_ALL).expect("Sarge emits reply");
    assert!(
        !reply_cmd.message.is_empty()
            && !reply_cmd.message.contains(ESCAPE_CHAR)
            && !reply_cmd.message.contains('~'),
        "clean authentic Sarge reply: {:?}",
        reply_cmd.message
    );
    assert!(
        sarge.remove_console_message(cm_handle),
        "remove processed console message"
    );
    assert_eq!(sarge.num_console_messages(), 0, "console queue drained");

    for (prompt, label) in [
        ("my shoulder hurts", "variable-capture hurt reply"),
        ("Sarge is a bot", "&name reply"),
    ] {
        assert!(
            sarge.reply_chat(
                &mut engine,
                prompt,
                ChatContexts::new(CONTEXT_NORMAL, CONTEXT_REPLY),
                &vars,
                315.0,
                &mut seed,
            ),
            "Sarge matches real rchat {label}"
        );
        let reply = sarge.get_chat_message();
        assert!(
            !reply.is_empty() && !reply.contains(ESCAPE_CHAR) && !reply.contains('~'),
            "clean {label}: {reply:?}"
        );
    }
}

#[test]
fn q3a_real_gender_differentiated_replies() {
    let Some(pak) = open_q3_paks() else {
        return;
    };
    let mut engine = ChatEngine::setup(pak_loader(&pak)).expect("setup real Q3A chat engine");
    let mut seed = 4242;

    let mut sarge = BotChatState::new();
    sarge.set_chat_name("Sarge", 1);
    sarge.set_chat_gender(CHAT_GENDERMALE);

    let mut hunter = BotChatState::new();
    hunter.set_chat_name("Hunter", 3);
    hunter.set_chat_gender(CHAT_GENDERFEMALE);

    let mut orbb = BotChatState::new();
    orbb.set_chat_name("Orbb", 4);
    orbb.set_chat_gender(CHAT_GENDERLESS);

    for (bot, label) in [
        (&mut sarge, "male"),
        (&mut hunter, "female"),
        (&mut orbb, "it"),
    ] {
        let name = bot.chat_name().to_string();
        let gvars = [
            None,
            None,
            None,
            None,
            None,
            None,
            Some(name.as_str()),
            Some("Ranger"),
        ];
        assert!(
            bot.reply_chat(
                &mut engine,
                "are you male or female",
                ChatContexts::new(CONTEXT_NORMAL, CONTEXT_REPLY),
                &gvars,
                320.0,
                &mut seed,
            ),
            "{label} bot should match real rchat gender rule"
        );
        let reply = bot.get_chat_message();
        assert!(
            !reply.is_empty() && !reply.contains(ESCAPE_CHAR) && !reply.contains('~'),
            "{label} bot produced clean gender reply: {reply:?}"
        );
    }
}

#[test]
fn q3a_real_bot_roster_chat_files_and_nochat_mode() {
    let Some(pak) = open_q3_paks() else {
        return;
    };

    // Verify `nochat` mode skips rchat.c cleanly.
    let nochat_engine =
        ChatEngine::setup_with_files("syn.c", "rnd.c", "match.c", None, pak_loader(&pak))
            .expect("setup ChatEngine without rchat.c");
    assert!(
        nochat_engine.reply_chats.is_empty(),
        "nochat mode loads zero reply chats"
    );
    assert!(
        !nochat_engine.random_strings.is_empty() && !nochat_engine.synonyms.is_empty(),
        "nochat mode still loads syn.c and rnd.c"
    );

    let roster = [
        "anarki", "angel", "biker", "bones", "crash", "doom", "grunt", "hunter", "keel", "klesk",
        "major", "mynx", "orbb", "ranger", "razor", "sarge", "slash", "sorlag", "tankjr", "uriel",
        "visor", "xaero",
    ];
    let mut seed = 9001;
    for bot_name in roster {
        let path = format!("bots/{bot_name}_t.c");
        let mut state = BotChatState::new();
        state.set_chat_name(bot_name, 0);
        state
            .load_chat_file(&path, bot_name, pak_loader(&pak))
            .unwrap_or_else(|err| panic!("failed to load {path} for {bot_name}: {err}"));
        assert!(
            state.num_initial_chats("game_enter") > 0,
            "{bot_name} should define game_enter lines"
        );
        assert!(
            state.initial_chat(
                &nochat_engine,
                "game_enter",
                CONTEXT_NORMAL,
                &[
                    Some(bot_name),
                    Some("Ranger"),
                    Some("Sarge"),
                    Some("Visor"),
                    Some("Q3DM17"),
                ],
                10.0,
                &mut seed,
            ),
            "{bot_name} should construct a game_enter chat"
        );
        let msg = state.get_chat_message();
        assert!(
            !msg.is_empty() && !msg.contains(ESCAPE_CHAR) && !msg.contains('~'),
            "{bot_name} produced clean game_enter chat: {msg:?}"
        );
    }
}
