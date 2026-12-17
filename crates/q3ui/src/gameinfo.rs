//! Port of `code/q3_ui/ui_gameinfo.c` arena/bot info parsing.

#[must_use]
pub fn parser_ready() -> bool {
    let _parser = ioq3_qcommon::q_shared::Parser::new();
    true
}
