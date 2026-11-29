//! Link extraction from HTML, Markdown, bare URLs, and Teams messages / Adaptive Cards.

use scraper::{Html, Selector};

use crate::{
    models::{MessageItem, RichBlock},
    safe_text::is_openable_url,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedLink {
    pub label: String,
    pub url: String,
}

/// Extracts deduplicated, openable URLs from HTML (`<a href>`), Markdown (`[label](url)`), and bare `http(s)://` text.
pub fn extract_links_from_text(html: &str, plain: &str) -> Vec<ExtractedLink> {
    static A_HREF_SEL: std::sync::LazyLock<Selector> =
        std::sync::LazyLock::new(|| Selector::parse("a[href]").expect("valid a[href] selector"));

    let mut out: Vec<ExtractedLink> = Vec::new();

    if !html.trim().is_empty() {
        let doc = Html::parse_fragment(html);
        for el in doc.select(&A_HREF_SEL) {
            if let Some(href) = el.value().attr("href") {
                let label = collapse_ws(&el.text().collect::<Vec<_>>().join(" "));
                push_unique_link(&mut out, &label, href);
            }
        }

        let html_text = doc.root_element().text().collect::<Vec<_>>().join(" ");
        extract_markdown_links(&html_text, &mut out);
        extract_bare_urls(&html_text, &mut out);
    }

    if !plain.trim().is_empty() {
        extract_markdown_links(plain, &mut out);
        extract_bare_urls(plain, &mut out);
    }

    out
}

/// Extracts links from a single `MessageItem` (HTML, plain text, Markdown, and Adaptive Card actions).
pub fn extract_links_from_message(msg: &MessageItem) -> Vec<ExtractedLink> {
    let mut out = extract_links_from_text(&msg.body_html, &msg.body_plain);
    let eff_att = super::effective_attachments(msg);
    let blocks = super::parse_message_blocks_arc(&msg.body_html, &eff_att, &msg.mentions);
    for block in blocks.iter() {
        if let RichBlock::Card { actions, .. } = block {
            for (label, url) in actions {
                push_unique_link(&mut out, label, url);
            }
        }
    }
    out
}

/// Extracts deduplicated links across multiple messages (e.g. an open thread).
pub fn extract_links_from_messages(msgs: &[&MessageItem]) -> Vec<ExtractedLink> {
    let mut out: Vec<ExtractedLink> = Vec::new();
    for msg in msgs {
        for link in extract_links_from_message(msg) {
            push_unique_link(&mut out, &link.label, &link.url);
        }
    }
    out
}

fn push_unique_link(out: &mut Vec<ExtractedLink>, raw_label: &str, raw_url: &str) {
    let url = raw_url.trim();
    if !is_openable_url(url) {
        return;
    }
    let label = collapse_ws(raw_label);
    if let Some(existing) = out.iter_mut().find(|l| l.url == url) {
        if (existing.label.is_empty() || existing.label.eq_ignore_ascii_case(&existing.url))
            && !label.is_empty()
            && !label.eq_ignore_ascii_case(url)
        {
            existing.label = label;
        }
        return;
    }
    out.push(ExtractedLink {
        label,
        url: url.to_string(),
    });
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_markdown_links(text: &str, out: &mut Vec<ExtractedLink>) {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let label_start = i + 1;
            let mut j = label_start;
            while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b']' && bytes[j + 1] == b'(' {
                let label = &text[label_start..j];
                let url_start = j + 2;
                let mut k = url_start;
                let mut paren_depth = 0usize;
                while k < bytes.len() && bytes[k] != b'\n' {
                    match bytes[k] {
                        b'(' => paren_depth += 1,
                        b')' => {
                            if paren_depth == 0 {
                                break;
                            }
                            paren_depth -= 1;
                        }
                        _ => {}
                    }
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b')' {
                    let url = text[url_start..k].trim();
                    if is_openable_url(url) {
                        push_unique_link(out, label, url);
                        i = k + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
}

fn extract_bare_urls(text: &str, out: &mut Vec<ExtractedLink>) {
    let mut offset = 0usize;
    while offset < text.len() {
        let rest = &text[offset..];
        let next_https = rest.find("https://");
        let next_http = rest.find("http://");
        let Some(rel) = (match (next_https, next_http) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }) else {
            break;
        };

        let start = offset + rel;
        let tail = &text[start..];
        let end_rel = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
            .unwrap_or(tail.len());
        let candidate = trim_trailing_url_punct(&tail[..end_rel]);
        if is_openable_url(candidate) {
            push_unique_link(out, "", candidate);
        }
        offset = start + end_rel.max(1);
    }
}

fn trim_trailing_url_punct(mut s: &str) -> &str {
    while let Some(last) = s.chars().next_back() {
        match last {
            '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}' => {
                s = &s[..s.len() - last.len_utf8()];
            }
            ')' => {
                let opens = s.chars().filter(|&c| c == '(').count();
                let closes = s.chars().filter(|&c| c == ')').count();
                if closes > opens {
                    s = &s[..s.len() - 1];
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_html_markdown_and_bare_urls_deduplicated() {
        let html = r#"<p>See <a href="https://example.com/docs">Docs</a> and <a href="javascript:alert(1)">bad</a>.</p>"#;
        let plain = "Check [Release Notes](https://example.com/release) and https://example.com/docs plus https://en.wikipedia.org/wiki/Rust_(programming_language).";

        let links = extract_links_from_text(html, plain);
        assert_eq!(links.len(), 3);
        assert_eq!(
            links[0],
            ExtractedLink {
                label: "Docs".to_string(),
                url: "https://example.com/docs".to_string(),
            }
        );
        assert_eq!(
            links[1],
            ExtractedLink {
                label: "Release Notes".to_string(),
                url: "https://example.com/release".to_string(),
            }
        );
        assert_eq!(
            links[2],
            ExtractedLink {
                label: String::new(),
                url: "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_string(),
            }
        );
    }
}
