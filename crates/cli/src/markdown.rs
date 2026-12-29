//! Markdown presentation for assistant messages in the terminal.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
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
    let mut table = Table::default();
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
            Event::Start(Tag::Table(align)) => {
                out.end_line();
                table = Table {
                    align,
                    ..Default::default()
                };
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => table.rows.push(Vec::new()),
            Event::Start(Tag::TableCell) => {
                let mut cell = Writer::new(usize::MAX);
                cell.indent = false;
                cell.style = out.style;
                std::mem::swap(&mut out, &mut cell);
                table.outer = Some(cell);
            }
            Event::End(TagEnd::TableCell) => {
                let cell = std::mem::replace(&mut out, table.outer.take().unwrap());
                table.rows.last_mut().unwrap().push(cell.finish());
            }
            Event::End(TagEnd::Table) => {
                table.draw(&mut out);
                out.paragraph();
            }
            Event::InlineHtml(ref html)
                if table.outer.is_some()
                    && matches!(
                        html.to_ascii_lowercase().as_str(),
                        "<br>" | "<br/>" | "<br />"
                    ) =>
            {
                out.newline()
            }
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

#[derive(Default)]
struct Table {
    align: Vec<Alignment>,
    rows: Vec<Vec<Vec<Line<'static>>>>,
    outer: Option<Writer>,
}

impl Table {
    fn draw(&self, out: &mut Writer) {
        let n = self.align.len();
        if n == 0 || self.rows.is_empty() {
            return;
        }
        let border = Style::default().fg(Color::DarkGray);
        let heading = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let available = out.width.saturating_sub(3 * n + 1);
        if available < 4 * n {
            // Keep each value next to its label when a grid would be unreadable.
            for row in self.rows.iter().skip(usize::from(self.rows.len() > 1)) {
                for (i, cell) in row.iter().enumerate() {
                    if self.rows.len() > 1 {
                        for label in &self.rows[0][i] {
                            for span in &label.spans {
                                out.write_with_style(&span.content, heading);
                            }
                        }
                        out.write_with_style(": ", border);
                    }
                    for line in cell {
                        for span in &line.spans {
                            out.write_with_style(&span.content, span.style);
                        }
                        out.end_line();
                    }
                    out.end_line();
                }
                out.paragraph();
            }
            return;
        }
        let mut widths = vec![2; n];
        for row in &self.rows {
            for (w, cell) in widths.iter_mut().zip(row) {
                for line in cell {
                    *w = (*w).max(line.width());
                }
            }
        }
        // Give short columns their natural width and share the rest among long ones.
        let mut order = (0..n).collect::<Vec<_>>();
        order.sort_by_key(|&i| widths[i]);
        let mut left = available;
        for (rank, i) in order.into_iter().enumerate() {
            widths[i] = widths[i].min(left / (n - rank));
            left -= widths[i];
        }
        let rule = |out: &mut Writer, start: &str, join: &str, end: &str| {
            let bars = widths
                .iter()
                .map(|w| "─".repeat(w + 2))
                .collect::<Vec<_>>()
                .join(join);
            out.write_with_style(&format!("{start}{bars}{end}"), border);
            out.end_line();
        };
        rule(out, "┌", "┬", "┐");
        for (r, row) in self.rows.iter().enumerate() {
            let cells = row
                .iter()
                .zip(&widths)
                .map(|(cell, &w)| {
                    let mut wrapped = Writer::new(w);
                    wrapped.indent = false;
                    for line in cell {
                        for span in &line.spans {
                            let style = if r == 0 {
                                span.style.patch(heading)
                            } else {
                                span.style
                            };
                            wrapped.write_with_style(&span.content, style);
                        }
                        wrapped.newline();
                    }
                    wrapped.lines
                })
                .collect::<Vec<_>>();
            let height = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
            for y in 0..height {
                out.write_with_style("│", border);
                for (i, &w) in widths.iter().enumerate() {
                    let line = cells.get(i).and_then(|c| c.get(y));
                    let gap = w.saturating_sub(line.map_or(0, Line::width));
                    let pad = match self.align[i] {
                        Alignment::Right => gap,
                        Alignment::Center => gap / 2,
                        _ => 0,
                    };
                    out.write(&" ".repeat(1 + pad));
                    if let Some(line) = line {
                        for span in &line.spans {
                            out.write_with_style(&span.content, span.style);
                        }
                    }
                    out.write(&" ".repeat(1 + gap - pad));
                    out.write_with_style("│", border);
                }
                out.end_line();
            }
            if r == 0 {
                rule(out, "├", "┼", "┤");
            }
        }
        rule(out, "└", "┴", "┘");
    }
}

struct Writer {
    indent: bool,
    width: usize,
    column: usize,
    lines: Vec<Line<'static>>,
    spans: Vec<Span<'static>>,
    style: Style,
}

impl Writer {
    fn new(width: usize) -> Self {
        Self {
            indent: true,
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
        let mut spans = Vec::new();
        if self.indent {
            spans.push(Span::raw("  "));
        }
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
        assert!(output.contains("│ a    │ b  │"));
        assert!(output.contains("├──────┼────┤"));
    }
    #[test]
    fn table_wraps_mixed_width_cells_without_moving_borders() {
        let md="| 章节 | 内容 | 数值 |\n|---|:---:|---:|\n|核心能力|**工具**循环和权限审批<br>测试|1|\n|架构|CODE|12345|";
        for width in [26, 32, 44, 120] {
            let lines = render(md, width);
            let output = text(&lines);
            assert!(output.contains("┌") && output.contains("┘"));
            let mut positions = None;
            for row in output.lines() {
                assert!(row.width() <= width + 2, "{row}");
                if row.contains("│") {
                    let xs = row
                        .match_indices('│')
                        .map(|(i, _)| row[..i].width())
                        .collect::<Vec<_>>();
                    assert_eq!(xs.len(), 4, "{row}");
                    assert_eq!(positions.get_or_insert(xs.clone()), &xs, "{row}");
                }
            }
            assert!(output.contains("测试"));
            assert!(lines
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.content == "工具" && s.style.add_modifier.contains(Modifier::BOLD)));
        }
        assert!(text(&render(md, 120)).contains("│     1 │"));
        let narrow = text(&render(md, 12));
        assert!(narrow.contains("章节: ") && narrow.contains("12345"));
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
