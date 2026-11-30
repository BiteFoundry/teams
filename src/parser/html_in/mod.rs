//! Teams HTML + attachment parser into `Vec<RichBlock>`, plain text, and GFM Markdown,
//! backed by `bitefoundry_html::rich_ast`.

mod convert;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use bitefoundry_html::rich_ast::{
    self, collect_raw_text, compute_cache_key, parse_html_to_blocks_with_hooks,
    parse_markdown_to_blocks, CustomBlockFormatter, FastHash64, HookDecision, HtmlCacheKey,
    HtmlEmitSink, HtmlIngressHooks, HtmlParseCache, RichBlock as AstBlock,
    TextStyleFlags as AstFlags, DEFAULT_CACHE_CAPACITY, DEFAULT_MAX_HTML_BYTES,
};
use scraper::ElementRef;

use crate::{
    models::{AttachmentInfo, MentionInfo, RichBlock},
    parser::card_in::{is_card_content_type, parse_card_attachment},
};

pub(crate) use convert::extract_hosted_content_id;
use convert::{
    ast_block_to_model_unit, ast_blocks_to_model, is_emoji_sprite_img, model_block_to_ast,
    non_empty_attr, parse_plain_with_entities_preserving_newlines,
};

const HTML_CACHE_MAX_ENTRIES: usize = DEFAULT_CACHE_CAPACITY;
const HTML_CACHE_MAX_HTML_BYTES: usize = DEFAULT_MAX_HTML_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TeamsCardExt {
    pub(super) title: Option<String>,
    pub(super) subtitle: Option<String>,
    pub(super) facts: Vec<(String, String)>,
    pub(super) body_lines: Vec<String>,
    pub(super) actions: Vec<(String, String)>,
}

struct TeamsCardFormatter;

impl CustomBlockFormatter<TeamsCardExt> for TeamsCardFormatter {
    fn format_plain(&self, card: &TeamsCardExt) -> Option<String> {
        let card_plain = |raw: &str| -> String {
            let spans = crate::parser::card_in::parse_card_markdown_spans(raw);
            if spans.is_empty() {
                raw.to_string()
            } else {
                spans.iter().map(|s| s.text.as_str()).collect()
            }
        };
        let mut lines = Vec::new();
        if let Some(t) = card.title.as_deref().filter(|s| !s.is_empty()) {
            lines.push(card_plain(t));
        }
        if let Some(sub) = card.subtitle.as_deref().filter(|s| !s.is_empty()) {
            lines.push(card_plain(sub));
        }
        for bl in &card.body_lines {
            if !bl.is_empty() {
                lines.push(card_plain(bl));
            }
        }
        for (k, v) in &card.facts {
            let kp = card_plain(k);
            let vp = card_plain(v);
            if kp.is_empty() {
                lines.push(vp);
            } else {
                lines.push(format!("{kp}: {vp}"));
            }
        }
        for (label, target) in &card.actions {
            if target.is_empty() {
                lines.push(format!("[{label}]"));
            } else {
                lines.push(format!("[{label}] ({target})"));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn format_markdown(&self, card: &TeamsCardExt) -> Option<String> {
        let mut lines = Vec::new();
        if let Some(t) = card.title.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("> **{t}**"));
        }
        if let Some(sub) = card.subtitle.as_deref().filter(|s| !s.is_empty()) {
            lines.push(format!("> *{sub}*"));
        }
        for bl in &card.body_lines {
            if !bl.is_empty() {
                lines.push(format!("> {bl}"));
            }
        }
        for (k, v) in &card.facts {
            lines.push(format!("> - **{k}**: {v}"));
        }
        if !card.actions.is_empty() {
            let btns: Vec<String> = card
                .actions
                .iter()
                .map(|(label, url)| {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        format!("[{label}]({url})")
                    } else {
                        format!("[{label}]")
                    }
                })
                .collect();
            lines.push(format!("> {}", btns.join(" · ")));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }
}

static HTML_PARSE_CACHE: OnceLock<Mutex<HtmlParseCache<TeamsCardExt>>> = OnceLock::new();

fn compute_options_fingerprint(attachments: &[AttachmentInfo], mentions: &[MentionInfo]) -> u64 {
    let mut h = FastHash64::new(0x5445_414d_535f_4f50);
    h.mix_word(attachments.len() as u64);
    for att in attachments {
        h.write_str(&att.id);
        h.write_str(&att.content_type);
        h.write_opt_str(att.name.as_deref());
        h.write_opt_str(att.content_url.as_deref());
        h.write_opt_str(att.content_json.as_deref());
        h.write_opt_str(att.thumbnail_url.as_deref());
    }
    h.mix_word(mentions.len() as u64);
    for m in mentions {
        h.mix_word(m.id as u64);
        h.write_str(&m.user_id);
        h.write_str(&m.display_name);
    }
    h.finish()
}

fn compute_parse_fingerprint(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> HtmlCacheKey {
    compute_cache_key(html, compute_options_fingerprint(attachments, mentions))
}

fn try_fast_path_plain_or_empty(
    html: &str,
    attachments: &[AttachmentInfo],
) -> Option<Arc<[RichBlock]>> {
    if !attachments.is_empty() {
        return None;
    }
    if html.trim().is_empty() {
        return Some(Arc::from([]));
    }
    if !html.contains('<') && !html.contains('\0') {
        if !html.contains('&') {
            return Some(Arc::from(parse_plain_markdown_blocks(html)));
        }
        let ast = parse_plain_with_entities_preserving_newlines(html);
        return Some(Arc::from(ast_blocks_to_model(&ast)));
    }
    None
}

/// Parses an HTML-free plain-text / Markdown message into `Vec<RichBlock>` via
/// `bitefoundry_html::rich_ast::parse_markdown_to_blocks`.
pub fn parse_plain_markdown_blocks(input: &str) -> Vec<RichBlock> {
    let ast = parse_markdown_to_blocks(input);
    ast.iter().filter_map(ast_block_to_model_unit).collect()
}

pub fn parse_message_blocks_arc(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> Arc<[RichBlock]> {
    if let Some(fast) = try_fast_path_plain_or_empty(html, attachments) {
        return fast;
    }
    if html.len() > HTML_CACHE_MAX_HTML_BYTES {
        return Arc::from(parse_message_blocks_uncached(html, attachments, mentions));
    }

    let key = compute_parse_fingerprint(html, attachments, mentions);
    let cache =
        HTML_PARSE_CACHE.get_or_init(|| Mutex::new(HtmlParseCache::new(HTML_CACHE_MAX_ENTRIES)));
    let ast_arc = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(&key)
    };
    if let Some(cached) = ast_arc {
        return Arc::from(ast_blocks_to_model(&cached));
    }

    let parsed_ast: Arc<[AstBlock<TeamsCardExt>]> =
        Arc::from(parse_message_ast_uncached(html, attachments, mentions));
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key, Arc::clone(&parsed_ast));
    }
    Arc::from(ast_blocks_to_model(&parsed_ast))
}

pub fn parse_message_blocks(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> Vec<RichBlock> {
    parse_message_blocks_arc(html, attachments, mentions).to_vec()
}

pub(crate) fn parse_message_blocks_no_cache(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> Arc<[RichBlock]> {
    if let Some(fast) = try_fast_path_plain_or_empty(html, attachments) {
        return fast;
    }
    Arc::from(parse_message_blocks_uncached(html, attachments, mentions))
}

fn parse_message_blocks_uncached(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> Vec<RichBlock> {
    let ast = parse_message_ast_uncached(html, attachments, mentions);
    ast_blocks_to_model(&ast)
}

fn parse_message_ast_uncached(
    html: &str,
    attachments: &[AttachmentInfo],
    mentions: &[MentionInfo],
) -> Vec<AstBlock<TeamsCardExt>> {
    let mut hooks = TeamsHtmlHooks::new(attachments, mentions);
    let mut blocks = if html.trim().is_empty() {
        Vec::new()
    } else if !html.contains('<') && !html.contains('\0') {
        if !html.contains('&') {
            rich_ast::parse_markdown_to_blocks_ext::<TeamsCardExt>(html)
        } else {
            parse_plain_with_entities_preserving_newlines(html)
        }
    } else {
        parse_html_to_blocks_with_hooks(html, &mut hooks)
    };
    hooks.append_unseen_attachments(&mut blocks);
    blocks
}

pub fn blocks_to_plain(blocks: &[RichBlock]) -> String {
    let ast: Vec<AstBlock<TeamsCardExt>> = blocks.iter().map(model_block_to_ast).collect();
    rich_ast::blocks_to_plain_formatted(&ast, &TeamsCardFormatter)
}

pub fn blocks_to_markdown(blocks: &[RichBlock]) -> String {
    let ast: Vec<AstBlock<TeamsCardExt>> = blocks.iter().map(model_block_to_ast).collect();
    rich_ast::blocks_to_markdown_formatted(&ast, &TeamsCardFormatter)
}

struct TeamsHtmlHooks<'a> {
    attachments: &'a [AttachmentInfo],
    mentions: &'a [MentionInfo],
    seen_attachments: HashSet<String>,
    seen_inline_srcs: HashSet<String>,
    seen_hosted_ids: HashSet<String>,
}

impl<'a> TeamsHtmlHooks<'a> {
    fn new(attachments: &'a [AttachmentInfo], mentions: &'a [MentionInfo]) -> Self {
        Self {
            attachments,
            mentions,
            seen_attachments: HashSet::new(),
            seen_inline_srcs: HashSet::new(),
            seen_hosted_ids: HashSet::new(),
        }
    }

    fn attachment_to_ast(att: &AttachmentInfo) -> AstBlock<TeamsCardExt> {
        if is_card_content_type(&att.content_type) {
            if let Some(RichBlock::Card {
                title,
                subtitle,
                facts,
                body_lines,
                actions,
            }) = parse_card_attachment(att)
            {
                return AstBlock::Custom(TeamsCardExt {
                    title,
                    subtitle,
                    facts,
                    body_lines,
                    actions,
                });
            }
        }
        AstBlock::AttachmentChip {
            id: att.id.clone(),
            name: att.name.clone(),
        }
    }

    fn is_seen_inline_attachment(&self, att: &AttachmentInfo) -> bool {
        if let Some(url) = att.content_url.as_deref() {
            if self.seen_inline_srcs.contains(url) {
                return true;
            }
            if let Some(hid) = extract_hosted_content_id(url) {
                if self.seen_hosted_ids.contains(hid) {
                    return true;
                }
            }
        }
        let att_hid = att.id.strip_prefix("hosted:").unwrap_or(&att.id);
        self.seen_hosted_ids.contains(att_hid)
    }

    fn append_unseen_attachments(&self, blocks: &mut Vec<AstBlock<TeamsCardExt>>) {
        for att in self.attachments {
            if !self.seen_attachments.contains(&att.id)
                && !self.is_seen_inline_attachment(att)
                && !att.is_message_reference()
            {
                blocks.push(Self::attachment_to_ast(att));
            }
        }
    }
}

impl HtmlIngressHooks<TeamsCardExt> for TeamsHtmlHooks<'_> {
    fn on_element(
        &mut self,
        el_ref: ElementRef<'_>,
        style: AstFlags,
        href: Option<&str>,
        sink: &mut HtmlEmitSink<TeamsCardExt>,
    ) -> HookDecision {
        let el = el_ref.value();
        match el.name() {
            "at" => {
                let inner = collect_raw_text(el_ref);
                let trimmed = inner.trim();
                let name = if !trimmed.is_empty() {
                    trimmed.to_string()
                } else if let Some(id_val) = el.attr("id").and_then(|v| v.parse::<i32>().ok()) {
                    self.mentions
                        .iter()
                        .find(|m| m.id == id_val)
                        .map(|m| m.display_name.clone())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if !name.is_empty() {
                    let display = if name.starts_with('@') {
                        name
                    } else {
                        format!("@{name}")
                    };
                    sink.push_raw_span(&display, style | AstFlags::MENTION, href);
                }
                HookDecision::Handled
            }
            "attachment" => {
                sink.flush_paragraph();
                if let Some(id) = el.attr("id").map(str::trim).filter(|s| !s.is_empty()) {
                    self.seen_attachments.insert(id.to_string());
                    if let Some(att) = self.attachments.iter().find(|a| a.id == id) {
                        if !att.is_message_reference() {
                            sink.push_block(Self::attachment_to_ast(att));
                        }
                    } else {
                        sink.push_block(AstBlock::AttachmentChip {
                            id: id.to_string(),
                            name: None,
                        });
                    }
                }
                HookDecision::Handled
            }
            "emoji" => {
                let emoji_text = non_empty_attr(el, "alt")
                    .or_else(|| non_empty_attr(el, "title"))
                    .map(str::to_string)
                    .or_else(|| {
                        el_ref.descendants().find_map(|desc| {
                            let desc_el = ElementRef::wrap(desc)?;
                            if desc_el.value().name() == "img" {
                                non_empty_attr(desc_el.value(), "alt")
                                    .or_else(|| non_empty_attr(desc_el.value(), "title"))
                                    .map(str::to_string)
                            } else {
                                None
                            }
                        })
                    });
                if let Some(alt) = emoji_text {
                    sink.push_raw_span(&alt, style, href);
                    HookDecision::Handled
                } else {
                    HookDecision::Continue
                }
            }
            "img" => {
                if is_emoji_sprite_img(el) {
                    if let Some(alt) =
                        non_empty_attr(el, "alt").or_else(|| non_empty_attr(el, "title"))
                    {
                        sink.push_raw_span(alt, style, href);
                    }
                    return HookDecision::Handled;
                }
                if let Some(src) = el.attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                    self.seen_inline_srcs.insert(src.to_string());
                    if let Some(hid) = extract_hosted_content_id(src) {
                        self.seen_hosted_ids.insert(hid.to_string());
                    }
                }
                HookDecision::Continue
            }
            _ => HookDecision::Continue,
        }
    }

    fn should_skip_quote_element(&mut self, el_ref: ElementRef<'_>) -> bool {
        el_ref.value().attr("itemprop") == Some("time")
    }
}
