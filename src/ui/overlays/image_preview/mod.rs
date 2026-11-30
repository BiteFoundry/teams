//! Full-screen inline terminal image preview modal (`v`) backed by
//! `bitefoundry-tui-preview::image_preview`.

#[cfg(test)]
mod tests;

use bitefoundry_media::ActivePixelGraphic;
use bitefoundry_tui_preview::{
    clamp_zoom_pct, draw_image_preview_modal, ImagePreviewState, ImageRenderContext,
    PixelLayerPlacement, DEFAULT_ZOOM_PCT, ZOOM_STEP_PCT,
};
use ratatui::{layout::Rect, Frame};

use crate::{
    img_preview::{self, TerminalImageProtocol},
    models::{AttachmentInfo, MessageItem},
    ui::{
        action::Action,
        app::{AppState, PendingPixelGraphic, UiState},
        hitmap::{ButtonId, HitMap, HitTarget, ScrollId},
        overlays::OverlayOutcome,
    },
};

/// Canonical cache key for a modal image preview frame.
pub fn preview_image_cache_key(
    owner_id: &str,
    att_id: &str,
    view_cols: u16,
    view_rows: u16,
    zoom_pct: u16,
    cell_px: (u16, u16),
    protocol: TerminalImageProtocol,
) -> String {
    format!(
        "{owner_id}:{att_id}:{view_cols}x{view_rows}:{zoom_pct}%:{}x{}:{}",
        cell_px.0,
        cell_px.1,
        protocol.as_str()
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTarget {
    Teams {
        msg_id: String,
        attachment: AttachmentInfo,
    },
}

impl PreviewTarget {
    pub fn owner_id(&self) -> &str {
        match self {
            PreviewTarget::Teams { msg_id, .. } => msg_id,
        }
    }

    pub fn att_id(&self) -> &str {
        match self {
            PreviewTarget::Teams { attachment, .. } => &attachment.id,
        }
    }

    pub fn display_name(&self) -> String {
        match self {
            PreviewTarget::Teams { attachment, .. } => attachment
                .name
                .clone()
                .unwrap_or_else(|| format!("image_{}", attachment.id)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImagePreviewOverlay {
    pub items: Vec<PreviewTarget>,
    pub index: usize,
    /// Zoom percentage (`25..=300`, default `100`).
    pub zoom_pct: u16,
    pub scroll_y: u16,
    pub scroll_x: u16,
    pub error: Option<String>,
}

impl ImagePreviewOverlay {
    pub fn from_teams_message(msg: &MessageItem, preferred_att_idx: Option<usize>) -> Option<Self> {
        let mut items = Vec::new();
        let mut start = 0usize;
        for (raw_idx, att) in crate::parser::effective_attachments(msg).iter().enumerate() {
            if img_preview::is_image_mime_or_name(&att.content_type, att.name.as_deref()) {
                if preferred_att_idx == Some(raw_idx) {
                    start = items.len();
                }
                items.push(PreviewTarget::Teams {
                    msg_id: msg.msg_id.clone(),
                    attachment: att.clone(),
                });
            }
        }
        if items.is_empty() {
            return None;
        }
        Some(Self {
            items,
            index: start,
            zoom_pct: DEFAULT_ZOOM_PCT,
            scroll_y: 0,
            scroll_x: 0,
            error: None,
        })
    }

    pub fn current(&self) -> Option<&PreviewTarget> {
        self.items.get(self.index)
    }

    pub fn modal_rect(area: Rect) -> Rect {
        ImagePreviewState::modal_rect(area)
    }

    pub fn viewport_dimensions(term_width: u16, term_height: u16) -> (u16, u16) {
        ImagePreviewState::viewport_dimensions(Rect::new(0, 0, term_width, term_height))
    }

    pub fn fit_box(&self, term_width: u16, term_height: u16) -> img_preview::FitBox {
        let (view_cols, view_rows) = Self::viewport_dimensions(term_width, term_height);
        img_preview::FitBox::scrollable(view_cols, view_rows, self.zoom_pct)
    }

    pub fn next_image(&mut self) {
        if !self.items.is_empty() {
            self.index = (self.index + 1) % self.items.len();
            self.scroll_y = 0;
            self.scroll_x = 0;
            self.error = None;
        }
    }

    pub fn prev_image(&mut self) {
        if !self.items.is_empty() {
            self.index = (self.index + self.items.len() - 1) % self.items.len();
            self.scroll_y = 0;
            self.scroll_x = 0;
            self.error = None;
        }
    }

    pub fn zoom_in(&mut self) {
        self.zoom_pct = clamp_zoom_pct(self.zoom_pct.saturating_add(ZOOM_STEP_PCT));
    }

    pub fn zoom_out(&mut self) {
        self.zoom_pct = clamp_zoom_pct(self.zoom_pct.saturating_sub(ZOOM_STEP_PCT));
        self.scroll_y = 0;
        self.scroll_x = 0;
    }

    pub fn reset_zoom(&mut self) {
        self.zoom_pct = DEFAULT_ZOOM_PCT;
        self.scroll_y = 0;
        self.scroll_x = 0;
    }

    pub fn handle(&mut self, action: &Action) -> OverlayOutcome {
        match action {
            Action::CloseOverlay
            | Action::OpenImagePreview
            | Action::Input('q')
            | Action::Input('v') => OverlayOutcome::Close,
            Action::Quit
            | Action::QuitConfirm
            | Action::LoadPreviewImage
            | Action::DownloadPreviewImage
            | Action::CycleImageProtocol => OverlayOutcome::NotHandled,
            Action::MoveUp | Action::ScrollUp | Action::Input('k') => {
                self.scroll_y = self.scroll_y.saturating_sub(2);
                OverlayOutcome::Handled
            }
            Action::MoveDown | Action::ScrollDown | Action::Input('j') => {
                self.scroll_y = self.scroll_y.saturating_add(2);
                OverlayOutcome::Handled
            }
            Action::ScrollPageUp => {
                self.scroll_y = self.scroll_y.saturating_sub(10);
                OverlayOutcome::Handled
            }
            Action::ScrollPageDown => {
                self.scroll_y = self.scroll_y.saturating_add(10);
                OverlayOutcome::Handled
            }
            Action::NavFirst | Action::CursorHome | Action::Input('g') => {
                self.scroll_y = 0;
                self.scroll_x = 0;
                OverlayOutcome::Handled
            }
            Action::NavLast | Action::CursorEnd | Action::Input('G') => {
                self.scroll_y = u16::MAX;
                OverlayOutcome::Handled
            }
            Action::Input('h') => {
                self.scroll_x = self.scroll_x.saturating_sub(4);
                OverlayOutcome::Handled
            }
            Action::Input('l') => {
                self.scroll_x = self.scroll_x.saturating_add(4);
                OverlayOutcome::Handled
            }
            Action::MouseScroll { delta, .. } => {
                if *delta < 0 {
                    self.scroll_y = self.scroll_y.saturating_sub((-*delta) as u16);
                } else if *delta > 0 {
                    self.scroll_y = self.scroll_y.saturating_add(*delta as u16);
                }
                OverlayOutcome::Handled
            }
            Action::Input('[') | Action::AttachmentPrev | Action::CursorLeft => {
                self.prev_image();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input(']') | Action::AttachmentNext | Action::CursorRight => {
                self.next_image();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('+') | Action::Input('=') => {
                self.zoom_in();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('-') => {
                self.zoom_out();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('0') => {
                self.reset_zoom();
                OverlayOutcome::Dispatch(Action::LoadPreviewImage)
            }
            Action::Input('p') => OverlayOutcome::Dispatch(Action::CycleImageProtocol),
            Action::Input('d') | Action::DownloadLatest => {
                OverlayOutcome::Dispatch(Action::DownloadPreviewImage)
            }
            _ => OverlayOutcome::Handled,
        }
    }

    pub fn draw(
        &self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        hitmap: &mut HitMap,
    ) {
        let mut clone = self.clone();
        clone.draw_inner(frame, area, app, ui, None, hitmap);
    }

    pub fn draw_sync(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &mut UiState,
        hitmap: &mut HitMap,
    ) {
        let mut pending = Vec::new();
        self.draw_inner(frame, area, app, ui, Some(&mut pending), hitmap);
        ui.pending_pixel_graphics = pending;
    }

    fn draw_inner(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        app: &AppState,
        ui: &UiState,
        pending_out: Option<&mut Vec<PendingPixelGraphic>>,
        hitmap: &mut HitMap,
    ) {
        let fit = self.fit_box(area.width, area.height);
        let (title, cache_key) = match self.current() {
            Some(cur) => (
                cur.display_name(),
                preview_image_cache_key(
                    cur.owner_id(),
                    cur.att_id(),
                    fit.view_cols,
                    fit.view_rows,
                    fit.zoom_pct,
                    ui.graphics_caps.cell_px,
                    ui.graphics_caps.protocol,
                ),
            ),
            None => (String::new(), String::new()),
        };

        let cached = (!cache_key.is_empty())
            .then(|| app.image_cache.get(&cache_key))
            .flatten();
        let err_opt = self
            .error
            .as_deref()
            .or_else(|| app.image_errors.get(&cache_key).map(String::as_str))
            .map(str::to_string);

        let mut state = ImagePreviewState::new(title, self.index, self.items.len())
            .with_protocol(ui.graphics_caps.protocol);
        state.zoom_pct = self.zoom_pct;
        state.fit_mode = self.zoom_pct == DEFAULT_ZOOM_PCT;
        state.pan_x = self.scroll_x;
        state.pan_y = self.scroll_y;
        state.set_error(err_opt);

        let active_pixels: Vec<ActivePixelGraphic> = ui
            .active_pixel_graphics
            .iter()
            .map(|(k, r, p)| ActivePixelGraphic::new(k.clone(), *r, *p, 0))
            .collect();
        let ctx = ImageRenderContext::new(&ui.theme.styles, &cache_key, cached)
            .with_graphics_caps(ui.graphics_caps)
            .with_active_pixels(&active_pixels)
            .with_hovered_pos(ui.hover.pos.map(|p| (p.x, p.y)));

        let mut placements: Vec<PixelLayerPlacement> = Vec::new();
        let layout = draw_image_preview_modal(frame, area, &mut state, &ctx, &mut placements);
        self.scroll_x = state.pan_x;
        self.scroll_y = state.pan_y;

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
            (layout.close_button, ButtonId::ConfirmCancel),
            (layout.prev_button, ButtonId::ImagePrev),
            (layout.next_button, ButtonId::ImageNext),
            (layout.zoom_out_button, ButtonId::ImageZoomOut),
            (layout.zoom_in_button, ButtonId::ImageZoomIn),
            (layout.fit_button, ButtonId::ImageFit),
            (layout.protocol_button, ButtonId::ImageProtocol),
        ] {
            if !rect.is_empty() {
                hitmap.add(rect, HitTarget::Button(btn));
            }
        }
        if let Some(geom) = layout.v_scrollbar_geom.filter(|g| g.is_scrollable()) {
            hitmap.add(
                layout.v_scrollbar,
                HitTarget::Scrollbar {
                    id: ScrollId::ImagePreview,
                    geom,
                },
            );
        }
    }
}
