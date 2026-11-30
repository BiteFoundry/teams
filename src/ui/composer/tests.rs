use crate::models::MemberInfo;

use super::{
    editor::{parse_editor_command, resolve_editor_command},
    layout::slice_display_window,
    *,
};

fn composer_with(text: &str) -> ComposerState {
    let mut composer = ComposerState::new();
    composer.insert_str(text);
    composer
}

fn sample_members() -> Vec<MemberInfo> {
    vec![MemberInfo {
        user_id: "user-7".to_string(),
        member_id: None,
        display_name: "kim".to_string(),
        email: Some("kim@contoso.com".to_string()),
        roles: vec![],
        presence: None,
    }]
}

#[test]
fn insert_and_backspace_utf8() {
    let mut composer = ComposerState::new();
    composer.insert_char('가');
    composer.insert_char('a');
    assert_eq!(composer.text(), "가a");
    composer.backspace();
    assert_eq!(composer.text(), "가");
    composer.backspace();
    assert_eq!(composer.text(), "");
    composer.backspace();
}

#[test]
fn cursor_moves_across_utf8_lines() {
    let mut composer = composer_with("ab\n가나");
    assert_eq!(composer.cursor(), 9);
    composer.move_left(false);
    assert_eq!(composer.cursor(), 6);
    composer.move_home(false);
    assert_eq!(composer.cursor(), 3);
    composer.move_up(false);
    assert_eq!(composer.cursor(), 0);
    composer.move_end(false);
    assert_eq!(composer.cursor(), 2);
    composer.move_down(false);
    assert_eq!(composer.cursor(), 9);
}

#[test]
fn undo_redo_and_selection_work() {
    let mut composer = composer_with("hello");
    composer.select_all();
    assert_eq!(composer.selected_text(), Some("hello"));
    composer.insert_char('X');
    assert_eq!(composer.text(), "X");
    assert!(composer.undo());
    assert_eq!(composer.text(), "hello");
    assert!(composer.redo());
    assert_eq!(composer.text(), "X");
}

#[test]
fn mention_autocomplete_and_shift() {
    let mut composer = ComposerState::new();
    let members = sample_members();
    composer.insert_str("hi @ki");
    composer.reference_mentions(&members);
    assert!(composer.mention_active());
    assert!(composer.accept_mention());
    assert_eq!(composer.text(), "hi @kim ");
    assert_eq!(composer.mentions().len(), 1);
    assert_eq!(composer.mentions()[0].user_id, "user-7");
    assert_eq!(composer.mentions()[0].start, 4);

    composer.move_doc_start(false);
    composer.insert_str("yo ");
    assert_eq!(composer.mentions()[0].start, 7);
}

#[test]
fn stage_inline_image_makes_composer_non_empty() {
    let mut composer = ComposerState::new();
    assert!(composer.is_empty());
    let png = encode_rgba_to_png(2, 2, vec![255; 16]).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    composer.stage_inline_image(png, "image/png", Some("clip.png".into()));
    assert!(!composer.is_empty());
    assert_eq!(composer.pending_images.len(), 1);
    assert_eq!(
        encode_rgba_to_png(0, 2, vec![]),
        Err("Clipboard has 0x0 image data".to_string())
    );
}

#[test]
fn desired_height_auto_sizes_with_two_row_minimum() {
    let mut composer = ComposerState::new();
    assert_eq!(composer.desired_height(false, false), 2);
    assert_eq!(composer.desired_height(true, false), 3);

    composer.set_reply(ReplyPreview {
        msg_id: "m1".into(),
        author: "Alice".into(),
        text: "hi".into(),
    });
    assert_eq!(composer.desired_height(false, false), 2);
    assert_eq!(composer.desired_height(true, false), 4);

    composer.insert_str("line1\nline2\nline3");
    assert_eq!(composer.desired_height(false, false), 4);

    let png = encode_rgba_to_png(2, 2, vec![255; 16]).unwrap();
    composer.stage_inline_image(png, "image/png", None);
    assert!(composer.desired_height(false, false) < composer.desired_height(false, true));
}

#[test]
fn text_layout_wrap_boundary_places_cursor_on_next_row_and_soft_wrap_expands_height() {
    // Cursor at byte 5 in "abcdeX" with width 5 wraps 'X' to row 1 col 0.
    let (lines, row, col) = text_layout("abcdeX", 5, 5);
    assert_eq!(lines, vec![(0, 5), (5, 6)]);
    assert_eq!((row, col), (1, 0));

    // Tab has deterministic width 4.
    let (_, tab_row, tab_col) = text_layout("\ta", 10, 1);
    assert_eq!((tab_row, tab_col), (0, 4));

    // Long paragraph without '\n' soft-wraps and grows desired_height.
    let mut composer = ComposerState::new();
    composer.last_inner_width = 72;
    composer.insert_str(&"x".repeat(250));
    let h = composer.desired_height(false, false);
    assert!(h > 2 && h <= 9);

    // Subject-focused Ctrl+Home / Ctrl+End and horizontal window scrolling.
    composer.subject = "0123456789ABCDEF".to_string();
    composer.subject_cursor = 5;
    composer.subject_focused = true;
    composer.move_doc_end(false);
    assert_eq!(composer.subject_cursor, composer.subject.len());
    let (win, ccol) = slice_display_window(&composer.subject, composer.subject_cursor, 8);
    assert_eq!(win.len(), 7);
    assert!(ccol < 8);
    composer.move_doc_start(false);
    assert_eq!(composer.subject_cursor, 0);

    // Quoted Windows $EDITOR paths stay intact.
    assert_eq!(
        parse_editor_command(r#""C:\Program Files\Sublime Text\subl.exe" -w"#),
        vec![r"C:\Program Files\Sublime Text\subl.exe", "-w"]
    );
}

#[test]
fn resolve_editor_command_expands_leading_tilde_on_program_path() {
    let Some(home) = dirs::home_dir() else {
        return;
    };

    let (prog, args) = resolve_editor_command("~/bin/my-editor --wait ~/keep-arg");
    assert_eq!(prog, home.join("bin/my-editor"));
    assert_eq!(args, vec!["--wait", "~/keep-arg"]);

    let (quoted_prog, quoted_args) = resolve_editor_command(r#""~/My Editors/code-wait" -w"#);
    assert_eq!(quoted_prog, home.join("My Editors/code-wait"));
    assert_eq!(quoted_args, vec!["-w"]);

    let (bare_prog, bare_args) = resolve_editor_command("vim -f");
    assert_eq!(bare_prog, std::path::PathBuf::from("vim"));
    assert_eq!(bare_args, vec!["-f"]);
}
