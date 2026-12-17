//! Port of `Com_StringContains`, `Com_Filter` and `Com_FilterPath` from
//! `code/qcommon/common.c`.
#![expect(
    clippy::fn_params_excessive_bools,
    reason = "public API mirrors the C casesensitive boolean parameter"
)]

use crate::files::convert_path;

/// `MAX_QPATH` used by `Com_FilterPath`.
pub const MAX_QPATH: usize = 64;

fn c_bytes(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(nul) => &s[..nul],
        None => s,
    }
}

fn upper(byte: u8) -> u8 {
    byte.to_ascii_uppercase()
}

fn eq(a: u8, b: u8, casesensitive: bool) -> bool {
    if casesensitive {
        a == b
    } else {
        upper(a) == upper(b)
    }
}

/// `Com_StringContains`; returns the byte offset of the match, if any.
#[must_use]
pub fn string_contains(str1: &[u8], str2: &[u8], casesensitive: bool) -> Option<usize> {
    let haystack = c_bytes(str1);
    let needle = c_bytes(str2);
    if needle.len() > haystack.len() {
        return None;
    }
    let last = haystack.len() - needle.len();
    for i in 0..=last {
        if (0..needle.len()).all(|j| eq(haystack[i + j], needle[j], casesensitive)) {
            return Some(i);
        }
    }
    None
}

/// `Com_Filter` wildcard matcher (`*`, `?`, `[abc]`, `[a-z]`, `[[` escapes).
#[must_use]
pub fn com_filter(filter: &[u8], name: &[u8], casesensitive: bool) -> bool {
    let filter = c_bytes(filter);
    let name = c_bytes(name);
    let mut fi = 0_usize;
    let mut ni = 0_usize;
    loop {
        let f = filter.get(fi).copied().unwrap_or(0);
        if f == 0 {
            return true;
        }
        if f == b'*' {
            fi += 1;
            let mut buf = Vec::new();
            while fi < filter.len() {
                let ch = filter[fi];
                if ch == b'*' || ch == b'?' || ch == b'[' {
                    break;
                }
                buf.push(ch);
                fi += 1;
            }
            if !buf.is_empty() {
                let rest = &name[ni.min(name.len())..];
                let Some(offset) = string_contains(rest, &buf, casesensitive) else {
                    return false;
                };
                ni = ni.saturating_add(offset).saturating_add(buf.len());
            }
        } else if f == b'?' {
            fi += 1;
            ni += 1;
        } else if f == b'[' && filter.get(fi + 1) == Some(&b'[') {
            fi += 1;
        } else if f == b'[' {
            fi += 1;
            let name_ch = name.get(ni).copied().unwrap_or(0);
            let mut found = false;
            while fi < filter.len() && filter[fi] != 0 && !found {
                let ch = filter[fi];
                if ch == b']' && filter.get(fi + 1) != Some(&b']') {
                    break;
                }
                let next = filter.get(fi + 1).copied().unwrap_or(0);
                let after = filter.get(fi + 2).copied().unwrap_or(0);
                if next == b'-'
                    && after != 0
                    && (after != b']' || filter.get(fi + 3) == Some(&b']'))
                {
                    if casesensitive {
                        found = name_ch >= ch && name_ch <= after;
                    } else {
                        found = upper(name_ch) >= upper(ch) && upper(name_ch) <= upper(after);
                    }
                    fi += 3;
                } else {
                    found = eq(ch, name_ch, casesensitive);
                    fi += 1;
                }
            }
            if !found {
                return false;
            }
            while fi < filter.len() && filter[fi] != 0 {
                if filter[fi] == b']' && filter.get(fi + 1) != Some(&b']') {
                    break;
                }
                fi += 1;
            }
            fi += 1;
            ni += 1;
        } else {
            let name_ch = name.get(ni).copied().unwrap_or(0);
            if !eq(f, name_ch, casesensitive) {
                return false;
            }
            fi += 1;
            ni += 1;
        }
    }
}

/// `Com_FilterPath`: normalize path separators/truncate to `MAX_QPATH-1` and filter.
#[must_use]
pub fn com_filter_path(filter: &[u8], name: &[u8], casesensitive: bool) -> bool {
    let mut nf = filter.to_vec();
    let mut nn = name.to_vec();
    convert_path(&mut nf);
    convert_path(&mut nn);
    let nf = &nf[..nf.len().min(MAX_QPATH - 1)];
    let nn = &nn[..nn.len().min(MAX_QPATH - 1)];
    com_filter(nf, nn, casesensitive)
}
