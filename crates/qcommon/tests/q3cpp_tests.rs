use ioq3_qcommon::q3cpp::{
    CppConfig, CppError, CppOutput, IncludeKind, IncludeResolver, LineMarkerMode,
    MapIncludeResolver, Preprocessor,
};

fn preprocess_out(config: CppConfig, filename: &str, source: &str) -> CppOutput {
    let cpp = Preprocessor::new(config);
    match cpp.preprocess_str(filename, source) {
        Ok(out) => out,
        Err(err) => panic!("unexpected preprocessing error in `{filename}`: {err}"),
    }
}

fn preprocess_ok(config: CppConfig, filename: &str, source: &str) -> String {
    preprocess_out(config, filename, source).text
}

fn preprocess_with_resolver(
    config: CppConfig,
    filename: &str,
    source: &str,
    resolver: &mut dyn IncludeResolver,
) -> CppOutput {
    let cpp = Preprocessor::new(config);
    match cpp.preprocess(filename, source, resolver) {
        Ok(out) => out,
        Err(err) => panic!("unexpected preprocessing error in `{filename}`: {err}"),
    }
}

fn preprocess_err(config: CppConfig, filename: &str, source: &str) -> CppError {
    let cpp = Preprocessor::new(config);
    match cpp.preprocess_str(filename, source) {
        Ok(out) => panic!(
            "expected preprocessing error for `{filename}`, got ok output:\n{}",
            out.text
        ),
        Err(err) => err,
    }
}

#[test]
fn comment_stripping_and_string_char_literal_preservation() {
    let src = r#"
/* leading block comment */
int a/*mid*/b = 1; // trailing line comment
/* multi-line
   block comment
   ending here */
const char *url = "http://quake3arena.com /* not a comment */ \"escaped\" \\";
char slash = '/';
char quote = '"';
char backslash = '\\';
"#;
    let out = preprocess_ok(CppConfig::new(), "comments.c", src);
    assert_eq!(
        out,
        concat!(
            "int a b = 1;\n",
            "const char *url = \"http://quake3arena.com /* not a comment */ \\\"escaped\\\" \\\\\";\n",
            "char slash = '/';\n",
            "char quote = '\"';\n",
            "char backslash = '\\\\';\n",
        )
    );

    let err = preprocess_err(CppConfig::new(), "bad.c", "int x;\n/* unterminated");
    assert_eq!(err.file, "bad.c");
    assert_eq!(err.line, 2);
    assert!(
        err.message.contains("unterminated block comment"),
        "unexpected error: {err}"
    );
}

#[test]
fn line_splicing_in_code_directives_and_strings() {
    let src = concat!(
        "#define SUM(a, b) \\\n",
        "    ((a) + \\\r\n",
        "     (b))\n",
        "// spliced comment \\\n",
        "still commented out\n",
        "const char *s = \"hello \\\n",
        "world\";\n",
        "int v = SUM(10, 20);\n",
        "int ln = __LINE__;\n",
    );
    let out = preprocess_ok(CppConfig::new(), "splice.c", src);
    assert_eq!(
        out,
        concat!(
            "const char *s = \"hello world\";\n",
            "int v = ((10) + (20));\n",
            "int ln = 9;\n",
        )
    );
}

#[test]
fn object_like_macros_define_and_undef() {
    let src = r"
#define ANSWER 42
#define PAREN_OBJ (1 + 2)
#define EMPTY
#define NEG -1
int a = ANSWER;
int b = PAREN_OBJ;
int c = EMPTY 7;
int d = -NEG;
#undef ANSWER
int e = ANSWER;
";
    let out = preprocess_out(CppConfig::new(), "obj.c", src);
    assert_eq!(
        out.text,
        concat!(
            "int a = 42;\n",
            "int b = (1 + 2);\n",
            "int c = 7;\n",
            "int d = - -1;\n",
            "int e = ANSWER;\n",
        )
    );
    // PAREN_OBJ, EMPTY, NEG remain defined (ANSWER was #undef'd).
    assert_eq!(out.defined_macros, 3);
}

#[test]
fn function_like_macros_nested_multiline_and_variadic() {
    let src = r#"
#define ZERO() 99
#define INC(x) ((x) + 1)
#define ADD(a, b) ((a) + (b))
#define PAIR(a, b) [a][b]
#define LOG(fmt, ...) printf(fmt, __VA_ARGS__)
int z = ZERO();
int n = INC(INC(5));
int p = ADD((1, 2), f(3, 4));
int m = ADD(
    10,
    20
);
int e1 = PAIR(1, );
int e2 = PAIR(, 2);
int bare = INC;
LOG("%d %d", 1, 2);
"#;
    let out = preprocess_ok(CppConfig::new(), "func.c", src);
    assert_eq!(
        out,
        concat!(
            "int z = 99;\n",
            "int n = ((((5) + 1)) + 1);\n",
            "int p = (((1, 2)) + (f(3, 4)));\n",
            "int m = ((10) + (20));\n",
            "int e1 = [1][];\n",
            "int e2 = [][2];\n",
            "int bare = INC;\n",
            "printf(\"%d %d\", 1, 2);\n",
        )
    );
}

#[test]
fn stringizing_operator_and_two_level_idiom() {
    let src = r#"
#define STR_IMPL(x) #x
#define STR(x) STR_IMPL(x)
#define VER 3
const char *a = STR_IMPL(VER);
const char *b = STR(VER);
const char *c = STR_IMPL(hello    world);
const char *d = STR_IMPL("quoted\n");
const char *e = STR_IMPL();
"#;
    let out = preprocess_ok(CppConfig::new(), "str.c", src);
    assert_eq!(
        out,
        concat!(
            "const char *a = \"VER\";\n",
            "const char *b = \"3\";\n",
            "const char *c = \"hello world\";\n",
            "const char *d = \"\\\"quoted\\\\n\\\"\";\n",
            "const char *e = \"\";\n",
        )
    );
}

#[test]
fn token_pasting_operator_and_rescan() {
    let src = r"
#define CAT_IMPL(a, b) a ## b
#define CAT(a, b) CAT_IMPL(a, b)
#define CAT3(a, b, c) a ## b ## c
#define PREFIX q3_
#define q3_init 777
int a = CAT_IMPL(PREFIX, init);
int b = CAT(PREFIX, init);
int c = CAT3(foo, _, bar);
int d = CAT_IMPL(only_left, );
int e = CAT_IMPL(, only_right);
";
    let out = preprocess_ok(CppConfig::new(), "paste.c", src);
    assert_eq!(
        out,
        concat!(
            "int a = PREFIXinit;\n",
            "int b = 777;\n",
            "int c = foo_bar;\n",
            "int d = only_left;\n",
            "int e = only_right;\n",
        )
    );
}

#[test]
fn blue_paint_recursion_guard_and_depth_limit() {
    let src = r"
#define SELF SELF
#define GROW (1 + GROW)
#define MUT_A MUT_B
#define MUT_B MUT_A
#define REC_F(x) REC_F((x) + 1)
#define PING(x) PONG(x)
#define PONG(x) PING(x)
int a = SELF;
int b = GROW;
int c = MUT_A;
int d = REC_F(0);
int e = PING(42);
";
    let out = preprocess_ok(CppConfig::new(), "rec.c", src);
    assert_eq!(
        out,
        concat!(
            "int a = SELF;\n",
            "int b = (1 + GROW);\n",
            "int c = MUT_A;\n",
            "int d = REC_F((0) + 1);\n",
            "int e = PING(42);\n",
        )
    );

    // Non-cyclic chain exceeding configured `max_macro_depth` must return an error.
    let chain = r"
#define M1 M2
#define M2 M3
#define M3 M4
#define M4 M5
#define M5 123
int x = M1;
";
    let err = preprocess_err(CppConfig::new().with_max_macro_depth(3), "depth.c", chain);
    assert!(
        err.message.contains("maximum macro expansion depth"),
        "unexpected error: {err}"
    );
}

#[test]
fn if_expression_precedence_and_all_operators() {
    let src = r"
#if 2 + 3 * 4 == 14
int prec_mul = 1;
#endif
#if (2 + 3) * 4 == 20 && 17 % 5 == 2 && 20 / 3 == 6
int arith = 1;
#endif
#if (1 << 4) == 16 && (32 >> 2) == 8
int shifts = 1;
#endif
#if (0xF0 & 0x3C) == 0x30 && (0x0F | 0x30) == 0x3F && (0xFF ^ 0x0F) == 0xF0
int bitwise = 1;
#endif
#if 1 < 2 && 2 <= 2 && 3 > 2 && 3 >= 3 && 4 != 5 && !(4 == 5)
int rel = 1;
#endif
#if -5 + +8 == 3 && (~0 == -1) && (!0 == 1) && (!42 == 0)
int unary = 1;
#endif
#if (1 ? 10 : 20) == 10 && (0 ? 10 : (1 ? 30 : 40)) == 30
int ternary = 1;
#endif
#if 0 || (0 && 1) || (1 && 1)
int logic = 1;
#endif
";
    let out = preprocess_ok(CppConfig::new(), "expr.c", src);
    assert_eq!(
        out,
        concat!(
            "int prec_mul = 1;\n",
            "int arith = 1;\n",
            "int shifts = 1;\n",
            "int bitwise = 1;\n",
            "int rel = 1;\n",
            "int unary = 1;\n",
            "int ternary = 1;\n",
            "int logic = 1;\n",
        )
    );
}

#[test]
fn if_expression_literals_defined_and_undefined_idents() {
    let src = r"
#define HEX_VAL 0x1A
#define OCT_VAL 0755
#define FLAG
#if HEX_VAL == 26 && OCT_VAL == 493 && 0X10U == 16UL
int bases = 1;
#endif
#if 'A' == 65 && '\n' == 10 && '\x41' == 'A' && '\101' == 'A' && '\0' == 0
int chars = 1;
#endif
#if defined(FLAG) && defined FLAG && !defined(MISSING) && !defined MISSING
int def_ops = 1;
#endif
#if UNDEFINED_SYMBOL == 0 && (UNDEFINED_SYMBOL + 5) == 5
int undef_zero = 1;
#endif
";
    let out = preprocess_ok(CppConfig::new(), "lits.c", src);
    assert_eq!(
        out,
        concat!(
            "int bases = 1;\n",
            "int chars = 1;\n",
            "int def_ops = 1;\n",
            "int undef_zero = 1;\n",
        )
    );

    // Invalid octal digit must fail cleanly.
    let err = preprocess_err(CppConfig::new(), "oct.c", "#if 08\nint x;\n#endif\n");
    assert!(
        err.message.contains("invalid digit"),
        "unexpected error: {err}"
    );
}

#[test]
fn if_expression_short_circuit_div_by_zero_safety() {
    let src = r"
#if 0 && (1 / 0)
int bad1 = 1;
#else
int ok1 = 1;
#endif
#if 1 || (1 / 0)
int ok2 = 1;
#endif
#if (1 ? 7 : (1 / 0)) == 7 && (0 ? (1 % 0) : 9) == 9
int ok3 = 1;
#endif
#if 0 && (1 ? (1 / 0) : (2 / 0))
int bad4 = 1;
#else
int ok4 = 1;
#endif
";
    let out = preprocess_ok(CppConfig::new(), "short.c", src);
    assert_eq!(
        out,
        concat!(
            "int ok1 = 1;\n",
            "int ok2 = 1;\n",
            "int ok3 = 1;\n",
            "int ok4 = 1;\n",
        )
    );

    // Active division by zero must still produce a diagnostic error.
    let err = preprocess_err(
        CppConfig::new(),
        "div0.c",
        "#if 1 && (1 / 0)\nint x;\n#endif\n",
    );
    assert!(
        err.message.contains("division by zero"),
        "unexpected error: {err}"
    );
}

#[test]
fn conditional_chains_ifdef_ifndef_elif_else_nested() {
    let src = r#"
#define MODE 2
#if MODE == 1
int m = 1;
#elif MODE == 2
int m = 2;
#elif 1 / 0
int m = 999;
#else
int m = 0;
#endif

#ifdef MODE
  #ifndef OTHER
    int nested_ok = 1;
  #else
    #error should not run
  #endif
#endif

#if 0
  #include "does_not_exist.h"
  #error dead branch error
  #if 1 / 0
  #elif 1 / 0
  #endif
#endif
"#;
    let out = preprocess_ok(CppConfig::new(), "cond.c", src);
    assert_eq!(out, "int m = 2;\nint nested_ok = 1;\n");

    let e1 = preprocess_err(CppConfig::new(), "c1.c", "#if 1\n#else\n#elif 1\n#endif\n");
    assert!(e1.message.contains("#elif after #else"), "got: {e1}");

    let e2 = preprocess_err(CppConfig::new(), "c2.c", "#if 1\n#else\n#else\n#endif\n");
    assert!(e2.message.contains("duplicate #else"), "got: {e2}");

    let e3 = preprocess_err(CppConfig::new(), "c3.c", "#endif\n");
    assert!(
        e3.message.contains("#endif without matching #if"),
        "got: {e3}"
    );

    let e4 = preprocess_err(CppConfig::new(), "c4.c", "#if 1\nint x;\n");
    assert!(e4.message.contains("unterminated"), "got: {e4}");
}

#[test]
fn include_nested_quoted_and_angled_resolution() {
    let mut resolver = MapIncludeResolver::new()
        .with_system_file("sys/limits.h", "#define SYS_MAX 1024\n")
        .with_file("sub/a.h", "#include \"b.h\"\n#define FROM_A (FROM_B + 1)\n")
        .with_file("sub/b.h", "#define FROM_B 41\n")
        .with_file("dyn.h", "#define DYN_OK 9\n");

    let src = r#"
#include <sys/limits.h>
#include "sub/a.h"
#define DYN_HDR "dyn.h"
#include DYN_HDR
int x = SYS_MAX + FROM_A + DYN_OK;
"#;
    let out = preprocess_with_resolver(CppConfig::new(), "main.c", src, &mut resolver);
    assert_eq!(out.text, "int x = 1024 + (41 + 1) + 9;\n");
    assert_eq!(
        out.included_files,
        vec!["sys/limits.h", "sub/a.h", "sub/b.h", "dyn.h"]
    );

    let cpp = Preprocessor::new(CppConfig::new());
    let err = match cpp.preprocess("main.c", "#include \"missing.h\"\n", &mut resolver) {
        Ok(o) => panic!("expected missing include error, got:\n{}", o.text),
        Err(e) => e,
    };
    assert!(err.message.contains("not found"), "unexpected error: {err}");
}

#[test]
fn include_header_guards_prevent_duplicate_expansion() {
    let mut resolver = MapIncludeResolver::new()
        .with_file(
            "types.h",
            concat!(
                "#ifndef TYPES_H\n",
                "#define TYPES_H\n",
                "typedef int qboolean;\n",
                "#endif\n",
            ),
        )
        .with_file("user.h", "#include \"types.h\"\nint helper(qboolean b);\n");

    let src = concat!(
        "#include \"types.h\"\n",
        "#include \"user.h\"\n",
        "#include \"types.h\"\n",
    );
    let out = preprocess_with_resolver(CppConfig::new(), "game.c", src, &mut resolver);
    assert_eq!(out.text, "typedef int qboolean;\nint helper(qboolean b);\n");
}

#[test]
fn include_cycle_depth_guard() {
    let mut resolver = MapIncludeResolver::new()
        .with_file("a.h", "#include \"b.h\"\n")
        .with_file("b.h", "#include \"a.h\"\n");

    let cpp = Preprocessor::new(CppConfig::new().with_max_include_depth(4));
    let err = match cpp.preprocess("root.c", "#include \"a.h\"\n", &mut resolver) {
        Ok(o) => panic!("expected cycle depth error, got:\n{}", o.text),
        Err(e) => e,
    };
    assert!(
        err.message.contains("nested too deeply"),
        "unexpected error: {err}"
    );
}

#[test]
fn error_directive_and_pragma_passthrough() {
    let src = r"
#pragma once
#pragma warning(disable: 4996)
#if 0
#pragma skipped_pragma
#error dead error must not fire
#endif
int ok = 1;
";
    let out = preprocess_ok(CppConfig::new(), "prag.c", src);
    assert_eq!(
        out,
        concat!(
            "#pragma once\n",
            "#pragma warning(disable: 4996)\n",
            "int ok = 1;\n",
        )
    );

    let err = preprocess_err(
        CppConfig::new(),
        "fail.c",
        "int a = 1;\nint b = 2;\n#error unsupported platform\n",
    );
    assert_eq!(err.file, "fail.c");
    assert_eq!(err.line, 3);
    assert!(
        err.message.contains("unsupported platform"),
        "unexpected error: {err}"
    );
}

#[test]
fn builtin_macros_line_file_q3_vm_and_line_markers() {
    let mut resolver = MapIncludeResolver::new().with_file(
        "inc.h",
        "const char *hfile = __FILE__;\nint hline = __LINE__;\n",
    );

    let src = concat!(
        "#ifdef __Q3_VM__\n",
        "int vm = __Q3_VM__;\n",
        "#endif\n",
        "#include \"inc.h\"\n",
        "#line 200 \"generated.c\"\n",
        "const char *f = __FILE__;\n",
        "int l = __LINE__;\n",
    );

    let out = preprocess_with_resolver(
        CppConfig::new()
            .with_q3_vm()
            .with_line_markers(LineMarkerMode::Emit),
        "root.c",
        src,
        &mut resolver,
    );
    assert_eq!(
        out.text,
        concat!(
            "#line 1 \"root.c\"\n",
            "int vm = 1;\n",
            "#line 1 \"inc.h\"\n",
            "const char *hfile = \"inc.h\";\n",
            "int hline = 2;\n",
            "#line 5 \"root.c\"\n",
            "#line 200 \"generated.c\"\n",
            "const char *f = \"generated.c\";\n",
            "int l = 201;\n",
        )
    );

    // Without `with_q3_vm()`, `__Q3_VM__` is undefined.
    let no_vm = preprocess_ok(
        CppConfig::new(),
        "native.c",
        "#ifdef __Q3_VM__\nint vm = 1;\n#else\nint vm = 0;\n#endif\n",
    );
    assert_eq!(no_vm, "int vm = 0;\n");
}

#[test]
fn preprocess_real_q3a_bg_public_style_header() {
    let mut resolver = MapIncludeResolver::new().with_file(
        "q_shared.h",
        r#"
#ifndef Q_SHARED_H
#define Q_SHARED_H
#define BASEGAME "baseq3"
#define VectorCopy(a, b) ((b)[0]=(a)[0],(b)[1]=(a)[1],(b)[2]=(a)[2])
#define VectorMA(v, s, b, o) ((o)[0]=(v)[0]+(b)[0]*(s),(o)[1]=(v)[1]+(b)[1]*(s),(o)[2]=(v)[2]+(b)[2]*(s))
#ifdef __Q3_VM__
typedef int qhandle_t;
#else
typedef long qhandle_t;
#endif
#endif
"#,
    );

    let bg_public = r#"
/*
===========================================================================
Copyright (C) 1999-2005 Id Software, Inc.
bg_public.h -- definitions shared by game and cgame
===========================================================================
*/
#include "q_shared.h"

#define GAME_VERSION        BASEGAME "-1"
#define DEFAULT_GRAVITY     800
#define GIB_HEALTH          -40
#define RANK_TIED_FLAG      0x4000
#define MAX_ITEMS           256
#define PMF_DUCKED          (1 << 0)
#define PMF_JUMP_HELD       (1 << 1)

#if GIB_HEALTH < 0 && (RANK_TIED_FLAG & 0x4000)
const char *gameVersion = GAME_VERSION;
enum {
    GRAV = DEFAULT_GRAVITY,
    ITEMS = MAX_ITEMS,
    FLAGS = PMF_DUCKED | PMF_JUMP_HELD
};
#endif

void move_vec(float *a, float *b, float *out) {
    VectorCopy(a, b);
    VectorMA(a, 0.5f, b, out);
}
"#;

    let out = preprocess_with_resolver(
        CppConfig::new().with_q3_vm(),
        "bg_public.h",
        bg_public,
        &mut resolver,
    );
    assert!(
        out.text.contains("typedef int qhandle_t;"),
        "expected QVM typedef, got:\n{}",
        out.text
    );
    assert!(
        out.text
            .contains("const char *gameVersion = \"baseq3\" \"-1\";"),
        "expected GAME_VERSION expansion, got:\n{}",
        out.text
    );
    assert!(
        out.text.contains("GRAV = 800,"),
        "expected DEFAULT_GRAVITY expansion, got:\n{}",
        out.text
    );
    assert!(
        out.text.contains("FLAGS = (1 << 0) | (1 << 1)"),
        "expected PMF flags expansion, got:\n{}",
        out.text
    );
    assert!(
        out.text
            .contains("((b)[0]=(a)[0],(b)[1]=(a)[1],(b)[2]=(a)[2]);"),
        "expected VectorCopy expansion, got:\n{}",
        out.text
    );
    assert_eq!(out.included_files, vec!["q_shared.h"]);
}

#[test]
fn error_diagnostics_display_and_custom_resolver() {
    struct CustomResolver;
    impl IncludeResolver for CustomResolver {
        fn resolve(
            &mut self,
            path: &str,
            kind: IncludeKind,
            current_file: &str,
        ) -> Option<(String, String)> {
            if path == "virtual.h" && kind == IncludeKind::Angled && current_file == "entry.c" {
                Some(("virtual.h".to_owned(), "#define VIRTUAL_OK 1\n".to_owned()))
            } else {
                None
            }
        }
    }

    let mut resolver = CustomResolver;
    let out = preprocess_with_resolver(
        CppConfig::new(),
        "entry.c",
        "#include <virtual.h>\nint v = VIRTUAL_OK;\n",
        &mut resolver,
    );
    assert_eq!(out.text, "int v = 1;\n");

    // Verify Display and std::error::Error on CppError.
    let arity_err = preprocess_err(
        CppConfig::new(),
        "arity.c",
        "#define F(a, b) ((a) + (b))\nint x = F(1);\n",
    );
    let formatted = format!("{arity_err}");
    assert!(
        formatted.starts_with("arity.c:2:"),
        "expected file:line prefix, got: {formatted}"
    );
    let err_ref: &dyn std::error::Error = &arity_err;
    assert!(
        err_ref.to_string().contains("expects 2 argument(s), got 1"),
        "unexpected error trait display: {err_ref}"
    );

    let border_err = preprocess_err(CppConfig::new(), "paste.c", "#define BAD ## x\n");
    assert!(
        border_err.message.contains("##"),
        "unexpected error: {border_err}"
    );

    let sharp_err = preprocess_err(CppConfig::new(), "sharp.c", "#define BAD(a) #not_a_param\n");
    assert!(
        sharp_err
            .message
            .contains("not followed by a macro parameter"),
        "unexpected error: {sharp_err}"
    );
}
