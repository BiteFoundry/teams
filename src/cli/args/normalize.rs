use std::collections::HashSet;
use std::ffi::{OsStr, OsString};

use super::Cli;

struct HyphenTextSpec {
    options: &'static [&'static str],
    positionals: &'static [usize],
}

fn canonical_hyphen_subcommand(invoked: &str) -> Option<&'static str> {
    match invoked {
        "new-chat" => Some("new-chat"),
        "update-chat" => Some("update-chat"),
        "send" | "msg" => Some("send"),
        "reply" => Some("reply"),
        "send-file" | "file" => Some("send-file"),
        "edit" => Some("edit"),
        "search" => Some("search"),
        _ => None,
    }
}

fn hyphen_text_spec(canonical_subcommand: &str) -> Option<HyphenTextSpec> {
    match canonical_subcommand {
        "new-chat" => Some(HyphenTextSpec {
            options: &["--topic", "--message"],
            positionals: &[],
        }),
        "update-chat" => Some(HyphenTextSpec {
            options: &["--topic"],
            positionals: &[],
        }),
        "send" => Some(HyphenTextSpec {
            options: &["--subject"],
            positionals: &[1],
        }),
        "reply" => Some(HyphenTextSpec {
            options: &[],
            positionals: &[2],
        }),
        "send-file" => Some(HyphenTextSpec {
            options: &["--caption"],
            positionals: &[],
        }),
        "edit" => Some(HyphenTextSpec {
            options: &["--find", "--replace", "--subject"],
            positionals: &[2],
        }),
        "search" => Some(HyphenTextSpec {
            options: &[],
            positionals: &[0],
        }),
        _ => None,
    }
}

fn starts_with_dash(tok: &OsStr) -> bool {
    tok.as_encoded_bytes().starts_with(b"-")
}

fn is_long_flag_token(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("--") else {
        return false;
    };
    let flag_name = rest.split_once('=').map_or(rest, |(name, _)| name);
    !flag_name.is_empty()
        && flag_name.as_bytes()[0].is_ascii_alphanumeric()
        && flag_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_flag_like_token(tok: &OsStr, known_short_flags: &HashSet<char>) -> bool {
    let Some(s) = tok.to_str() else {
        return false;
    };
    if s == "--" {
        return true;
    }
    if is_long_flag_token(s) {
        return true;
    }
    if let Some(rest) = s.strip_prefix('-') {
        return !rest.is_empty() && rest.chars().all(|c| known_short_flags.contains(&c));
    }
    false
}

/// Fast check that avoids building/inspecting the clap `Command` tree for ordinary argv
/// with no candidate hyphen-prefixed free-text value.
pub(in crate::cli) fn has_candidate_hyphen_value(raw: &[OsString]) -> bool {
    if raw.len() < 3 {
        return false;
    }
    let Some(invoked) = raw[1].to_str() else {
        return false;
    };
    if canonical_hyphen_subcommand(invoked).is_none() {
        return false;
    }
    for tok in &raw[2..] {
        if tok.to_str() == Some("--") {
            break;
        }
        if !starts_with_dash(tok) {
            continue;
        }
        let Some(s) = tok.to_str() else {
            return true;
        };
        if !is_long_flag_token(s) && !matches!(s, "-h" | "-V") {
            return true;
        }
    }
    false
}

fn collect_subcommand_flags(canonical: &str) -> Option<(HashSet<String>, HashSet<char>)> {
    let mut root_cmd = <Cli as clap::CommandFactory>::command();
    root_cmd.build();
    let subcmd = root_cmd
        .get_subcommands()
        .find(|sc| sc.get_name() == canonical)?;

    let mut known_long_takes_value: HashSet<String> = HashSet::new();
    let mut known_short_flags: HashSet<char> = HashSet::from(['h', 'V']);
    for arg in subcmd.get_arguments() {
        if arg.is_positional() {
            continue;
        }
        if let Some(short) = arg.get_short() {
            known_short_flags.insert(short);
        }
        if let Some(aliases) = arg.get_all_short_aliases() {
            known_short_flags.extend(aliases);
        }
        if arg.get_action().takes_values() {
            if let Some(long) = arg.get_long() {
                known_long_takes_value.insert(format!("--{long}"));
            }
            if let Some(aliases) = arg.get_all_aliases() {
                for alias in aliases {
                    known_long_takes_value.insert(format!("--{alias}"));
                }
            }
        }
    }
    Some((known_long_takes_value, known_short_flags))
}

/// Normalizes hyphen-prefixed free-text literals (such as `"- list item"` or multiline
/// Markdown lists) for eligible subcommand arguments while preserving known/unknown flags,
/// missing option value errors, `--flag=value`, `--`, and `-h`/`--help`.
/// Returns `None` without building the clap command tree when argv needs no rewriting.
pub(in crate::cli) fn normalize_cli_args(raw: &[OsString]) -> Option<Vec<OsString>> {
    if !has_candidate_hyphen_value(raw) {
        return None;
    }
    let invoked_subcmd = raw[1].to_str()?;
    let canonical = canonical_hyphen_subcommand(invoked_subcmd)?;
    let spec = hyphen_text_spec(canonical)?;
    let (known_long_takes_value, known_short_flags) = collect_subcommand_flags(canonical)?;

    let mut in_place: Vec<OsString> = Vec::with_capacity(raw.len());
    in_place.push(raw[0].clone());
    in_place.push(raw[1].clone());

    let mut opt_tokens: Vec<OsString> = Vec::new();
    let mut pos_tokens: Vec<OsString> = Vec::new();
    let mut rewrote_any_opt = false;
    let mut needs_pos_escape = false;

    let mut i = 2;
    while i < raw.len() {
        let tok = &raw[i];
        if tok.to_str() == Some("--") {
            in_place.extend_from_slice(&raw[i..]);
            pos_tokens.extend_from_slice(&raw[i + 1..]);
            break;
        }

        if let Some(opt_name) = tok.to_str().filter(|s| known_long_takes_value.contains(*s)) {
            let allow_hyphen = spec.options.contains(&opt_name);
            match raw.get(i + 1) {
                Some(next)
                    if allow_hyphen
                        && starts_with_dash(next)
                        && !is_flag_like_token(next, &known_short_flags) =>
                {
                    let mut joined = OsString::with_capacity(opt_name.len() + 1 + next.len());
                    joined.push(opt_name);
                    joined.push("=");
                    joined.push(next);
                    in_place.push(joined.clone());
                    opt_tokens.push(joined);
                    rewrote_any_opt = true;
                    i += 2;
                    continue;
                }
                Some(next) if !starts_with_dash(next) => {
                    in_place.push(tok.clone());
                    in_place.push(next.clone());
                    opt_tokens.push(tok.clone());
                    opt_tokens.push(next.clone());
                    i += 2;
                    continue;
                }
                Some(next) if !allow_hyphen && !is_flag_like_token(next, &known_short_flags) => {
                    in_place.push(tok.clone());
                    in_place.push(next.clone());
                    opt_tokens.push(tok.clone());
                    opt_tokens.push(next.clone());
                    i += 2;
                    continue;
                }
                _ => {
                    in_place.push(tok.clone());
                    opt_tokens.push(tok.clone());
                    i += 1;
                    continue;
                }
            }
        }

        if starts_with_dash(tok) {
            if is_flag_like_token(tok, &known_short_flags) {
                in_place.push(tok.clone());
                opt_tokens.push(tok.clone());
                i += 1;
                continue;
            }
            let pos_idx = pos_tokens.len();
            if spec.positionals.contains(&pos_idx) {
                in_place.push(tok.clone());
                pos_tokens.push(tok.clone());
                if tok.to_str() != Some("-") {
                    needs_pos_escape = true;
                }
            } else {
                in_place.push(tok.clone());
                opt_tokens.push(tok.clone());
            }
            i += 1;
            continue;
        }

        in_place.push(tok.clone());
        pos_tokens.push(tok.clone());
        i += 1;
    }

    if needs_pos_escape {
        let mut out = Vec::with_capacity(2 + opt_tokens.len() + 1 + pos_tokens.len());
        out.push(raw[0].clone());
        out.push(raw[1].clone());
        out.extend(opt_tokens);
        out.push(OsString::from("--"));
        out.extend(pos_tokens);
        Some(out)
    } else if rewrote_any_opt {
        Some(in_place)
    } else {
        None
    }
}
