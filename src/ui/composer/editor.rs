//! External `$EDITOR` launch and command-line parsing.

use std::process::Command;

use super::layout::normalize;

pub fn external_edit(current: &str) -> std::io::Result<String> {
    let path = std::env::temp_dir().join(format!(
        "teams-compose-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    ));

    std::fs::write(&path, current)?;

    let editor = bitefoundry_tui_chrome::resolve_external_editor();
    let (program, args) = resolve_editor_command(&editor);

    let status = Command::new(&program).args(&args).arg(&path).status();

    let contents = std::fs::read_to_string(&path);
    let _ = std::fs::remove_file(&path);

    let _ = status?;
    Ok(normalize(&contents?).trim_end().to_string())
}

pub(super) fn resolve_editor_command(editor: &str) -> (std::path::PathBuf, Vec<String>) {
    let parts = parse_editor_command(editor);
    let raw_program = parts.first().map(String::as_str).unwrap_or("vi");
    let program = crate::config::expand_tilde(raw_program);
    let args = parts.get(1..).unwrap_or(&[]).to_vec();
    (program, args)
}

pub(super) fn parse_editor_command(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;

    for ch in raw.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    in_token = true;
                } else if ch.is_whitespace() {
                    if in_token {
                        args.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                } else {
                    current.push(ch);
                    in_token = true;
                }
            }
        }
    }
    if in_token {
        args.push(current);
    }
    args
}
