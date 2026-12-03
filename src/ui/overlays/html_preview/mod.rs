//! Interactive HTML & Adaptive Card preview overlay (`H` / `[H: HTML]`) backed by
//! `bitefoundry-tui-preview::html_preview` and `bitefoundry-html`.

#[cfg(test)]
mod tests;

use std::ops::{Deref, DerefMut};

use bitefoundry_html::pulldown_cmark::{
    Event as MdEvent, Options as MdOptions, Parser as MdParser,
};
use bitefoundry_html::{ContentKind, HtmlEffect, HtmlTheme};
use bitefoundry_media::ActivePixelGraphic;
use bitefoundry_tui_preview::{
    draw_html_preview_modal, HtmlPreviewOutcome, HtmlPreviewState, HtmlRenderContext, HtmlThemeExt,
    PixelLayerPlacement,
};
use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    Frame,
};

use crate::{
    models::{AttachmentInfo, MessageItem, RichBlock},
    parser::card_in,
    ui::{
        action::Action,
        app::{PendingPixelGraphic, UiState},
        hitmap::{ButtonId, HitMap, HitTarget},
        overlays::OverlayOutcome,
        theme::Theme,
    },
};

#[derive(Debug)]
pub struct HtmlPreviewOverlay {
    inner: HtmlPreviewState,
}

impl Deref for HtmlPreviewOverlay {
    type Target = HtmlPreviewState;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for HtmlPreviewOverlay {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl HtmlPreviewOverlay {
    pub fn new(title: Option<String>, raw_html: String) -> Self {
        Self {
            inner: HtmlPreviewState::new(title, raw_html),
        }
    }

    pub fn new_markdown(title: Option<String>, raw_md: String) -> Self {
        Self {
            inner: HtmlPreviewState::new_markdown(title, raw_md),
        }
    }

    pub fn from_content(title: Option<String>, kind: ContentKind, raw: String) -> Self {
        Self {
            inner: HtmlPreviewState::from_content(title, kind, raw),
        }
    }

    /// Builds an interactive `HtmlPreviewOverlay` from a Teams chat/channel message,
    /// combining its HTML body and any Adaptive / O365 Connector Card attachments.
    pub fn from_teams_message(msg: &MessageItem) -> Option<Self> {
        let (title, html) = build_message_html(msg)?;
        Some(Self::new(Some(title), html))
    }

    /// Returns `true` when an attachment's MIME type or filename classifies as HTML.
    pub fn is_html_attachment(att: &AttachmentInfo) -> bool {
        bitefoundry_html::sniff_content_kind(
            Some(att.content_type.as_str()),
            att.name.as_deref(),
            None,
        ) == ContentKind::Html
    }

    /// Returns `true` when an attachment's MIME type or filename classifies as Markdown.
    pub fn is_markdown_attachment(att: &AttachmentInfo) -> bool {
        let kind = bitefoundry_html::sniff_content_kind(
            Some(att.content_type.as_str()),
            att.name.as_deref(),
            None,
        );
        if kind == ContentKind::Markdown {
            return true;
        }
        matches!(kind, ContentKind::PlainText | ContentKind::Binary)
            && bitefoundry_html::sniff_content_kind(None, att.name.as_deref(), None)
                == ContentKind::Markdown
    }

    /// Returns `true` when an attachment can be rendered in `HtmlPreviewOverlay` (HTML or Markdown).
    pub fn is_previewable_markup_attachment(att: &AttachmentInfo) -> bool {
        Self::is_html_attachment(att) || Self::is_markdown_attachment(att)
    }

    /// Returns `true` when an attachment is an Adaptive Card or O365 Connector Card.
    pub fn is_card_attachment(att: &AttachmentInfo) -> bool {
        card_in::is_card_content_type(&att.content_type)
    }

    pub fn html_theme(theme: &Theme) -> HtmlTheme {
        HtmlTheme::from_semantic(&theme.styles)
    }

    /// Delegates a document-relative `(line_index, col)` click directly to `HtmlViewSession::click_at`.
    pub fn click_at(&mut self, line_index: usize, col: u16) -> Vec<HtmlEffect> {
        self.inner.session.click_at(line_index, col)
    }

    /// Handles a terminal screen click `(column, row)` inside the modal content viewport.
    pub fn handle_screen_click(&mut self, column: u16, row: u16) -> OverlayOutcome {
        let layout = self.inner.last_layout;
        if layout.viewport.width == 0 || layout.viewport.height == 0 {
            return OverlayOutcome::Handled;
        }
        let outcome = self.inner.handle_mouse_click(column, row, &layout);
        map_preview_outcome(outcome, self.inner.raw_html())
    }

    pub fn toggle_raw_mode(&mut self) -> bool {
        self.inner.toggle_mode().is_raw()
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        if self.inner.is_editing_input() {
            let outcome = match action {
                Action::Quit | Action::QuitConfirm => return OverlayOutcome::NotHandled,
                Action::CloseOverlay => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                Action::Activate => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
                Action::Backspace => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE)),
                Action::Input(ch) => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::Char(*ch), KeyModifiers::NONE)),
                Action::Paste(text) => self.inner.handle_paste(text),
                Action::Tab => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
                Action::PrevFocus => self
                    .inner
                    .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
                Action::MouseScroll { delta, .. } => self.inner.handle_scroll(*delta),
                _ => HtmlPreviewOutcome::Continue,
            };
            return map_preview_outcome(outcome, self.inner.raw_html());
        }

        let outcome = match action {
            Action::CloseOverlay | Action::Input('q') => return OverlayOutcome::Close,
            Action::Quit
            | Action::QuitConfirm
            | Action::ServeHtmlPreview
            | Action::OpenUrl(_)
            | Action::ShowToast(_) => return OverlayOutcome::NotHandled,
            Action::Tab => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
            Action::PrevFocus => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Action::Activate => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Input(' ') => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE)),
            Action::Input('r') | Action::Input('m') | Action::ContextMenuCurrent => {
                self.inner.toggle_mode();
                HtmlPreviewOutcome::ToggleMode
            }
            Action::Input('y') | Action::CopyFocused | Action::CopySelectedMessage => {
                HtmlPreviewOutcome::CopyRaw
            }
            Action::Input('o') | Action::LoadOlder => HtmlPreviewOutcome::OpenInBrowser,
            Action::MoveUp | Action::ScrollUp | Action::Input('k') => self.inner.handle_scroll(-2),
            Action::MoveDown | Action::ScrollDown | Action::Input('j') => {
                self.inner.handle_scroll(2)
            }
            Action::ScrollPageUp => self.inner.handle_scroll(-10),
            Action::ScrollPageDown => self.inner.handle_scroll(10),
            Action::NavFirst | Action::CursorHome | Action::Input('g') => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)),
            Action::NavLast | Action::CursorEnd | Action::Input('G') => self
                .inner
                .handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)),
            Action::MouseScroll { delta, .. } => self.inner.handle_scroll(*delta),
            _ => HtmlPreviewOutcome::Continue,
        };
        map_preview_outcome(outcome, self.inner.raw_html())
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, ui: &mut UiState, hitmap: &mut HitMap) {
        let mut pending = std::mem::take(&mut ui.pending_pixel_graphics);
        self.draw_inner(frame, area, ui, Some(&mut pending), hitmap);
        ui.pending_pixel_graphics = pending;
    }

    pub(crate) fn draw_readonly(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        self.draw_inner(frame, area, ui, None, hitmap);
    }

    fn draw_inner(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        ui: &UiState,
        pending_out: Option<&mut Vec<PendingPixelGraphic>>,
        hitmap: &mut HitMap,
    ) {
        self.inner.show_link_urls = ui.show_hrefs;
        let active_pixels: Vec<ActivePixelGraphic> = ui
            .active_pixel_graphics
            .iter()
            .map(|(k, r, p)| ActivePixelGraphic::new(k.clone(), *r, *p, 0))
            .collect();
        let ctx = HtmlRenderContext::new(&ui.theme.styles)
            .with_graphics_caps(ui.graphics_caps)
            .with_active_pixels(&active_pixels)
            .with_hovered_pos(ui.hover.pos.map(|p| (p.x, p.y)));

        let mut placements: Vec<PixelLayerPlacement> = Vec::new();
        let layout = draw_html_preview_modal(frame, area, &mut self.inner, &ctx, &mut placements);

        if let Some(out) = pending_out {
            for p in placements {
                out.push(PendingPixelGraphic {
                    cache_key: p.cache_key,
                    rect: p.rect,
                    protocol: p.protocol,
                    payload: p.payload,
                });
            }
        }

        if layout.is_empty() {
            return;
        }
        hitmap.add(layout.modal, HitTarget::OverlayBody);
        for (rect, btn) in [
            (layout.mode_button, ButtonId::HtmlToggleRaw),
            (layout.browser_button, ButtonId::HtmlOpenBrowser),
            (layout.close_button, ButtonId::ConfirmCancel),
        ] {
            if !rect.is_empty() {
                hitmap.add(rect, HitTarget::Button(btn));
            }
        }
    }
}

fn map_preview_outcome(outcome: HtmlPreviewOutcome, raw: &str) -> OverlayOutcome {
    match outcome {
        HtmlPreviewOutcome::Close => OverlayOutcome::Close,
        HtmlPreviewOutcome::OpenInBrowser => OverlayOutcome::Dispatch(Action::ServeHtmlPreview),
        HtmlPreviewOutcome::OpenUrl(url) => OverlayOutcome::Dispatch(Action::OpenUrl(url)),
        HtmlPreviewOutcome::Toast(msg) => OverlayOutcome::Dispatch(Action::ShowToast(msg)),
        HtmlPreviewOutcome::CopyRaw => OverlayOutcome::Dispatch(Action::CopyText(raw.to_owned())),
        HtmlPreviewOutcome::Continue
        | HtmlPreviewOutcome::ToggleMode
        | HtmlPreviewOutcome::ScrollChanged
        | HtmlPreviewOutcome::RequestReRender => OverlayOutcome::Handled,
    }
}

/// Converts an Adaptive Card or O365 Connector Card attachment into an interactive HTML fragment.
pub fn adaptive_card_to_html(att: &AttachmentInfo) -> Option<(String, String)> {
    let block = card_in::parse_card_attachment(att)?;
    let RichBlock::Card {
        title,
        subtitle,
        facts,
        body_lines,
        actions,
    } = block
    else {
        return None;
    };

    let card_title = title
        .clone()
        .or_else(|| att.name.clone())
        .unwrap_or_else(|| "Adaptive Card".to_string());

    let mut html = String::new();
    html.push_str("<section class=\"adaptive-card\">");
    html.push_str(&format!(
        "<h1>{}</h1>",
        card_markdown_to_html_inline(&card_title)
    ));
    if let Some(sub) = subtitle {
        html.push_str(&format!(
            "<p><em>{}</em></p>",
            card_markdown_to_html_inline(&sub)
        ));
    }
    if !facts.is_empty() {
        html.push_str("<table><thead><tr><th>Field</th><th>Value</th></tr></thead><tbody>");
        for (k, v) in &facts {
            html.push_str(&format!(
                "<tr><td><strong>{}</strong></td><td>{}</td></tr>",
                card_markdown_to_html_inline(k),
                card_markdown_to_html_inline(v)
            ));
        }
        html.push_str("</tbody></table>");
    }
    if !body_lines.is_empty() {
        let joined_body = body_lines.join("\n");
        html.push_str(&card_markdown_to_html_blocks(&joined_body));
    }
    if !actions.is_empty() {
        html.push_str("<div class=\"card-actions\">");
        for (label, target) in &actions {
            let trimmed = target.trim();
            if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                html.push_str(&format!(
                    "<a href=\"{}\">{}</a> ",
                    escape_html_attr(trimmed),
                    escape_html(label)
                ));
            } else {
                let js_msg = serde_json::to_string(&format!("{label}: {trimmed}"))
                    .unwrap_or_else(|_| "\"Action triggered\"".to_string());
                html.push_str(&format!(
                    "<button onclick=\"alert({})\">{}</button> ",
                    escape_html_attr(&js_msg),
                    escape_html(label)
                ));
            }
        }
        html.push_str("</div>");
    }
    if let Some(raw_json) = att.content_json.as_deref() {
        let pretty = serde_json::from_str::<serde_json::Value>(raw_json)
            .ok()
            .and_then(|v| serde_json::to_string_pretty(&v).ok())
            .unwrap_or_else(|| raw_json.to_string());
        html.push_str(&format!(
            "<details><summary>Adaptive Card JSON</summary><pre><code>{}</code></pre></details>",
            escape_html(&pretty)
        ));
    }
    html.push_str("</section>");

    Some((card_title, html))
}

/// Builds `(title, html_document)` for a Teams message (HTML body + any Adaptive Cards).
pub fn build_message_html(msg: &MessageItem) -> Option<(String, String)> {
    let mut card_sections: Vec<(String, String)> = Vec::new();
    for att in &msg.attachments {
        if card_in::is_card_content_type(&att.content_type) {
            if let Some(card) = adaptive_card_to_html(att) {
                card_sections.push(card);
            }
        }
    }

    let raw_body = msg.body_html.trim();
    let body_is_attachment_placeholder = raw_body.is_empty()
        || (raw_body.starts_with("<attachment")
            && raw_body.ends_with("</attachment>")
            && !raw_body.contains("<p")
            && !raw_body.contains("<div"));

    let mut sections = Vec::new();
    if !body_is_attachment_placeholder {
        sections.push(raw_body.to_string());
    } else if card_sections.is_empty() && !msg.body_plain.trim().is_empty() {
        let escaped = escape_html(msg.body_plain.trim()).replace('\n', "<br>");
        sections.push(format!("<p>{escaped}</p>"));
    }

    for (_, card_html) in &card_sections {
        sections.push(card_html.clone());
    }

    if sections.is_empty() {
        return None;
    }

    let title = msg
        .subject
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| card_sections.first().map(|(t, _)| t.clone()))
        .unwrap_or_else(|| format!("{} — Teams Message", msg.author_name));

    let combined = if sections.len() == 1 {
        sections.remove(0)
    } else {
        sections.join("\n<hr>\n")
    };

    Some((title, combined))
}

fn card_markdown_to_html_blocks(input: &str) -> String {
    let mut opts = MdOptions::empty();
    opts.insert(MdOptions::ENABLE_STRIKETHROUGH);
    opts.insert(MdOptions::ENABLE_TASKLISTS);
    opts.insert(MdOptions::ENABLE_TABLES);

    let events = MdParser::new_ext(input, opts).map(|ev| match ev {
        MdEvent::SoftBreak => MdEvent::HardBreak,
        MdEvent::Html(raw) | MdEvent::InlineHtml(raw) => MdEvent::Text(raw),
        other => other,
    });
    let mut out = String::new();
    bitefoundry_html::pulldown_cmark::html::push_html(&mut out, events);
    out
}

fn card_markdown_to_html_inline(input: &str) -> String {
    let rendered = card_markdown_to_html_blocks(input);
    let trimmed = rendered.trim();
    if let Some(inner) = trimmed
        .strip_prefix("<p>")
        .and_then(|s| s.strip_suffix("</p>"))
    {
        if !inner.contains("</p>") {
            return inner.to_string();
        }
    }
    trimmed.to_string()
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn escape_html_attr(input: &str) -> String {
    escape_html(input)
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
