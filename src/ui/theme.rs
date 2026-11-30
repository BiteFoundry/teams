//! Semantic multi-depth color & style tokens for the Microsoft Teams TUI.
//!
//! Embeds `bitefoundry_theme::SemanticStyles` via `Deref` so all core tokens and
//! shared Ratatui style helpers are inherited automatically while preserving
//! Teams-specific semantic colors and Microsoft Graph presence indicators.

use std::{ops::Deref, path::Path};

use bitefoundry_theme::{
    BrandAccent, NamedThemeResolution, SemanticStyles, TerminalColorTier, ThemeTokens,
};
use ratatui::style::{Color, Style};

use crate::config::ThemePreset;

/// Native Microsoft Teams Indigo brand DNA overlay (`#5B5FC7` light / `#8B8FF0` dark).
///
/// Automatically tints neutral transparent-canvas presets (`editorial-light`,
/// `editorial-dark`, `default`) while preserving full colored presets (`midnight-dark`,
/// `tokyo-night`, `catppuccin`, `gruvbox`, etc.) verbatim.
pub const TEAMS_BRAND: BrandAccent = BrandAccent {
    primary_light: Color::Rgb(91, 95, 199), // #5B5FC7 Teams Indigo
    primary_dark: Color::Rgb(139, 143, 240), // #8B8FF0 Teams Indigo Dark
    secondary_light: Color::Rgb(68, 71, 145), // #444791 Deep Teams Indigo
    secondary_dark: Color::Rgb(166, 169, 250), // #A6A9FA Soft Lavender Indigo
    tertiary_light: Color::Rgb(123, 131, 235), // #7B83EB Teams Periwinkle
    tertiary_dark: Color::Rgb(199, 202, 255), // #C7CAFF Light Periwinkle
    pill_fg_light: Color::Rgb(68, 71, 145), // #444791
    pill_bg_light: Color::Rgb(232, 235, 250), // #E8EBFA
    pill_fg_dark: Color::Rgb(166, 169, 250), // #A6A9FA
    pill_bg_dark: Color::Rgb(42, 45, 86),   // #2A2D56
    pill_hover_fg_light: Color::Rgb(255, 255, 255), // #FFFFFF
    pill_hover_bg_light: Color::Rgb(91, 95, 199), // #5B5FC7
    pill_hover_fg_dark: Color::Rgb(18, 20, 36), // #121424
    pill_hover_bg_dark: Color::Rgb(139, 143, 240), // #8B8FF0
    selected_fg_light: Color::Rgb(47, 50, 122), // #2F327A
    selected_bg_light: Color::Rgb(232, 235, 250), // #E8EBFA
    selected_fg_dark: Color::Rgb(232, 235, 250), // #E8EBFA
    selected_bg_dark: Color::Rgb(47, 50, 96), // #2F3260
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub styles: SemanticStyles,
    // Teams-specific semantic surfaces & accents
    pub bg_mention_me: Color,
    pub bg_reaction_me: Color,
    pub fg_mention_me: Color,
    pub own: Color,
    pub unread: Color,
    pub unread_divider: Color,
    pub reply: Color,
    // Legacy-compatible aliases used across TUI views/overlays
    pub fg: Color,
    pub muted: Color,
    pub date_separator: Color,
    pub toast: Color,
    pub code_bg: Color,
    pub subject: Color,
}

impl Deref for Theme {
    type Target = SemanticStyles;

    fn deref(&self) -> &Self::Target {
        &self.styles
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::midnight_dark()
    }
}

impl Theme {
    /// Builds a Teams TUI [`Theme`] from shared [`ThemeTokens`] with Teams Native Indigo Brand DNA.
    pub fn from_tokens(t: &ThemeTokens) -> Self {
        let styles = SemanticStyles::with_brand_accent(t.clone(), TEAMS_BRAND);
        let t = styles.tokens();
        let (fg_mention_me, bg_mention_me) = t.mention_colors();
        let bg_reaction_me = if t.no_color {
            Color::Reset
        } else if t.ansi16_only {
            Color::Blue
        } else if t.is_terminal_inherit() || t.is_light {
            t.bg_selected
        } else {
            t.tag_bg
        };

        let own = t.accent_soft;
        let unread = t.tag_fg;
        let unread_divider = t.error;
        let reply = t.accent;
        let fg = t.fg_primary;
        let muted = t.fg_muted;
        let date_separator = t.divider;
        let toast = t.toast_color();
        let code_bg = t.bg_code;
        let subject = t.accent_soft;

        Self {
            styles,
            bg_mention_me,
            bg_reaction_me,
            fg_mention_me,
            own,
            unread,
            unread_divider,
            reply,
            fg,
            muted,
            date_separator,
            toast,
            code_bg,
            subject,
        }
    }

    /// Exports this [`Theme`] as shared [`ThemeTokens`] (e.g. for `bitefoundry_theme::draw_theme_picker`).
    pub fn to_tokens(&self) -> ThemeTokens {
        self.styles.tokens().clone()
    }

    /// Discovers built-in and user `.toml` themes from the shared and app theme directories.
    pub fn discover_catalog(config_dir: &Path) -> bitefoundry_theme::ThemeCatalog {
        bitefoundry_theme::discover_app_themes(config_dir)
    }

    /// Resolves the active theme with precedence:
    /// 1. `NO_COLOR` env var (non-empty)
    /// 2. `--theme <name>` CLI override
    /// 3. Persisted `config.theme_name`
    /// 4. Legacy `config.theme` (`ThemePreset`)
    pub fn resolve_theme(
        preset: ThemePreset,
        theme_name: Option<&str>,
        cli_override: Option<&str>,
        config_dir: &Path,
    ) -> Self {
        match bitefoundry_theme::resolve_named_theme(cli_override, theme_name, config_dir) {
            NamedThemeResolution::NoColor => Self::no_color(),
            NamedThemeResolution::Auto => Self::detect(ThemePreset::Auto),
            NamedThemeResolution::Resolved(tokens) => Self::from_tokens(&tokens),
            NamedThemeResolution::Unresolved => Self::detect(preset),
        }
    }

    /// Detects terminal color capabilities when `preset == ThemePreset::Auto`, or applies explicit preset.
    pub fn detect(preset: ThemePreset) -> Self {
        if preset == ThemePreset::NoColor || bitefoundry_theme::is_no_color_env() {
            return Self::no_color();
        }
        match preset {
            ThemePreset::Dark => Self::midnight_dark(),
            ThemePreset::Light => Self::daylight_light(),
            ThemePreset::Ansi256 => Self::ansi256(),
            ThemePreset::Ansi16 => Self::ansi16(),
            ThemePreset::NoColor => Self::no_color(),
            ThemePreset::Auto => match bitefoundry_theme::detect_terminal_tier() {
                TerminalColorTier::TrueColor => Self::midnight_dark(),
                TerminalColorTier::Ansi256 => Self::ansi256(),
                TerminalColorTier::Ansi16 => Self::ansi16(),
                TerminalColorTier::NoColor => Self::no_color(),
            },
        }
    }

    pub fn midnight_dark() -> Self {
        let mut theme =
            Self::from_tokens(&bitefoundry_theme::midnight_dark().with_transparent_canvas());
        theme.own = Color::Rgb(125, 207, 255);
        theme.bg_reaction_me = Color::Rgb(36, 52, 77);
        theme
    }

    pub fn daylight_light() -> Self {
        let mut theme =
            Self::from_tokens(&bitefoundry_theme::daylight_light().with_transparent_canvas());
        theme.own = Color::Rgb(11, 114, 133);
        theme.unread = Color::Rgb(103, 65, 217);
        theme.unread_divider = Color::Rgb(224, 49, 49);
        theme.bg_reaction_me = Color::Rgb(215, 231, 255);
        theme
    }

    pub fn ansi256() -> Self {
        let mut theme = Self::from_tokens(&bitefoundry_theme::ansi256());
        theme.own = Color::Indexed(81);
        theme.reply = Color::Indexed(75);
        theme.bg_mention_me = Color::Indexed(58);
        theme.bg_reaction_me = Color::Indexed(24);
        theme.fg_mention_me = Color::Indexed(221);
        theme
    }

    pub fn ansi16() -> Self {
        let mut theme = Self::from_tokens(&bitefoundry_theme::ansi16());
        theme.reply = Color::Blue;
        theme
    }

    pub fn no_color() -> Self {
        Self::from_tokens(&bitefoundry_theme::no_color())
    }

    /// Non-destructive selection style: tints background without clobbering child span foreground colors!
    pub fn selection(&self) -> Style {
        self.styles.row_selection_style()
    }

    pub fn reaction_style(&self, me_reacted: bool) -> Style {
        self.styles
            .reaction_pill_style(me_reacted, self.bg_reaction_me)
    }

    /// Returns a human-readable display label for a saved or overridden theme ID.
    pub fn display_label_for(name: &str) -> String {
        bitefoundry_theme::display_label_for(name)
    }

    /// Maps Microsoft Graph presence availability to a colorblind-safe glyph and color.
    pub fn presence_indicator(&self, availability: Option<&str>) -> (&'static str, Color) {
        match availability {
            Some("Available" | "AvailableIdle") => ("●", self.success),
            Some("Busy" | "BusyIdle") => ("●", self.error),
            Some("DoNotDisturb") => ("⊘", self.error),
            Some("Away" | "BeRightBack") => ("◐", self.warning),
            _ => ("○", self.fg_muted),
        }
    }

    /// Icon-set-aware variant of [`Self::presence_indicator`] that degrades cleanly to
    /// 7-bit ASCII glyphs under `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, or `TERM=dumb`.
    pub fn presence_indicator_for_icons(
        &self,
        availability: Option<&str>,
        icons: &bitefoundry_tui_chrome::IconSet,
    ) -> (&'static str, Color) {
        if !icons.is_ascii() {
            return self.presence_indicator(availability);
        }
        match availability {
            Some("Available" | "AvailableIdle") => (icons.active_dot, self.success),
            Some("Busy" | "BusyIdle") => (icons.bullet, self.error),
            Some("DoNotDisturb") => (icons.error, self.error),
            Some("Away" | "BeRightBack") => ("~", self.warning),
            _ => ("o", self.fg_muted),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct NoColorGuard {
        prev: Option<String>,
    }

    impl NoColorGuard {
        fn set(val: Option<&str>) -> Self {
            let prev = std::env::var("NO_COLOR").ok();
            match val {
                Some(v) => std::env::set_var("NO_COLOR", v),
                None => std::env::remove_var("NO_COLOR"),
            }
            Self { prev }
        }
    }

    impl Drop for NoColorGuard {
        fn drop(&mut self) {
            match self.prev.as_deref() {
                Some(v) => std::env::set_var("NO_COLOR", v),
                None => std::env::remove_var("NO_COLOR"),
            }
        }
    }

    #[test]
    fn author_colors_are_stable_and_empty_safe() {
        let theme = Theme::default();
        assert_eq!(
            theme.author("alice@contoso.com"),
            theme.author("alice@contoso.com")
        );
        let _ = theme.author("");
    }

    #[test]
    fn presence_indicators_map_teams_states_with_accessible_glyphs() {
        let theme = Theme::default();
        assert_eq!(
            theme.presence_indicator(Some("Available")),
            ("●", theme.success)
        );
        assert_eq!(theme.presence_indicator(Some("Busy")), ("●", theme.error));
        assert_eq!(
            theme.presence_indicator(Some("DoNotDisturb")),
            ("⊘", theme.error)
        );
        assert_eq!(theme.presence_indicator(Some("Away")), ("◐", theme.warning));
        assert_eq!(
            theme.presence_indicator(Some("Offline")),
            ("○", theme.fg_muted)
        );
        assert_eq!(theme.presence_indicator(None), ("○", theme.fg_muted));
    }

    #[test]
    fn selection_preserves_child_foreground_and_border_uses_accents() {
        let theme = Theme::default();
        assert_eq!(theme.selection().fg, None);
        assert_eq!(theme.selection().bg, Some(theme.bg_selected));
        assert_ne!(theme.border_style(true).fg, theme.border_style(false).fg);
    }

    #[test]
    fn presets_construct_cleanly() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = NoColorGuard::set(None);
        assert!(!Theme::detect(ThemePreset::Dark).no_color);
        assert!(!Theme::detect(ThemePreset::Light).no_color);
        assert!(!Theme::detect(ThemePreset::Ansi256).no_color);
        assert!(Theme::detect(ThemePreset::Ansi16).ansi16_only);
        assert!(Theme::detect(ThemePreset::NoColor).no_color);
    }

    #[test]
    fn from_tokens_and_to_tokens_preserve_core_palette_and_modes() {
        let dracula_tokens = bitefoundry_theme::dracula();
        let dracula = Theme::from_tokens(&dracula_tokens);
        assert!(!dracula.is_light);
        assert!(!dracula.no_color);
        assert_eq!(dracula.accent, dracula_tokens.accent);
        assert_eq!(dracula.bg_sidebar, dracula_tokens.bg_sidebar);
        assert_eq!(dracula.fg_primary, dracula_tokens.fg_primary);
        assert_eq!(dracula.fg, dracula_tokens.fg_primary);
        assert_eq!(dracula.author_palette, dracula_tokens.author_palette);

        let exported = dracula.to_tokens();
        assert_eq!(exported.accent, dracula_tokens.accent);
        assert_eq!(exported.bg_elevated, dracula_tokens.bg_elevated);
        assert_eq!(exported.fg_primary, dracula_tokens.fg_primary);
        assert_eq!(exported.is_light, dracula_tokens.is_light);

        let light_tokens = bitefoundry_theme::warm_paper();
        let light = Theme::from_tokens(&light_tokens);
        assert!(light.is_light);
        assert_eq!(light.toast, light_tokens.accent);

        let term_tokens = bitefoundry_theme::terminal_default();
        let term = Theme::from_tokens(&term_tokens);
        assert!(!term.no_color);
        assert_eq!(term.bg_canvas, Color::Reset);
        assert_eq!(term.bg_sidebar, Color::Reset);
        assert_eq!(term.fg_primary, Color::Reset);

        let mono = Theme::from_tokens(&bitefoundry_theme::no_color());
        assert!(mono.no_color);
        assert_eq!(mono.bg_mention_me, Color::Reset);
        assert_eq!(mono.toast, Color::Reset);
    }

    #[test]
    fn resolve_theme_supports_builtins_terminal_inherit_custom_toml_and_cli_override() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = NoColorGuard::set(None);
        let dir = tempfile::tempdir().unwrap();

        let nord = Theme::resolve_theme(ThemePreset::Dark, Some("nord"), None, dir.path());
        assert_eq!(nord.accent, bitefoundry_theme::nord().accent);

        let inherited = Theme::resolve_theme(ThemePreset::Dark, Some("default"), None, dir.path());
        assert!(!inherited.no_color);
        assert_eq!(inherited.bg_canvas, Color::Reset);
        assert_eq!(inherited.bg_sidebar, Color::Reset);
        assert_eq!(inherited.fg_primary, Color::Reset);

        let themes_dir = dir.path().join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("solar-flare.toml"),
            "name = \"Solar Flare\"\nbase = \"dracula\"\naccent = \"#ff6600\"\n",
        )
        .unwrap();
        let custom = Theme::resolve_theme(ThemePreset::Dark, Some("solar-flare"), None, dir.path());
        assert_eq!(custom.accent, Color::Rgb(255, 102, 0));
        assert_eq!(custom.bg_sidebar, bitefoundry_theme::dracula().bg_sidebar);

        let cli_wins = Theme::resolve_theme(
            ThemePreset::Light,
            Some("nord"),
            Some("catppuccin-mocha"),
            dir.path(),
        );
        assert_eq!(
            cli_wins.accent,
            bitefoundry_theme::catppuccin_mocha().accent
        );
        assert!(!cli_wins.is_light);

        let legacy_light = Theme::resolve_theme(ThemePreset::Light, None, None, dir.path());
        assert!(legacy_light.is_light);
        assert_eq!(legacy_light.accent, Theme::daylight_light().accent);
    }

    #[test]
    fn resolve_theme_respects_no_color_env_above_all() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = NoColorGuard::set(Some("1"));
        let dir = tempfile::tempdir().unwrap();

        let resolved = Theme::resolve_theme(
            ThemePreset::Dark,
            Some("dracula"),
            Some("tokyo-night"),
            dir.path(),
        );
        assert!(resolved.no_color);
        assert_eq!(resolved.accent, Color::Reset);
        assert_eq!(resolved.bg_sidebar, Color::Reset);
    }

    #[test]
    fn teams_brand_accent_tints_neutral_presets_and_preserves_colored_presets() {
        let light = Theme::from_tokens(&bitefoundry_theme::editorial_light());
        assert_eq!(light.accent, TEAMS_BRAND.primary_light);
        assert_eq!(light.border_focus, TEAMS_BRAND.primary_light);
        assert_eq!(light.brand_accent(), Some(&TEAMS_BRAND));

        let dark = Theme::from_tokens(&bitefoundry_theme::editorial_dark());
        assert_eq!(dark.accent, TEAMS_BRAND.primary_dark);
        assert_eq!(dark.border_focus, TEAMS_BRAND.primary_dark);

        let midnight = Theme::midnight_dark();
        assert_eq!(midnight.accent, bitefoundry_theme::midnight_dark().accent);
        assert_eq!(midnight.brand_accent(), Some(&TEAMS_BRAND));
    }
}
