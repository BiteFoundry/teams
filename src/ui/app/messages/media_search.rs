//! Image/HTML preview, clipboard paste, and search `UiMsg` handlers.

use crate::models::{SearchHit, UserProfile};

use super::super::{AppState, Focus, UiMsg, UiState};
use crate::ui::overlays::{Overlay, OverlayKind};

impl AppState {
    pub(super) fn handle_media_search_ui_msg(&mut self, ui: &mut UiState, msg: UiMsg) {
        match msg {
            UiMsg::ClipboardImageEncoded {
                req_seq,
                conv_key,
                composer_target_thread,
                width: _,
                height: _,
                file_name,
                png_bytes,
                preview,
            } => {
                if req_seq == self.clipboard_paste_seq
                    && self.active_conv_key == conv_key
                    && ui.composer_target_thread == composer_target_thread
                {
                    ui.composer.stage_inline_image_with_preview(
                        png_bytes,
                        "image/png",
                        Some(file_name),
                        preview,
                    );
                    ui.set_focus(Focus::Composer);
                }
            }
            UiMsg::SearchResults { query, hits } => self.handle_search_results(ui, query, hits),
            UiMsg::UserSearchResults {
                req_seq,
                query,
                users,
            } => self.handle_user_search_results(ui, req_seq, query, users),
            UiMsg::ImageDecoded {
                cache_key,
                rendered,
            } => self.insert_image_cache(cache_key, rendered),
            UiMsg::ImageBytesFetched { raw_key, bytes } => {
                self.insert_raw_image_cache(raw_key, bytes);
            }
            UiMsg::ImageDecodeFailed {
                cache_key,
                owner_id,
                att_id,
                error,
            } => self.handle_image_decode_failed(ui, cache_key, owner_id, att_id, error),
            UiMsg::ImageAutoRoutedToHtml {
                cache_key,
                owner_id,
                att_id,
                title,
                html,
            } => {
                self.handle_image_auto_routed_to_html(ui, cache_key, owner_id, att_id, title, html)
            }
            UiMsg::HtmlAttachmentLoaded {
                req_seq,
                conv_key,
                title,
                html,
                kind,
            } => self.handle_html_attachment_loaded(ui, req_seq, conv_key, title, html, kind),
            UiMsg::HtmlServed { url } => {
                if let Some(Overlay::HtmlPreview(preview)) = ui.overlays.last_mut() {
                    preview.last_served_url = Some(url.clone());
                    preview.session.last_status = Some(format!("Serving: {url}"));
                }
            }
            _ => unreachable!("non-media/search UiMsg routed to handle_media_search_ui_msg"),
        }
    }

    fn handle_search_results(&mut self, ui: &mut UiState, query: String, hits: Vec<SearchHit>) {
        if self.search_query == query {
            self.searching = false;
            self.search_results = hits;
            if let Some(Overlay::Search(search)) = ui.overlays.last_mut() {
                if self.search_results.is_empty() {
                    search.selected = 0;
                } else if search.selected >= self.search_results.len() {
                    search.selected = self.search_results.len() - 1;
                }
            }
        }
    }

    fn handle_user_search_results(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        query: String,
        users: Result<Vec<UserProfile>, String>,
    ) {
        let query_matches_overlay = match ui.overlays.last() {
            Some(Overlay::NewChat(nc)) => nc.peers_input.trim().eq_ignore_ascii_case(query.trim()),
            _ => true,
        };
        if req_seq == self.user_search_seq && query_matches_overlay {
            self.user_searching = false;
            match users {
                Ok(users) => self.user_search_results = users,
                Err(err) => {
                    self.user_search_results.clear();
                    ui.error(format!("Could not search users: {err}"));
                }
            }
        }
    }

    fn handle_image_decode_failed(
        &mut self,
        ui: &mut UiState,
        cache_key: String,
        owner_id: String,
        att_id: String,
        error: String,
    ) {
        self.image_pending.remove(&cache_key);
        self.insert_image_error(cache_key, error.clone());
        if let Some(Overlay::ImagePreview(preview)) = ui.overlays.last_mut() {
            if let Some(cur) = preview.current() {
                if cur.owner_id() == owner_id && cur.att_id() == att_id {
                    preview.error = Some(error);
                }
            }
        }
    }

    fn handle_image_auto_routed_to_html(
        &mut self,
        ui: &mut UiState,
        cache_key: String,
        owner_id: String,
        att_id: String,
        title: String,
        html: String,
    ) {
        self.image_pending.remove(&cache_key);
        self.clear_image_error(&cache_key);
        let matches_active_preview = matches!(
            ui.overlays.last(),
            Some(Overlay::ImagePreview(preview))
                if preview
                    .current()
                    .is_some_and(|cur| cur.owner_id() == owner_id && cur.att_id() == att_id)
        );
        if matches_active_preview {
            ui.close_top_overlay();
            ui.close_overlays_of(OverlayKind::HtmlPreview);
            ui.push_overlay(Overlay::html_preview(Some(title), html));
            ui.info("HTML content detected — opened in interactive HTML Preview");
        }
    }

    fn handle_html_attachment_loaded(
        &mut self,
        ui: &mut UiState,
        req_seq: u64,
        conv_key: Option<String>,
        title: String,
        html: String,
        kind: bitefoundry_html::ContentKind,
    ) {
        if req_seq == self.html_fetch_seq && self.active_conv_key == conv_key {
            ui.close_overlays_of(OverlayKind::HtmlPreview);
            let overlay = match kind {
                bitefoundry_html::ContentKind::Markdown => {
                    Overlay::markdown_preview(Some(title), html)
                }
                _ => Overlay::html_preview(Some(title), html),
            };
            ui.push_overlay(overlay);
        }
    }
}
