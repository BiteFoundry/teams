//! AST <-> `crate::models::RichBlock` conversion, plain-text entity decoding, and
//! Teams hosted-content / emoji sprite helpers.

use bitefoundry_html::rich_ast::{
    self, RichBlock as AstBlock, RichListItem, RichSpan as AstSpan, RichTable,
    TextStyleFlags as AstFlags,
};

use crate::models::{RichBlock, RichSpan, TextStyleFlags};

use super::TeamsCardExt;

fn decode_named_html_entity(name: &str) -> Option<char> {
    match name {
        "amp" | "AMP" => Some('&'),
        "lt" | "LT" => Some('<'),
        "gt" | "GT" => Some('>'),
        "quot" | "QUOT" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        "ndash" => Some('\u{2013}'),
        "mdash" => Some('\u{2014}'),
        "hellip" => Some('\u{2026}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201C}'),
        "rdquo" => Some('\u{201D}'),
        "bull" => Some('\u{2022}'),
        "middot" => Some('\u{00B7}'),
        "copy" | "COPY" => Some('\u{00A9}'),
        "reg" | "REG" => Some('\u{00AE}'),
        "trade" => Some('\u{2122}'),
        "times" => Some('\u{00D7}'),
        "divide" => Some('\u{00F7}'),
        "plusmn" => Some('\u{00B1}'),
        "larr" => Some('\u{2190}'),
        "rarr" => Some('\u{2192}'),
        "uarr" => Some('\u{2191}'),
        "darr" => Some('\u{2193}'),
        "euro" => Some('\u{20AC}'),
        "pound" => Some('\u{00A3}'),
        "yen" => Some('\u{00A5}'),
        _ => None,
    }
}

fn decode_numeric_html_entity(body: &str) -> Option<char> {
    let cp = if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).unwrap_or(0x11_0000)
    } else {
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        body.parse::<u32>().unwrap_or(0x11_0000)
    };
    if cp == 0 {
        return Some('\u{FFFD}');
    }
    Some(char::from_u32(cp).unwrap_or('\u{FFFD}'))
}

fn decode_plain_entities_and_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        match bytes[i] {
            b'\r' => {
                i += if i + 1 < len && bytes[i + 1] == b'\n' {
                    2
                } else {
                    1
                };
                out.push('\n');
            }
            b'&' => {
                let mut decoded_char = None;
                let max_end = (i + 16).min(len);
                if let Some(rel_semi) = bytes[i + 1..max_end].iter().position(|&b| b == b';') {
                    let entity = &input[i + 1..i + 1 + rel_semi];
                    decoded_char = if let Some(num) = entity.strip_prefix('#') {
                        decode_numeric_html_entity(num)
                    } else if entity.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        decode_named_html_entity(entity)
                    } else {
                        None
                    };
                    if let Some(ch) = decoded_char {
                        out.push(ch);
                        i = i + 1 + rel_semi + 1;
                    }
                }
                if decoded_char.is_none() {
                    out.push('&');
                    i += 1;
                }
            }
            _ => {
                let start = i;
                i += 1;
                while i < len && bytes[i] != b'&' && bytes[i] != b'\r' {
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }
    out
}

pub(super) fn parse_plain_with_entities_preserving_newlines(
    input: &str,
) -> Vec<AstBlock<TeamsCardExt>> {
    let normalized = decode_plain_entities_and_newlines(input);
    let trimmed = normalized.trim_matches(|c| c == ' ' || c == '\t' || c == '\n');
    if trimmed.is_empty() {
        Vec::new()
    } else {
        vec![AstBlock::Paragraph(vec![AstSpan::plain(trimmed)])]
    }
}

fn ast_span_to_model(sp: &AstSpan) -> RichSpan {
    RichSpan {
        text: sp.text.clone(),
        style: TextStyleFlags {
            bold: sp.style.is_bold(),
            italic: sp.style.is_italic(),
            strike: sp.style.is_strike(),
            underline: sp.style.is_underline(),
            code: sp.style.is_code(),
            mention: sp.style.is_mention(),
            link_url: sp.href.clone(),
        },
    }
}

fn model_span_to_ast(sp: &RichSpan) -> AstSpan {
    let mut flags = AstFlags::NONE;
    if sp.style.bold {
        flags |= AstFlags::BOLD;
    }
    if sp.style.italic {
        flags |= AstFlags::ITALIC;
    }
    if sp.style.strike {
        flags |= AstFlags::STRIKE;
    }
    if sp.style.underline {
        flags |= AstFlags::UNDERLINE;
    }
    if sp.style.code {
        flags |= AstFlags::CODE;
    }
    if sp.style.mention {
        flags |= AstFlags::MENTION;
    }
    AstSpan::styled(sp.text.clone(), flags, sp.style.link_url.clone())
}

fn list_item_to_model_spans(item: &RichListItem) -> Vec<RichSpan> {
    let mut out = Vec::with_capacity(item.spans.len() + 2);
    if item.depth > 0 {
        out.push(RichSpan::plain("  ".repeat(item.depth as usize)));
    }
    if let Some(checked) = item.checked {
        out.push(RichSpan::plain(if checked { "[x] " } else { "[ ] " }));
    }
    out.extend(item.spans.iter().map(ast_span_to_model));
    out
}

fn table_to_paragraph(table: &RichTable) -> Option<RichBlock> {
    let mut spans = Vec::new();
    let mut rendered_rows = 0usize;
    let push_row =
        |cells: &[Vec<AstSpan>], bold_cells: bool, out: &mut Vec<RichSpan>, row_idx: &mut usize| {
            if cells.is_empty() || cells.iter().all(|c| rich_ast::spans_are_blank(c)) {
                return;
            }
            if *row_idx > 0 {
                out.push(RichSpan::plain("\n"));
            }
            for (ci, cell) in cells.iter().enumerate() {
                if ci > 0 {
                    out.push(RichSpan::plain(" │ "));
                }
                for sp in cell {
                    let mut m = ast_span_to_model(sp);
                    if bold_cells {
                        m.style.bold = true;
                    }
                    if m.text.contains('\n') {
                        m.text = m.text.replace('\n', " ");
                    }
                    if !m.text.is_empty() {
                        out.push(m);
                    }
                }
            }
            *row_idx += 1;
        };
    if !table.headers.is_empty() {
        push_row(&table.headers, true, &mut spans, &mut rendered_rows);
    }
    for row in &table.rows {
        push_row(row, false, &mut spans, &mut rendered_rows);
    }
    (!spans.is_empty()).then_some(RichBlock::Paragraph(spans))
}

fn ast_block_to_model_common<Ext>(block: &AstBlock<Ext>) -> Option<RichBlock> {
    match block {
        AstBlock::Paragraph(s) => Some(RichBlock::Paragraph(
            s.iter().map(ast_span_to_model).collect(),
        )),
        AstBlock::Heading { level, spans } => Some(RichBlock::Heading {
            level: *level,
            spans: spans.iter().map(ast_span_to_model).collect(),
        }),
        AstBlock::Quote(s) => Some(RichBlock::Quote(s.iter().map(ast_span_to_model).collect())),
        AstBlock::CodeBlock { lang, code } => Some(RichBlock::CodeBlock {
            lang: lang.clone(),
            code: code.clone(),
        }),
        AstBlock::BulletList(items) => {
            let converted: Vec<Vec<RichSpan>> =
                items.iter().map(list_item_to_model_spans).collect();
            (!converted.is_empty()).then_some(RichBlock::BulletList(converted))
        }
        AstBlock::OrderedList { start, items } => {
            let mut spans = Vec::new();
            for (idx, (num, item)) in (*start..).zip(items.iter()).enumerate() {
                if idx > 0 {
                    spans.push(RichSpan::plain("\n"));
                }
                if item.depth > 0 {
                    spans.push(RichSpan::plain("  ".repeat(item.depth as usize)));
                }
                spans.push(RichSpan::plain(format!("{num}. ")));
                if let Some(checked) = item.checked {
                    spans.push(RichSpan::plain(if checked { "[x] " } else { "[ ] " }));
                }
                spans.extend(item.spans.iter().map(ast_span_to_model));
            }
            (!spans.is_empty()).then_some(RichBlock::Paragraph(spans))
        }
        AstBlock::Table(table) => table_to_paragraph(table),
        AstBlock::Divider => Some(RichBlock::Paragraph(vec![RichSpan::plain(
            "────────────────────",
        )])),
        AstBlock::AttachmentChip { id, name } => Some(RichBlock::AttachmentChip {
            id: id.clone(),
            name: name.clone(),
        }),
        AstBlock::InlineImageChip { src, index, .. } => Some(RichBlock::InlineImageChip {
            src: src.clone(),
            index: *index,
        }),
        AstBlock::Custom(_) => None,
    }
}

pub(super) fn ast_block_to_model_unit(block: &AstBlock<()>) -> Option<RichBlock> {
    ast_block_to_model_common(block)
}

pub(super) fn ast_blocks_to_model(blocks: &[AstBlock<TeamsCardExt>]) -> Vec<RichBlock> {
    blocks
        .iter()
        .filter_map(|block| match block {
            AstBlock::Custom(card) => Some(RichBlock::Card {
                title: card.title.clone(),
                subtitle: card.subtitle.clone(),
                facts: card.facts.clone(),
                body_lines: card.body_lines.clone(),
                actions: card.actions.clone(),
            }),
            other => ast_block_to_model_common(other),
        })
        .collect()
}

pub(super) fn model_block_to_ast(block: &RichBlock) -> AstBlock<TeamsCardExt> {
    match block {
        RichBlock::Paragraph(s) => AstBlock::Paragraph(s.iter().map(model_span_to_ast).collect()),
        RichBlock::Heading { level, spans } => AstBlock::Heading {
            level: *level,
            spans: spans.iter().map(model_span_to_ast).collect(),
        },
        RichBlock::Quote(s) => AstBlock::Quote(s.iter().map(model_span_to_ast).collect()),
        RichBlock::CodeBlock { lang, code } => AstBlock::CodeBlock {
            lang: lang.clone(),
            code: code.clone(),
        },
        RichBlock::BulletList(items) => AstBlock::BulletList(
            items
                .iter()
                .map(|it| RichListItem::new(it.iter().map(model_span_to_ast).collect()))
                .collect(),
        ),
        RichBlock::Card {
            title,
            subtitle,
            facts,
            body_lines,
            actions,
        } => AstBlock::Custom(TeamsCardExt {
            title: title.clone(),
            subtitle: subtitle.clone(),
            facts: facts.clone(),
            body_lines: body_lines.clone(),
            actions: actions.clone(),
        }),
        RichBlock::AttachmentChip { id, name } => AstBlock::AttachmentChip {
            id: id.clone(),
            name: name.clone(),
        },
        RichBlock::InlineImageChip { src, index } => AstBlock::InlineImageChip {
            src: src.clone(),
            content_id: None,
            index: *index,
        },
    }
}

pub(crate) fn extract_hosted_content_id(url: &str) -> Option<&str> {
    let rest = url
        .split_once("/hostedContents/")
        .map(|(_, r)| r)
        .or_else(|| url.strip_prefix("hostedContents/"))?;
    let seg = rest.split(['/', '?', '#']).next()?.trim();
    (!seg.is_empty()).then_some(seg)
}

pub(super) fn non_empty_attr<'a>(el: &'a scraper::node::Element, name: &str) -> Option<&'a str> {
    el.attr(name).map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn is_emoji_sprite_img(el: &scraper::node::Element) -> bool {
    if el
        .attr("itemtype")
        .is_some_and(|t| t.to_ascii_lowercase().contains("emoji"))
    {
        return true;
    }
    if let Some(src) = el.attr("src") {
        let lower = src.to_ascii_lowercase();
        if lower.contains("statics.teams.cdn.office.net")
            || lower.contains("/personal-expressions/")
            || lower.contains("/emoticons/")
        {
            return true;
        }
    }
    false
}
