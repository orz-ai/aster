//! Markdown presentation for assistant messages in the terminal.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Render Markdown into already-wrapped terminal lines, retaining inline styles.
pub fn render(markdown: &str, width: usize) -> Vec<Line<'static>> {
    let mut out = Writer::new(width);
    let mut styles = Vec::new();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut links: Vec<(String, String)> = Vec::new();
    let mut table_cells = 0usize;
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;

    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::Paragraph) => {}
            Event::End(TagEnd::Paragraph) => {
                if lists.is_empty() {
                    out.paragraph();
                } else {
                    out.end_line();
                }
            }
            Event::Start(Tag::Heading { .. }) => {
                out.end_line();
                push_style(
                    &mut out,
                    &mut styles,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                );
            }
            Event::End(TagEnd::Heading(_)) => {
                pop_style(&mut out, &mut styles);
                out.paragraph();
            }
            Event::Start(Tag::Strong) => push_style(
                &mut out,
                &mut styles,
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Event::End(TagEnd::Strong) => pop_style(&mut out, &mut styles),
            Event::Start(Tag::Emphasis) => push_style(
                &mut out,
                &mut styles,
                Style::default().add_modifier(Modifier::ITALIC),
            ),
            Event::End(TagEnd::Emphasis) => pop_style(&mut out, &mut styles),
            Event::Start(Tag::Strikethrough) => push_style(
                &mut out,
                &mut styles,
                Style::default().add_modifier(Modifier::CROSSED_OUT),
            ),
            Event::End(TagEnd::Strikethrough) => pop_style(&mut out, &mut styles),
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push((dest_url.to_string(), String::new()));
                push_style(
                    &mut out,
                    &mut styles,
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::UNDERLINED),
                );
            }
            Event::End(TagEnd::Link) => {
                pop_style(&mut out, &mut styles);
                if let Some((url, label)) = links.pop() {
                    if !url.is_empty() && url != label {
                        out.write_with_style(
                            &format!(" ({url})"),
                            Style::default().fg(Color::DarkGray),
                        );
                    }
                }
            }
            Event::Start(Tag::List(start)) => {
                out.end_line();
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                out.end_line();
                lists.pop();
                if lists.is_empty() {
                    out.paragraph();
                }
            }
            Event::Start(Tag::Item) => {
                out.end_line();
                let depth = lists.len().saturating_sub(1);
                out.write(&"  ".repeat(depth));
                let marker = match lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{}. ", *number);
                        *number += 1;
                        marker
                    }
                    _ => "• ".to_owned(),
                };
                out.write(&marker);
            }
            Event::End(TagEnd::Item) => out.end_line(),
            Event::Start(Tag::CodeBlock(kind)) => {
                out.end_line();
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let heading = if language.is_empty() {
                    "┌─ 代码".to_owned()
                } else {
                    format!("┌─ {language}")
                };
                out.write_with_style(&heading, Style::default().fg(Color::DarkGray));
                out.end_line();
                push_style(&mut out, &mut styles, Style::default());
            }
            Event::End(TagEnd::CodeBlock) => {
                pop_style(&mut out, &mut styles);
                out.end_line();
                out.write_with_style("└─", Style::default().fg(Color::DarkGray));
                out.paragraph();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                out.end_line();
                out.write_with_style("│ ", Style::default().fg(Color::DarkGray));
            }
            Event::End(TagEnd::BlockQuote(_)) => out.paragraph(),
            Event::Start(Tag::Table(_)) => out.end_line(),
            Event::Start(Tag::TableHead) => {
                table_cells = 0;
                push_style(
                    &mut out,
                    &mut styles,
                    Style::default().add_modifier(Modifier::BOLD),
                );
            }
            Event::End(TagEnd::TableHead) => {
                pop_style(&mut out, &mut styles);
                out.end_line();
            }
            Event::Start(Tag::TableRow) => {
                out.end_line();
                table_cells = 0;
            }
            Event::End(TagEnd::TableRow) => out.end_line(),
            Event::Start(Tag::TableCell) => {
                if table_cells > 0 {
                    out.write_with_style(" │ ", Style::default().fg(Color::DarkGray));
                }
                table_cells += 1;
            }
            Event::End(TagEnd::Table) => out.paragraph(),
            Event::Text(text) => {
                if let Some((_, label)) = links.last_mut() {
                    label.push_str(&text);
                }
                out.write(&text);
            }
            Event::Code(text) => out.write_with_style(
                &text,
                out.style
                    .patch(Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)),
            ),
            Event::SoftBreak => out.write(" "),
            Event::HardBreak => out.newline(),
            Event::Rule => {
                out.end_line();
                out.write_with_style(
                    &"─".repeat(width.min(40)),
                    Style::default().fg(Color::DarkGray),
                );
                out.paragraph();
            }
            Event::TaskListMarker(checked) => out.write(if checked { "[x] " } else { "[ ] " }),
            Event::Html(text)
            | Event::InlineHtml(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text)
            | Event::FootnoteReference(text) => out.write(&text),
            _ => {}
        }
    }
    out.finish()
}

fn push_style(out: &mut Writer, styles: &mut Vec<Style>, style: Style) {
    styles.push(out.style);
    out.style = out.style.patch(style);
}
fn pop_style(out: &mut Writer, styles: &mut Vec<Style>) {
    if let Some(style) = styles.pop() {
        out.style = style;
    }
}

struct Writer {
    width: usize,
    column: usize,
    lines: Vec<Line<'static>>,
    spans: Vec<Span<'static>>,
    style: Style,
}

impl Writer {
    fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            column: 0,
            lines: Vec::new(),
            spans: Vec::new(),
            style: Style::default(),
        }
    }
    fn write(&mut self, text: &str) {
        self.write_with_style(text, self.style);
    }
    fn write_with_style(&mut self, text: &str, style: Style) {
        let mut part = String::new();
        for grapheme in text.graphemes(true) {
            if grapheme == "\n" || grapheme == "\r\n" {
                if !part.is_empty() {
                    self.spans
                        .push(Span::styled(std::mem::take(&mut part), style));
                }
                self.newline();
                continue;
            }
            let columns = UnicodeWidthStr::width(grapheme);
            if self.column > 0 && self.column + columns > self.width {
                if !part.is_empty() {
                    self.spans
                        .push(Span::styled(std::mem::take(&mut part), style));
                }
                self.newline();
            }
            part.push_str(grapheme);
            self.column += columns;
        }
        if !part.is_empty() {
            self.spans.push(Span::styled(part, style));
        }
    }
    fn newline(&mut self) {
        let mut spans = vec![Span::raw("  ")];
        spans.append(&mut self.spans);
        self.lines.push(Line::from(spans));
        self.column = 0;
    }
    fn end_line(&mut self) {
        if self.column > 0 || !self.spans.is_empty() {
            self.newline();
        }
    }
    fn paragraph(&mut self) {
        self.end_line();
        if self.lines.last().is_some_and(|line| {
            line.spans
                .iter()
                .any(|span| !span.content.trim().is_empty())
        }) {
            self.newline();
        }
    }
    fn finish(mut self) -> Vec<Line<'static>> {
        self.end_line();
        while self
            .lines
            .last()
            .is_some_and(|line| line.spans.iter().all(|span| span.content.trim().is_empty()))
        {
            self.lines.pop();
        }
        self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    #[test]
    fn renders_bold_lists_headings_and_inline_code() {
        let lines = render("# 标题\n\n- **阅读代码**：用 `cargo test`", 80);
        let output = text(&lines);
        assert!(output.contains("标题"));
        assert!(output.contains("• 阅读代码：用 cargo test"));
        assert!(!output.contains("**"));
        assert!(!output.contains('`'));
        assert!(lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.content == "阅读代码" && s.style.add_modifier.contains(Modifier::BOLD)));
        assert!(lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.content == "cargo test"
                && s.style.add_modifier.contains(Modifier::UNDERLINED)
                && s.style.bg.is_none()));
    }
    #[test]
    fn renders_fenced_code_links_and_tables() {
        let lines = render("[文档](https://example.com)\n\n```rust\nfn main() {}\n```\n\n| 名称 | 值 |\n| --- | --- |\n| a | b |", 80);
        let output = text(&lines);
        assert!(output.contains("文档 (https://example.com)"));
        assert!(output.contains("┌─ rust"));
        assert!(output.contains("fn main() {}"));
        let code = lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.content == "fn main() {}")
            .unwrap();
        assert_eq!(code.style.fg, None);
        assert!(code.style.bg.is_none());
        assert!(!output.contains("```"));
        assert!(output.contains("名称 │ 值"));
        assert!(output.contains("a │ b"));
    }
    #[test]
    fn wraps_by_grapheme_width_and_preserves_styles() {
        let lines = render("**你好世界**", 4);
        assert_eq!(text(&lines), "  你好\n  世界");
        assert!(lines
            .iter()
            .flat_map(|line| &line.spans)
            .filter(|span| span.content.trim() != "")
            .all(|span| span.style.add_modifier.contains(Modifier::BOLD)));
    }
}
