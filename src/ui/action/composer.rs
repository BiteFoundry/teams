//! Composer editing, selection, mentions, external editor, and clipboard actions.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::models::ConversationTarget;

use super::super::app::{AppState, Focus, UiMsg, UiState};
use super::super::composer;
use super::super::toast::ToastKind;
use super::{dispatch, navigation, Action};

pub(super) fn try_dispatch(
    action: Action,
    app: &mut AppState,
    ui: &mut UiState,
) -> Result<bool, Action> {
    match action {
        Action::OpenComposer => {
            ui.composer.subject_focused = false;
            ui.set_focus(Focus::Composer);
        }
        Action::ToggleSubject => {
            let is_channel = app
                .active_target
                .as_ref()
                .is_some_and(ConversationTarget::is_channel);
            if !is_channel || ui.composer_target_thread {
                ui.info("Subject is only available for channel root posts");
            } else {
                ui.show_subject = !ui.show_subject;
                ui.composer.subject_focused = ui.show_subject;
                if ui.show_subject {
                    ui.set_focus(Focus::Composer);
                }
            }
        }
        Action::FocusSubject => {
            ui.show_subject = true;
            ui.composer.subject_focused = true;
            ui.set_focus(Focus::Composer);
        }
        Action::SendMessage => {
            app.send_composer(ui);
        }
        Action::InsertNewline => {
            if ui.composer.subject_focused {
                ui.composer.subject_focused = false;
            } else {
                ui.composer.insert_char('\n');
                ui.composer.reference_mentions(&app.members);
            }
        }
        Action::Backspace => {
            ui.composer.backspace();
            ui.composer.reference_mentions(&app.members);
        }
        Action::DeleteWordBackward => {
            ui.composer.delete_word_backward();
            ui.composer.reference_mentions(&app.members);
        }
        Action::DeleteForward => {
            ui.composer.delete_forward();
            ui.composer.reference_mentions(&app.members);
        }
        Action::Input(ch) => {
            if !matches!(ui.focus(), Focus::Composer) {
                ui.set_focus(Focus::Composer);
            }
            ui.composer.insert_char(ch);
            ui.composer.reference_mentions(&app.members);
        }
        Action::Paste(text) => {
            if !matches!(ui.focus(), Focus::Composer) {
                ui.set_focus(Focus::Composer);
            }
            ui.composer.insert_str(&text);
            ui.composer.reference_mentions(&app.members);
        }
        Action::ClearComposer => {
            app.clear_current_draft(ui);
        }
        Action::ClearPendingImages => {
            ui.composer.clear_pending_images();
            ui.info("Cleared pending inline images");
        }
        Action::Tab => {
            if ui.composer.subject_focused {
                ui.composer.subject_focused = false;
            } else {
                ui.composer.insert_str("    ");
            }
        }
        Action::ComposerEscape => {
            if ui.composer.mention_active() {
                ui.composer.close_mentions();
            } else if ui.composer.reply().is_some() {
                ui.composer.clear_reply();
            } else if ui.composer.subject_focused {
                ui.composer.subject_focused = false;
            } else {
                ui.toggle_composer_focus(false);
            }
        }
        Action::CursorLeft => ui.composer.move_left(false),
        Action::CursorRight => ui.composer.move_right(false),
        Action::CursorUp => {
            if ui.focus() == Focus::Composer
                && !ui.composer.popup.is_open()
                && !ui.composer.subject_focused
                && ui.composer.has_no_text()
            {
                navigation::scroll_active_stream_from_composer(app, ui, -3);
            } else {
                ui.composer.move_up(false);
            }
        }
        Action::CursorDown => {
            if ui.focus() == Focus::Composer
                && !ui.composer.popup.is_open()
                && !ui.composer.subject_focused
                && ui.composer.has_no_text()
            {
                navigation::scroll_active_stream_from_composer(app, ui, 3);
            } else {
                ui.composer.move_down(false);
            }
        }
        Action::CursorHome => ui.composer.move_home(false),
        Action::CursorEnd => ui.composer.move_end(false),
        Action::CursorDocStart => ui.composer.move_doc_start(false),
        Action::CursorDocEnd => ui.composer.move_doc_end(false),
        Action::SelectLeft => ui.composer.move_left(true),
        Action::SelectRight => ui.composer.move_right(true),
        Action::SelectUp => ui.composer.move_up(true),
        Action::SelectDown => ui.composer.move_down(true),
        Action::SelectHome => ui.composer.move_home(true),
        Action::SelectEnd => ui.composer.move_end(true),
        Action::SelectDocStart => ui.composer.move_doc_start(true),
        Action::SelectDocEnd => ui.composer.move_doc_end(true),
        Action::SelectAll => ui.composer.select_all(),
        Action::Copy => {
            if matches!(ui.focus(), Focus::Composer) {
                let text = ui
                    .composer
                    .selected_text()
                    .unwrap_or_else(|| ui.composer.text())
                    .to_string();
                copy_to_clipboard(&text, ui);
            } else {
                let _ = dispatch(Action::CopySelectedMessage, app, ui);
            }
        }
        Action::Cut => {
            if let Some(sel) = ui.composer.selected_text().map(str::to_string) {
                ui.composer.delete_selection();
                copy_to_clipboard(&sel, ui);
            }
        }
        Action::PasteClipboard => {
            paste_clipboard(app, ui);
        }
        Action::Undo => {
            ui.composer.undo();
        }
        Action::Redo => {
            ui.composer.redo();
        }
        Action::AcceptMention => {
            ui.composer.accept_mention();
        }
        Action::SelectMention(index) => {
            if ui.composer.mention_active() && index < ui.composer.popup.candidates.len() {
                ui.composer.popup.selected = index;
                ui.composer.accept_mention();
                ui.set_focus(Focus::Composer);
            }
        }
        Action::OpenExternalEditor => {
            ui.set_focus(Focus::Composer);
            ui.editor_requested = true;
        }
        other => return Err(other),
    }

    Ok(false)
}

pub(super) fn copy_to_clipboard(text: &str, ui: &mut UiState) {
    let mut last_err: Option<String> = None;
    #[allow(unused_mut)]
    let mut native_ok = match with_clipboard(|cb| cb.set_text(text.to_string())) {
        Ok(()) => true,
        Err(err) => {
            last_err = Some(err.to_string());
            false
        }
    };

    #[cfg(target_os = "linux")]
    if !native_ok {
        native_ok = linux_cli_copy_clipboard(text);
    }

    let is_ssh = has_nonempty_env("SSH_TTY") || has_nonempty_env("SSH_CONNECTION");
    let osc_ok = if !native_ok || is_ssh {
        emit_osc52(text)
    } else {
        false
    };

    if native_ok {
        ui.info("Copied to clipboard");
    } else if osc_ok {
        ui.info("Copied to clipboard (OSC 52)");
    } else if let Some(err) = last_err {
        ui.info(format!("Clipboard copy failed: {err}"));
    } else {
        ui.info("Clipboard copy failed: no clipboard backend available");
    }
}

/// Copies drag-selected text to both the system clipboard (`arboard`) and OSC 52
/// (via `bitefoundry_tui_mouse::encode_osc52` / `encode_osc52_tmux`), then shows
/// a `"Copied selection (N chars)"` toast.
pub(super) fn copy_selection_to_clipboard(text: &str, ui: &mut UiState) {
    if text.is_empty() {
        return;
    }
    let _ = with_clipboard(|cb| cb.set_text(text.to_string()));
    #[cfg(target_os = "linux")]
    {
        let _ = linux_cli_copy_clipboard(text);
    }
    let seq = if has_nonempty_env("TMUX") {
        bitefoundry_tui_mouse::encode_osc52_tmux(text)
    } else {
        bitefoundry_tui_mouse::encode_osc52(text)
    };
    #[cfg(not(test))]
    {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
    #[cfg(test)]
    let _ = seq;
    let chars = text.chars().count();
    ui.info(format!("Copied selection ({chars} chars)"));
}

fn paste_text_into_ui(text: String, app: &mut AppState, ui: &mut UiState) {
    if !ui.overlays.is_empty() {
        dispatch(Action::Paste(text), app, ui);
        return;
    }
    if !matches!(ui.focus(), Focus::Composer) {
        ui.set_focus(Focus::Composer);
    }
    ui.composer.insert_str(&text);
    ui.composer.reference_mentions(&app.members);
}

pub(crate) fn save_pasted_png_in_dir(
    dir: &Path,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    unix_ms: u128,
) -> Result<(PathBuf, Vec<u8>), String> {
    let png_bytes = composer::encode_rgba_to_png(width, height, rgba)?;
    let file_name = format!("teams-pasted-{unix_ms}.png");
    let path = dir.join(&file_name);
    std::fs::write(&path, &png_bytes)
        .map_err(|err| format!("Failed to write {}: {err}", path.display()))?;
    Ok((path, png_bytes))
}

fn current_unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn paste_clipboard(app: &mut AppState, ui: &mut UiState) {
    let in_overlay = !ui.overlays.is_empty();
    let mut arboard_opened = false;

    // In the composer, check clipboard image data first so pasted screenshots/images always attach cleanly.
    if !in_overlay {
        let img_res = with_clipboard(|cb| {
            arboard_opened = true;
            cb.get_image()
        });
        if let Ok(img) = img_res {
            let width = img.width as u32;
            let height = img.height as u32;
            let rgba = img.bytes.into_owned();
            let unix_ms = current_unix_ms();
            let temp_dir = std::env::temp_dir();
            if tokio::runtime::Handle::try_current().is_ok() {
                let task_label = format!("Paste image ({width}x{height})");
                ui.tasks.begin(task_label.clone());
                ui.set_focus(Focus::Composer);
                ui.info(format!("Encoding clipboard image ({width}x{height})…"));
                app.clipboard_paste_seq = app.clipboard_paste_seq.wrapping_add(1);
                let req_seq = app.clipboard_paste_seq;
                let paste_conv_key = app.active_conv_key.clone();
                let paste_target_thread = ui.composer_target_thread;
                let paste_bg_rgb = AppState::inline_image_bg(&ui.theme);
                let paste_cell_px = ui.graphics_caps.cell_px;
                let tx = app.ui_tx.clone();
                tokio::task::spawn_blocking(move || {
                    match save_pasted_png_in_dir(&temp_dir, width, height, rgba, unix_ms) {
                        Ok((saved_path, png_bytes)) => {
                            let file_name = saved_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("teams-pasted.png")
                                .to_string();
                            let preview =
                                crate::img_preview::decode_and_render_halfblocks_with_cell_px(
                                    &png_bytes,
                                    crate::img_preview::FitBox::fixed(24, 5),
                                    paste_bg_rgb,
                                    paste_cell_px,
                                )
                                .ok();
                            let toast_msg = format!(
                                "Attached clipboard image: {} ({width}x{height})",
                                saved_path.display()
                            );
                            let _ = tx.send(UiMsg::ClipboardImageEncoded {
                                req_seq,
                                conv_key: paste_conv_key,
                                composer_target_thread: paste_target_thread,
                                width,
                                height,
                                file_name,
                                png_bytes,
                                preview,
                            });
                            let _ = tx.send(UiMsg::TaskDone {
                                label: task_label,
                                error: None,
                                toast: Some((toast_msg, ToastKind::Info)),
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(UiMsg::TaskDone {
                                label: task_label,
                                error: Some(err.clone()),
                                toast: Some((
                                    format!("Image encoding failed: {err}"),
                                    ToastKind::Error,
                                )),
                            });
                        }
                    }
                });
            } else {
                match save_pasted_png_in_dir(&temp_dir, width, height, rgba, unix_ms) {
                    Ok((saved_path, png_bytes)) => {
                        let file_name = saved_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("teams-pasted.png")
                            .to_string();
                        ui.composer
                            .stage_inline_image(png_bytes, "image/png", Some(file_name));
                        ui.set_focus(Focus::Composer);
                        ui.info(format!(
                            "Attached clipboard image: {} ({width}x{height})",
                            saved_path.display()
                        ));
                    }
                    Err(err) => {
                        ui.error(format!("Image encoding failed: {err}"));
                    }
                }
            }
            return;
        }
    }

    if let Ok(text) = with_clipboard(|cb| {
        arboard_opened = true;
        cb.get_text()
    }) {
        if !text.is_empty() {
            paste_text_into_ui(text, app, ui);
            return;
        }
    }

    #[cfg(target_os = "linux")]
    if has_nonempty_env("WAYLAND_DISPLAY") {
        if let Some(text) = linux_wayland_paste_text() {
            if !text.is_empty() {
                paste_text_into_ui(text, app, ui);
                return;
            }
        }
    }

    if !arboard_opened {
        ui.info("Unable to open clipboard");
    }
}

thread_local! {
    static CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> =
        const { std::cell::RefCell::new(None) };
}

fn has_nonempty_env(key: &str) -> bool {
    std::env::var_os(key).is_some_and(|v| !v.is_empty())
}

fn with_clipboard<T>(
    f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
) -> Result<T, arboard::Error> {
    #[cfg(target_os = "linux")]
    if !has_nonempty_env("DISPLAY") && !has_nonempty_env("WAYLAND_DISPLAY") {
        return Err(arboard::Error::ClipboardNotSupported);
    }

    CLIPBOARD.with(|slot| {
        let mut guard = slot.borrow_mut();
        if guard.is_none() {
            *guard = Some(arboard::Clipboard::new()?);
        }
        let cb = guard
            .as_mut()
            .ok_or(arboard::Error::ClipboardNotSupported)?;
        f(cb)
    })
}

#[cfg(target_os = "linux")]
fn pipe_to_clipboard_cmd(program: &str, args: &[&str], text: &str) -> bool {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            let _ = child.wait();
            return false;
        }
    }
    child.wait().is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn linux_cli_copy_clipboard(text: &str) -> bool {
    if has_nonempty_env("WAYLAND_DISPLAY") && pipe_to_clipboard_cmd("wl-copy", &[], text) {
        return true;
    }
    if has_nonempty_env("DISPLAY") {
        if pipe_to_clipboard_cmd("xclip", &["-selection", "clipboard"], text) {
            return true;
        }
        if pipe_to_clipboard_cmd("xsel", &["--clipboard", "--input"], text) {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn linux_wayland_paste_text() -> Option<String> {
    use std::process::{Command, Stdio};

    let output = Command::new("wl-paste")
        .arg("--no-newline")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

const OSC52_MAX_RAW_BYTES: usize = 74_994;

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(super) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(crate) fn format_osc52_sequence(text: &str, in_tmux: bool) -> String {
    let clipped = truncate_utf8_bytes(text, OSC52_MAX_RAW_BYTES);
    let encoded = encode_base64(clipped.as_bytes());
    if in_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

fn emit_osc52(text: &str) -> bool {
    use std::io::Write;
    let seq = format_osc52_sequence(text, has_nonempty_env("TMUX"));
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(seq.as_bytes()).is_ok() && stdout.flush().is_ok()
}
