//! Visual mode edits ranges of Source, never Markdown reconstructed from rendered HTML.
use pulldown_cmark::{BrokenLink, CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::fmt::Write;
use std::ops::Range;

use crate::{escape, escape_into};

#[derive(Debug, PartialEq, Eq)]
pub enum BlockKind {
    Yaml,
    Raw,
    Heading(u8),
    Chunk(String),
    Math,
    Callout,
    Table,
    Quote,
    List,
    Paragraph,
}

pub struct VisualBlock {
    pub kind: BlockKind,
    pub start: usize,
    pub end: usize,
    pub body: Range<usize>,
    pub html: String,
}

impl VisualBlock {
    fn new(kind: BlockKind, span: Range<usize>) -> Self {
        Self {
            kind,
            start: span.start,
            end: span.end,
            body: span,
            html: String::new(),
        }
    }
}

// CommonMark has no Pandoc citations. This display hint recognizes simple unresolved
// [@key] and [^note] references only. The original source is always the edit target.
fn reference<'a>(
    link: BrokenLink<'a>,
) -> Option<(pulldown_cmark::CowStr<'a>, pulldown_cmark::CowStr<'a>)> {
    (link.link_type == LinkType::Shortcut && link.reference.starts_with(['@', '^']))
        .then(|| ("".into(), "".into()))
}

// Only our own elements enter the webview. A link or image never loads its destination.
fn inline(html: &mut String, citation: &mut bool, event: Event<'_>) {
    match event {
        Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => escape_into(html, &text),
        Event::Code(code) => write!(html, "<code>{}</code>", escape(&code)).unwrap(),
        Event::InlineMath(math) | Event::DisplayMath(math) => {
            write!(html, "<span class='vis-math'>{}</span>", escape(&math)).unwrap()
        }
        Event::Start(Tag::Strong) => html.push_str("<strong>"),
        Event::End(TagEnd::Strong) => html.push_str("</strong>"),
        Event::Start(Tag::Emphasis) => html.push_str("<em>"),
        Event::End(TagEnd::Emphasis) => html.push_str("</em>"),
        Event::Start(Tag::Link {
            link_type: LinkType::ShortcutUnknown,
            ..
        }) => {
            *citation = true;
            html.push_str("<span class='vis-cite'>[")
        }
        Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => write!(
            html,
            "<span class='vis-link' title='{}'>",
            escape(&dest_url)
        )
        .unwrap(),
        Event::End(TagEnd::Link) if *citation => {
            *citation = false;
            html.push_str("]</span>")
        }
        Event::End(TagEnd::Link | TagEnd::Image) => html.push_str("</span>"),
        Event::Start(Tag::List(Some(n))) => write!(html, "<ol start='{n}'>").unwrap(),
        Event::Start(Tag::List(None)) => html.push_str("<ul>"),
        Event::End(TagEnd::List(true)) => html.push_str("</ol>"),
        Event::End(TagEnd::List(false)) => html.push_str("</ul>"),
        Event::Start(Tag::Item) => html.push_str("<li>"),
        Event::End(TagEnd::Item) => html.push_str("</li>"),
        Event::SoftBreak | Event::HardBreak => html.push_str("<br>"),
        _ => {}
    }
}

// Definitions can be consumed without a visible CommonMark event. Preserve these
// ranges as editable source too, including a document made entirely of definitions.
fn preserve_gap(blocks: &mut Vec<VisualBlock>, text: &str, end: usize) {
    let start = blocks.last().map_or(0, |block| block.end);
    if let Some(gap) = text.get(start..end)
        && !gap.trim().is_empty()
    {
        blocks.push(VisualBlock::new(BlockKind::Raw, start..end));
    }
}

pub fn parse_blocks(text: &str) -> Vec<VisualBlock> {
    let mut blocks = Vec::new();
    let front = r4vs_report::front_matter(text);
    if front != 0 {
        blocks.push(VisualBlock::new(BlockKind::Yaml, 0..front));
    }
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_MATH | Options::ENABLE_HEADING_ATTRIBUTES;
    let parser = Parser::new_with_broken_link_callback(&text[front..], options, Some(reference));
    let mut citation = false;
    let mut depth = 0usize;
    for (event, span) in parser.into_offset_iter() {
        let span = front + span.start..front + span.end;
        if depth == 0 {
            preserve_gap(&mut blocks, text, span.start);
            let raw = &text[span.clone()];
            let kind = match &event {
                Event::Start(Tag::Heading { level, .. }) => BlockKind::Heading(*level as u8),
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                    let engine = r4vs_report::engine(raw.lines().next().unwrap_or_default());
                    let label = engine
                        .or_else(|| info.split_whitespace().next())
                        .unwrap_or("code");
                    BlockKind::Chunk(label.to_owned())
                }
                Event::Start(Tag::Table(_)) => BlockKind::Table,
                Event::Start(Tag::BlockQuote(_)) => BlockKind::Quote,
                Event::Start(Tag::List(_)) => BlockKind::List,
                // Pandoc fenced divs have no CommonMark node. Keep the paragraph verbatim.
                Event::Start(Tag::Paragraph) if raw.trim_start().starts_with(":::") => {
                    BlockKind::Callout
                }
                _ => BlockKind::Paragraph,
            };
            let mut block = VisualBlock::new(kind, span.clone());
            if matches!(block.kind, BlockKind::Chunk(_)) {
                let start = raw
                    .find('\n')
                    .map_or(span.end, |newline| span.start + newline + 1);
                block.body = start..start;
            }
            blocks.push(block);
        }

        let Some(block) = blocks.last_mut() else {
            continue;
        };
        match &event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            Event::Text(_) if matches!(block.kind, BlockKind::Chunk(_)) => {
                block.body.end = span.end;
            }
            Event::DisplayMath(_) if text[block.start..block.end].trim() == &text[span.clone()] => {
                block.kind = BlockKind::Math;
            }
            _ => {}
        }
        if matches!(
            block.kind,
            BlockKind::Paragraph | BlockKind::Heading(_) | BlockKind::Quote | BlockKind::List
        ) {
            if matches!(event, Event::Rule) {
                escape_into(&mut block.html, &text[span]);
            } else {
                inline(&mut block.html, &mut citation, event);
            }
        }
    }
    preserve_gap(&mut blocks, text, text.len());
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_ranges_keep_unicode_and_only_expose_the_body_of_a_fence() {
        let doc =
            "\n---\ntitle: ø\n...\n\n🌊\n====\n\n~~~python\n\nprint('æ')\n~~~\n\n```{r}\n```\n";
        let blocks = parse_blocks(doc);
        assert_eq!(blocks[0].end, r4vs_report::front_matter(doc));
        assert_eq!(blocks[1].kind, BlockKind::Heading(1));
        assert_eq!(blocks[1].html, "🌊");
        assert_eq!(&doc[blocks[2].body.clone()], "\nprint('æ')\n");
        assert!(blocks[3].body.is_empty());
        for (i, block) in blocks.iter().enumerate() {
            assert!(block.start <= block.body.start && block.body.end <= block.end);
            assert!(doc.get(block.start..block.end).is_some());
            if i > 0 {
                assert!(blocks[i - 1].end <= block.start);
            }
        }
    }

    #[test]
    fn preserves_reference_definitions_and_list_numbering() {
        let doc = "[sø]: https://example.org\n\n3. [sø]\n4. hi\n\n[other]: ../b\n";
        let blocks = parse_blocks(doc);
        assert_eq!(blocks[0].kind, BlockKind::Raw);
        assert!(blocks[1].html.starts_with("<ol start='3'><li>"));
        assert_eq!(blocks[2].kind, BlockKind::Raw);
        assert!(doc[blocks[2].body.clone()].contains("[other]"));
    }

    #[test]
    fn inline_content_cannot_fetch_or_execute() {
        let blocks = parse_blocks(
            r#"[link](javascript:alert(1)) ![alt](https://example.test/) <img src='x'> **a *b***"#,
        );
        let html = &blocks[0].html;
        assert!(!html.contains("<img") && !html.contains("<a "));
        assert!(html.contains("&lt;img"));
        assert!(html.contains("<strong>a <em>b</em></strong>"));
    }

    #[test]
    fn parses_qmd_yaml_headings_chunks_math_tables_and_citations_losslessly() {
        let doc = "\
---
title: \"Analyse æøå\"
format: html
---

# Overskrift

Tekst med **fed**, *kursiv*, `kode`, $x^2$, [@smith2024] og [link](https://example.org).

```{r setup}
#| echo: false
x <- 1 + 1
```

$$
y = \\alpha + \\beta x
$$

| A | B |
| --- | --- |
| 1 | 2 |

::: {.callout-note}
Vigtig note.
:::
";
        let blocks = parse_blocks(doc);
        assert_eq!(blocks.len(), 7);
        assert_eq!(blocks[0].kind, BlockKind::Yaml);
        assert_eq!(blocks[1].kind, BlockKind::Heading(1));
        assert_eq!(blocks[1].html, "Overskrift");
        assert_eq!(blocks[2].kind, BlockKind::Paragraph);
        assert_eq!(blocks[3].kind, BlockKind::Chunk("r".into()));
        assert_eq!(&doc[blocks[3].body.clone()], "#| echo: false\nx <- 1 + 1\n");
        assert_eq!(blocks[4].kind, BlockKind::Math);
        assert_eq!(blocks[5].kind, BlockKind::Table);
        assert_eq!(blocks[6].kind, BlockKind::Callout);

        // Verify HTML inline rendering escapes XSS and styles math/citations cleanly.
        let html = &parse_blocks("Hi <script> **bold** $a+b$ [@key] `r 1`")[0].html;
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("<strong>bold</strong>"));
        assert!(html.contains("<span class='vis-math'>a+b</span>"));
        assert!(html.contains("<span class='vis-cite'>[@key]</span>"));
        assert!(html.contains("<code>r 1</code>"));
    }
}
