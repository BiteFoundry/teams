//! Per-conversation and per-thread composer draft persistence.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::config;

use super::super::{AppState, DraftExtras, UiMsg, UiState};

impl DraftExtras {
    pub(in crate::ui::app) fn restore(self, ui: &mut UiState, text: &str) {
        ui.composer.load_text(text);
        ui.show_subject = !self.subject.is_empty();
        ui.composer.subject_cursor = self.subject.len();
        ui.composer.subject = self.subject;
        ui.composer.reply = self.reply;
        ui.composer.pending_images = self.pending_images;
    }
}

impl AppState {
    pub fn current_draft_key(&self, ui: &UiState) -> Option<String> {
        let conv_key = self.active_conv_key.as_deref()?;
        if ui.composer_target_thread {
            if let Some(thread) = &self.active_thread {
                return Some(format!("{conv_key}#thread:{}", thread.root.msg_id));
            }
            let (pending_conv, root) = self.pending_thread.as_ref()?;
            return (pending_conv == conv_key).then(|| format!("{conv_key}#thread:{root}"));
        }
        Some(conv_key.to_string())
    }

    pub(in crate::ui::app) fn persist_drafts(&self) {
        let tx = self.ui_tx.clone();
        let save = move |drafts: &_| {
            if let Err(error) = config::save_drafts(drafts) {
                let _ = tx.send(UiMsg::TaskDone {
                    label: "Save drafts".into(),
                    error: Some(error.to_string()),
                    toast: Some((
                        format!("Failed to save drafts: {error:#}"),
                        crate::ui::toast::ToastKind::Warning,
                    )),
                });
            }
        };
        let seq = self.draft_save_seq.fetch_add(1, Ordering::SeqCst) + 1;
        if tokio::runtime::Handle::try_current().is_ok() {
            let snapshot = self.drafts.clone();
            let seq_counter = Arc::clone(&self.draft_save_seq);
            let save_lock = Arc::clone(&self.draft_save_lock);
            tokio::task::spawn_blocking(move || {
                let _guard = save_lock.lock();
                if seq_counter.load(Ordering::SeqCst) != seq {
                    return;
                }
                save(&snapshot);
            });
        } else {
            let _guard = self.draft_save_lock.lock();
            save(&self.drafts);
        }
    }

    /// Updates the in-memory draft map from the composer and returns `true` if `self.drafts` changed.
    pub(in crate::ui::app) fn stash_draft_in_memory(&mut self, ui: &UiState) -> bool {
        let Some(key) = self.current_draft_key(ui) else {
            return false;
        };
        let text = ui.composer.text().trim_end_matches('\n').to_string();
        if text.is_empty() {
            self.drafts.remove(&key).is_some()
        } else if self.drafts.get(&key) != Some(&text) {
            self.drafts.insert(key, text);
            true
        } else {
            false
        }
    }

    pub fn stash_draft(&mut self, ui: &UiState) {
        if self.stash_draft_in_memory(ui) {
            self.persist_drafts();
        }
    }

    pub fn flush_draft_on_exit(&mut self, ui: &UiState) {
        if self.stash_draft_in_memory(ui) || self.draft_save_seq.load(Ordering::SeqCst) != 0 {
            self.draft_save_seq.fetch_add(1, Ordering::SeqCst);
            let _guard = self.draft_save_lock.lock();
            if let Err(error) = config::save_drafts(&self.drafts) {
                eprintln!("Warning: {error:#}");
            }
        }
    }

    pub fn stash_and_reset_draft(&mut self, ui: &mut UiState) {
        self.stash_draft(ui);
        let c = &mut ui.composer;
        if !c.subject.is_empty() || c.reply.is_some() || !c.pending_images.is_empty() {
            let extras = DraftExtras {
                subject: std::mem::take(&mut c.subject),
                reply: c.reply.take(),
                pending_images: std::mem::take(&mut c.pending_images),
            };
            if let Some(key) = self.current_draft_key(ui) {
                self.draft_extras.insert(key, extras);
            }
        }
        ui.composer.subject_cursor = 0;
        ui.composer.subject_focused = false;
        ui.composer.clear_pending_images();
        ui.composer.popup.close();
    }

    pub fn restore_draft(&mut self, ui: &mut UiState) {
        let key = self.current_draft_key(ui);
        let text = key
            .as_deref()
            .and_then(|k| self.drafts.get(k))
            .map(String::as_str)
            .unwrap_or("");
        let extras = key.and_then(|k| self.draft_extras.remove(&k));
        extras.unwrap_or_default().restore(ui, text);
    }

    pub fn clear_current_draft(&mut self, ui: &mut UiState) {
        if let Some(key) = self.current_draft_key(ui) {
            if self.drafts.remove(&key).is_some() {
                self.persist_drafts();
            }
        }
        ui.composer.reset_after_send();
    }
}
