//! Right-click / `Shift+F10` context menu backed by `bitefoundry-tui-chrome::modals::menu`.

use bitefoundry_tui_chrome::{
    render_context_menu, selection_offset, ContextMenuItem, ContextMenuState,
};
use ratatui::{layout::Rect, Frame};

use crate::ui::{
    action::Action,
    app::UiState,
    hitmap::{HitMap, HitTarget, MessageScope},
    overlays::OverlayOutcome,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextTarget {
    NavRow(usize),
    Message {
        scope: MessageScope,
        msg_index: usize,
    },
    Composer,
    Global,
}

#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub action: Action,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, shortcut: Option<&str>, action: Action) -> Self {
        Self {
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            action,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub context: ContextTarget,
    pub anchor: (u16, u16),
    pub items: Vec<MenuItem>,
    pub selected: usize,
}

impl ContextMenu {
    pub fn from_items(context: ContextTarget, anchor: (u16, u16), items: Vec<MenuItem>) -> Self {
        Self {
            context,
            anchor,
            items,
            selected: 0,
        }
    }

    fn title(&self) -> &'static str {
        match self.context {
            ContextTarget::NavRow(_) => "Conversation Menu",
            ContextTarget::Message { .. } => "Message Menu",
            ContextTarget::Composer => "Composer Menu",
            ContextTarget::Global => "Menu",
        }
    }

    pub fn next(&mut self) {
        if !self.items.is_empty() {
            self.selected = (self.selected + 1) % self.items.len();
        }
    }

    pub fn prev(&mut self) {
        if !self.items.is_empty() {
            self.selected = (self.selected + self.items.len() - 1) % self.items.len();
        }
    }

    pub fn activate(&self) -> OverlayOutcome {
        match self.items.get(self.selected) {
            Some(item) => OverlayOutcome::CloseAndDispatch(item.action.clone()),
            None => OverlayOutcome::Close,
        }
    }

    pub fn select(&mut self, index: usize) {
        if index < self.items.len() {
            self.selected = index;
        }
    }

    pub fn draw(&self, frame: &mut Frame, area: Rect, ui: &UiState, hitmap: &mut HitMap) {
        let mut state = ContextMenuState::new(
            self.title(),
            self.anchor,
            self.items
                .iter()
                .map(|i| ContextMenuItem::new(i.label.clone(), i.shortcut.as_deref()))
                .collect(),
        );
        state.selected = self.selected.min(self.items.len().saturating_sub(1));

        let rect = render_context_menu(frame.buffer_mut(), area, &state, &ui.theme.styles);
        if rect.is_empty() {
            return;
        }
        hitmap.add(rect, HitTarget::OverlayBody);

        let inner = Rect::new(
            rect.x.saturating_add(1),
            rect.y.saturating_add(1),
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        );
        let visible = usize::from(inner.height);
        if visible == 0 || inner.width == 0 || self.items.is_empty() {
            return;
        }
        let sel = state.selected;
        let skip = selection_offset(sel, self.items.len(), visible, 0);
        for (slot, index) in (skip..self.items.len()).take(visible).enumerate() {
            let row = inner.y.saturating_add(slot as u16);
            hitmap.add_line(inner.x, row, inner.width, HitTarget::OverlayItem { index });
        }
    }
}
