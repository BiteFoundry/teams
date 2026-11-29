//! Terminal and agent safe-output sanitization for untrusted external text.

pub use bitefoundry_runtime::safe_text::{
    is_openable_url, sanitize_terminal_inline, sanitize_terminal_text,
};
