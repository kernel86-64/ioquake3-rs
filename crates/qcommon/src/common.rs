//! Pure helpers ported from `code/qcommon/common.c`.

/// Maximum number of lines parsed from the command line (`MAX_CONSOLE_LINES`).
pub const MAX_CONSOLE_LINES: usize = 32;

/// Break a command line into console lines on `+` outside double quotes or on
/// line separators, mirroring `Com_ParseCommandLine`.
///
/// The returned lines retain quotes and trailing spaces exactly like the C
/// buffer pointers; at most [`MAX_CONSOLE_LINES`] entries are kept.
#[must_use]
pub fn parse_command_line(command_line: &[u8]) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    let mut start = 0_usize;
    let mut in_quotes = false;
    for (index, &byte) in command_line.iter().enumerate() {
        if byte == b'"' {
            in_quotes = !in_quotes;
        }
        if ((byte == b'+' && !in_quotes) || byte == b'\n' || byte == b'\r')
            && lines.len() < MAX_CONSOLE_LINES
        {
            lines.push(command_line[start..index].to_vec());
            start = index + 1;
            if lines.len() == MAX_CONSOLE_LINES {
                return lines;
            }
        }
    }
    if lines.len() < MAX_CONSOLE_LINES {
        lines.push(command_line[start..].to_vec());
    }
    lines
}

/// `Info_Print`: format an info string as padded `key value` lines.
#[must_use]
pub fn info_print(info: &[u8]) -> String {
    let mut output = String::new();
    let mut pos = 0_usize;
    if info.first().copied() == Some(b'\\') {
        pos = 1;
    }
    while pos < info.len() {
        let key_start = pos;
        while pos < info.len() && info[pos] != b'\\' {
            pos += 1;
        }
        let key = &info[key_start..pos];
        let mut key_column = key.to_vec();
        if key_column.len() < 20 {
            key_column.resize(20, b' ');
        }
        output.push_str(&String::from_utf8_lossy(&key_column));
        output.push(' ');
        if pos >= info.len() {
            output.push_str("MISSING VALUE\n");
            return output;
        }
        pos += 1;
        let value_start = pos;
        while pos < info.len() && info[pos] != b'\\' {
            pos += 1;
        }
        output.push_str(&String::from_utf8_lossy(&info[value_start..pos]));
        output.push('\n');
        if pos < info.len() {
            pos += 1;
        }
    }
    output
}

/// Inputs controlling `Com_ModifyMsec`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ModifyMsecParams {
    /// `com_fixedtime->integer`.
    pub fixed_time: i32,
    /// `com_timescale->value`.
    pub timescale: f32,
    /// `com_cameraMode->integer`.
    pub camera_mode: i32,
    /// `com_dedicated->integer`.
    pub dedicated: i32,
    /// `com_sv_running->integer`.
    pub sv_running: i32,
}

/// Result of `Com_ModifyMsec` plus the optional hitch warning message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModifyMsecResult {
    /// Clamped frame time in milliseconds.
    pub msec: i32,
    /// Hitch warning emitted by a dedicated server for long frames.
    pub hitch_warning: Option<String>,
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "C assigns int msec *= float timescale with truncation toward zero"
)]
fn scale_msec(msec: i32, timescale: f32) -> i32 {
    (msec as f32 * timescale) as i32
}

#[must_use]
pub fn modify_msec(msec: i32, params: ModifyMsecParams) -> ModifyMsecResult {
    let mut msec = msec;
    if params.fixed_time != 0 {
        msec = params.fixed_time;
    } else if params.timescale != 0.0 || params.camera_mode != 0 {
        msec = scale_msec(msec, params.timescale);
    }
    if msec < 1 && params.timescale != 0.0 {
        msec = 1;
    }
    let mut hitch_warning = None;
    let clamp_time = if params.dedicated != 0 {
        if params.sv_running != 0 && msec > 500 {
            hitch_warning = Some(format!("Hitch warning: {msec} msec frame time\n"));
        }
        5000
    } else if params.sv_running == 0 {
        5000
    } else {
        200
    };
    if msec > clamp_time {
        msec = clamp_time;
    }
    ModifyMsecResult {
        msec,
        hitch_warning,
    }
}

/// `Com_TimeVal`: sleep time needed to reach `min_msec` since `frame_time`.
#[must_use]
pub fn time_val(now_ms: i32, frame_time: i32, min_msec: i32) -> i32 {
    let time = now_ms.wrapping_sub(frame_time);
    if time >= min_msec {
        0
    } else {
        min_msec.saturating_sub(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_splits_on_plus_outside_quotes() {
        let lines = parse_command_line(b"+set name \"a + b\" +map q3dm1");
        assert_eq!(
            lines,
            vec![
                Vec::<u8>::new(),
                b"set name \"a + b\" ".to_vec(),
                b"map q3dm1".to_vec()
            ]
        );
        let multiline = parse_command_line(b"echo one\necho two\necho three");
        assert_eq!(
            multiline,
            vec![
                b"echo one".to_vec(),
                b"echo two".to_vec(),
                b"echo three".to_vec()
            ]
        );
    }

    #[test]
    fn info_print_pads_keys_and_reports_missing_values() {
        assert_eq!(
            info_print(b"\\sv_maxclients\\16\\g_gametype\\0"),
            "sv_maxclients        16\ng_gametype           0\n"
        );
        assert_eq!(
            info_print(b"\\key"),
            format!("{:<20} MISSING VALUE\n", "key")
        );
        assert_eq!(
            info_print(b"\\long_key_over_twenty_chars\\value"),
            "long_key_over_twenty_chars value\n"
        );
    }

    #[test]
    fn modify_msec_matches_c_scaling_and_clamps() {
        let defaults = ModifyMsecParams::default();
        let result = modify_msec(16, defaults);
        assert_eq!(result.msec, 16);
        assert_eq!(result.hitch_warning, None);

        let fixed = ModifyMsecParams {
            fixed_time: 42,
            ..defaults
        };
        assert_eq!(modify_msec(16, fixed).msec, 42);

        let scaled = ModifyMsecParams {
            timescale: 0.5,
            ..defaults
        };
        assert_eq!(modify_msec(25, scaled).msec, 12);

        let tiny = ModifyMsecParams {
            timescale: 0.1,
            ..defaults
        };
        assert_eq!(modify_msec(0, tiny).msec, 1);

        let single_player = ModifyMsecParams {
            sv_running: 1,
            ..defaults
        };
        assert_eq!(modify_msec(1000, single_player).msec, 200);

        let dedicated = ModifyMsecParams {
            dedicated: 1,
            sv_running: 1,
            ..defaults
        };
        let result = modify_msec(1000, dedicated);
        assert_eq!(result.msec, 1000);
        assert_eq!(
            result.hitch_warning.as_deref(),
            Some("Hitch warning: 1000 msec frame time\n")
        );
        let clamped = modify_msec(9000, dedicated);
        assert_eq!(clamped.msec, 5000);
    }

    #[test]
    fn time_val_computes_remaining_sleep() {
        assert_eq!(time_val(1000, 900, 50), 0);
        assert_eq!(time_val(1000, 980, 50), 30);
    }
}
