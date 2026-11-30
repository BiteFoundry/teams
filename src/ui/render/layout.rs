//! 3-tier responsive terminal width modes and pane layout computation.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

use crate::ui::app::{Focus, NarrowPane};

/// 3-tier responsive terminal width modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    /// >= 120 columns: Nav rail + Nav pane + Chat + optional Right Thread Drawer.
    Wide,
    /// 80..=119 columns: Nav pane + Main (Chat or Thread drawer split/swap).
    Medium,
    /// < 80 columns: Single active pane (`NarrowPane`) with compact top bar.
    Narrow,
}

pub fn layout_mode(width: u16) -> LayoutMode {
    if width >= 120 {
        LayoutMode::Wide
    } else if width >= 80 {
        LayoutMode::Medium
    } else {
        LayoutMode::Narrow
    }
}

#[derive(Debug, Clone, Default)]
pub struct LayoutPlan {
    pub mode: Option<LayoutMode>,
    pub top_bar: Option<Rect>,
    pub compact_bar: Option<Rect>,
    pub rail: Option<Rect>,
    pub nav: Option<Rect>,
    pub chat: Option<Rect>,
    pub thread: Option<Rect>,
    pub composer: Option<Rect>,
    pub status: Rect,
}

pub fn compute_layout(
    area: Rect,
    show_nav_rail: bool,
    thread_open: bool,
    auto_thread_pane: bool,
    narrow_pane: NarrowPane,
    composer_height: u16,
) -> LayoutPlan {
    compute_layout_with_options(
        area,
        show_nav_rail,
        thread_open,
        auto_thread_pane,
        narrow_pane,
        composer_height,
        true,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_layout_with_options(
    area: Rect,
    show_nav_rail: bool,
    thread_open: bool,
    auto_thread_pane: bool,
    narrow_pane: NarrowPane,
    composer_height: u16,
    show_composer: bool,
    show_top_bar: bool,
) -> LayoutPlan {
    compute_layout_with_widths(
        area,
        show_nav_rail,
        thread_open,
        auto_thread_pane,
        narrow_pane,
        composer_height,
        show_composer,
        show_top_bar,
        None,
        None,
    )
}

struct LayoutParams {
    body: Rect,
    status: Rect,
    show_nav_rail: bool,
    thread_open: bool,
    comp_h: u16,
    show_composer: bool,
    nav_width_override: Option<u16>,
    thread_width_override: Option<u16>,
}

#[allow(clippy::too_many_arguments)]
pub fn compute_layout_with_widths(
    area: Rect,
    show_nav_rail: bool,
    thread_open: bool,
    _auto_thread_pane: bool,
    narrow_pane: NarrowPane,
    composer_height: u16,
    show_composer: bool,
    _show_top_bar: bool,
    nav_width_override: Option<u16>,
    thread_width_override: Option<u16>,
) -> LayoutPlan {
    let mode = layout_mode(area.width);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let body = rows[0];
    let status = rows[1];

    let comp_h = if show_composer {
        composer_height.clamp(2, (body.height / 2).clamp(4, 12))
    } else {
        0
    };

    let params = LayoutParams {
        body,
        status,
        show_nav_rail,
        thread_open,
        comp_h,
        show_composer,
        nav_width_override,
        thread_width_override,
    };

    match mode {
        LayoutMode::Wide => layout_wide(&params),
        LayoutMode::Medium => layout_medium(area.width, &params),
        LayoutMode::Narrow => layout_narrow(narrow_pane, &params),
    }
}

fn layout_wide(p: &LayoutParams) -> LayoutPlan {
    let nav_w = if p.show_nav_rail {
        match p.nav_width_override {
            Some(w) => w.clamp(16, (p.body.width / 2).max(16)),
            None => 28u16,
        }
    } else {
        0
    };
    let nav_sep_w = if nav_w > 0 { 1u16 } else { 0 };
    let avail_after_nav = p.body.width.saturating_sub(nav_w + nav_sep_w);
    let thread_w = if p.thread_open {
        let default_w = (avail_after_nav * 40 / 100).clamp(38, 52);
        match p.thread_width_override {
            Some(w) => w.clamp(24, avail_after_nav.saturating_sub(24).max(24)),
            None => default_w,
        }
    } else {
        0
    };
    let thread_sep_w = if thread_w > 0 { 1u16 } else { 0 };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(nav_w),
            Constraint::Length(nav_sep_w),
            Constraint::Min(20),
            Constraint::Length(thread_sep_w),
            Constraint::Length(thread_w),
        ])
        .split(p.body);

    let (chat_rect, comp_rect) = if p.show_composer {
        let center_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(4), Constraint::Length(p.comp_h)])
            .split(cols[2]);
        (Some(center_rows[0]), Some(center_rows[1]))
    } else {
        (Some(cols[2]), None)
    };

    LayoutPlan {
        mode: Some(LayoutMode::Wide),
        top_bar: None,
        compact_bar: None,
        rail: None,
        nav: (nav_w > 0).then_some(cols[0]),
        chat: chat_rect,
        thread: (thread_w > 0).then_some(cols[4]),
        composer: comp_rect,
        status: p.status,
    }
}

fn layout_medium(area_width: u16, p: &LayoutParams) -> LayoutPlan {
    let nav_w = if p.show_nav_rail {
        let default_w = if area_width >= 100 { 26u16 } else { 24u16 };
        match p.nav_width_override {
            Some(w) => w.clamp(16, (p.body.width / 2).max(16)),
            None => default_w,
        }
    } else {
        0
    };
    let nav_sep_w = if nav_w > 0 { 1u16 } else { 0 };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(nav_w),
            Constraint::Length(nav_sep_w),
            Constraint::Min(20),
        ])
        .split(p.body);

    let (main_rect, comp_rect) = if p.show_composer {
        let main_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(4), Constraint::Length(p.comp_h)])
            .split(cols[2]);
        (main_rows[0], Some(main_rows[1]))
    } else {
        (cols[2], None)
    };

    let (chat, thread) = if p.thread_open {
        (None, Some(main_rect))
    } else {
        (Some(main_rect), None)
    };

    LayoutPlan {
        mode: Some(LayoutMode::Medium),
        top_bar: None,
        compact_bar: None,
        rail: None,
        nav: (nav_w > 0).then_some(cols[0]),
        chat,
        thread,
        composer: comp_rect,
        status: p.status,
    }
}

fn layout_narrow(narrow_pane: NarrowPane, p: &LayoutParams) -> LayoutPlan {
    let v = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(3)])
        .split(p.body);
    let compact_bar = Some(v[0]);
    let content = v[1];

    match narrow_pane {
        NarrowPane::List => LayoutPlan {
            mode: Some(LayoutMode::Narrow),
            top_bar: None,
            compact_bar,
            rail: None,
            nav: Some(content),
            chat: None,
            thread: None,
            composer: None,
            status: p.status,
        },
        NarrowPane::Chat => {
            let (chat_rect, comp_rect) = if p.show_composer {
                let split = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(4), Constraint::Length(p.comp_h)])
                    .split(content);
                (Some(split[0]), Some(split[1]))
            } else {
                (Some(content), None)
            };
            LayoutPlan {
                mode: Some(LayoutMode::Narrow),
                top_bar: None,
                compact_bar,
                rail: None,
                nav: None,
                chat: chat_rect,
                thread: None,
                composer: comp_rect,
                status: p.status,
            }
        }
        NarrowPane::Thread => {
            let (thread_rect, comp_rect) = if p.show_composer {
                let split = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Min(4), Constraint::Length(p.comp_h)])
                    .split(content);
                (Some(split[0]), Some(split[1]))
            } else {
                (Some(content), None)
            };
            LayoutPlan {
                mode: Some(LayoutMode::Narrow),
                top_bar: None,
                compact_bar,
                rail: None,
                nav: None,
                chat: None,
                thread: thread_rect,
                composer: comp_rect,
                status: p.status,
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn compute_layout_with_zoom(
    area: Rect,
    show_nav_rail: bool,
    thread_open: bool,
    auto_thread_pane: bool,
    narrow_pane: NarrowPane,
    composer_height: u16,
    show_composer: bool,
    show_top_bar: bool,
    nav_width_override: Option<u16>,
    thread_width_override: Option<u16>,
    zoomed_pane: Option<Focus>,
) -> LayoutPlan {
    let Some(zoom_target) = zoomed_pane else {
        return compute_layout_with_widths(
            area,
            show_nav_rail,
            thread_open,
            auto_thread_pane,
            narrow_pane,
            composer_height,
            show_composer,
            show_top_bar,
            nav_width_override,
            thread_width_override,
        );
    };

    let mode = layout_mode(area.width);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let body = rows[0];
    let status = rows[1];

    let comp_h = if show_composer {
        composer_height.clamp(2, (body.height / 2).clamp(4, 12))
    } else {
        0
    };

    let (main_rect, comp_rect) = if show_composer {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(4), Constraint::Length(comp_h)])
            .split(body);
        (split[0], Some(split[1]))
    } else {
        (body, None)
    };

    let zoom_thread = zoom_target == Focus::Thread && thread_open;
    LayoutPlan {
        mode: Some(mode),
        top_bar: None,
        compact_bar: None,
        rail: None,
        nav: None,
        chat: (!zoom_thread).then_some(main_rect),
        thread: zoom_thread.then_some(main_rect),
        composer: comp_rect,
        status,
    }
}
