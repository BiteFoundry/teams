//! Pure UI text and geometry helpers shared across views, overlays, and chrome rendering.

pub use bitefoundry_tui_chrome::truncate_width;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_width_handles_multibyte_korean() {
        assert_eq!(truncate_width("안녕하세요", 4), "안…");
        assert_eq!(truncate_width("abc", 5), "abc");
    }
}
