//! Markdown presentation for assistant messages in the terminal.

use crate::transcript::{Grid, Section};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd,
};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Row};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Render Markdown into already-wrapped terminal lines, retaining inline styles.
pub fn sections(markdown: &str, width: usize) -> Vec<Section> {
    let mut sections = Vec::new();
    let mut out = Writer::new(width);
    let mut styles = Vec::new();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut links: Vec<(String, String)> = Vec::new();
    let mut table = Table::default();
    let mut diff = false;
    let mut indents = Vec::new();
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_DEFINITION_LIST
        | Options::ENABLE_MATH;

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
            Event::Start(Tag::Heading { level, .. }) => {
                out.end_line();
                let depth = level as usize;
                let color = match depth {
                    1 => Color::Cyan,
                    2 => Color::Blue,
                    3 => Color::Magenta,
                    _ => Color::Green,
                };
                push_style(
                    &mut out,
                    &mut styles,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                );
                if out.available() > depth + 2 {
                    out.write(&format!("{} ", "#".repeat(depth)));
                }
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
            Event::Start(Tag::Image { dest_url, .. }) => {
                out.write_with_style("[图片] ", Style::default().fg(Color::Cyan));
                links.push((dest_url.to_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((url, _)) = links.pop() {
                    if !url.is_empty() {
                        let label = if url.to_ascii_lowercase().starts_with("data:") {
                            "内嵌图片"
                        } else {
                            &url
                        };
                        out.write_with_style(
                            &format!(" ({label})"),
                            Style::default().fg(Color::DarkGray),
                        );
                    }
                }
            }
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
                indents.push(out.hanging);
                let marker = match lists.last_mut() {
                    Some(Some(number)) => {
                        let marker = format!("{}. ", *number);
                        *number += 1;
                        marker
                    }
                    _ => "• ".to_owned(),
                };
                out.write_with_style(&marker, Style::default().fg(Color::Cyan));
                out.hanging += marker.width();
            }
            Event::End(TagEnd::Item) => {
                out.end_line();
                out.hanging = indents.pop().unwrap_or_default();
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                out.end_line();
                sections.push(Section::Text(std::mem::take(&mut out.lines)));
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                diff = matches!(language.to_ascii_lowercase().as_str(), "diff" | "patch");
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
                diff = false;
                pop_style(&mut out, &mut styles);
                out.end_line();
                out.write_with_style("└─", Style::default().fg(Color::DarkGray));
                out.end_line();
                sections.push(Section::Code(std::mem::take(&mut out.lines)));
                out.newline();
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                out.end_line();
                let (title, color) = match kind {
                    Some(BlockQuoteKind::Note) => ("备注", Color::Blue),
                    Some(BlockQuoteKind::Tip) => ("技巧", Color::Green),
                    Some(BlockQuoteKind::Important) => ("重要", Color::Magenta),
                    Some(BlockQuoteKind::Warning) => ("警告", Color::Yellow),
                    Some(BlockQuoteKind::Caution) => ("注意", Color::Red),
                    None => ("", Color::DarkGray),
                };
                out.quotes.push(color);
                if !title.is_empty() {
                    out.write_with_style(
                        title,
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    );
                    out.end_line();
                }
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                out.end_line();
                out.quotes.pop();
                out.paragraph();
            }
            Event::Start(Tag::FootnoteDefinition(name)) => {
                out.end_line();
                let marker = format!("[{name}] ");
                out.write_with_style(&marker, Style::default().fg(Color::Cyan));
                indents.push(out.hanging);
                out.hanging += marker.width();
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                out.end_line();
                out.hanging = indents.pop().unwrap_or_default();
            }
            Event::FootnoteReference(name) => {
                out.write_with_style(&format!("[{name}]"), Style::default().fg(Color::Cyan))
            }
            Event::Start(Tag::DefinitionListTitle) => {
                out.end_line();
                push_style(
                    &mut out,
                    &mut styles,
                    Style::default().add_modifier(Modifier::BOLD),
                );
            }
            Event::End(TagEnd::DefinitionListTitle) => {
                pop_style(&mut out, &mut styles);
                out.end_line();
            }
            Event::Start(Tag::DefinitionListDefinition) => {
                out.end_line();
                indents.push(out.hanging);
                out.hanging += 2;
            }
            Event::End(TagEnd::DefinitionListDefinition) => {
                out.end_line();
                out.hanging = indents.pop().unwrap_or_default();
            }
            Event::End(TagEnd::DefinitionList) => out.paragraph(),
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
                table.layout(&mut out, &mut sections);
            }
            Event::InlineHtml(ref html)
                if matches!(
                    html.to_ascii_lowercase().as_str(),
                    "<br>" | "<br/>" | "<br />"
                ) =>
            {
                out.newline()
            }
            Event::Text(text) if diff => {
                for line in text.split_inclusive('\n') {
                    let style = match line.as_bytes().first() {
                        Some(b'+') => out.style.fg(Color::Green),
                        Some(b'-') => out.style.fg(Color::Red),
                        Some(b'@') => out.style.fg(Color::Cyan),
                        _ => out.style,
                    };
                    out.write_with_style(line, style);
                }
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
                    &"─".repeat(out.available()),
                    Style::default().fg(Color::DarkGray),
                );
                out.paragraph();
            }
            Event::TaskListMarker(checked) => {
                let (mark, color) = if checked {
                    ("[x] ", Color::Green)
                } else {
                    ("[ ] ", Color::Yellow)
                };
                out.write_with_style(mark, Style::default().fg(color));
                out.hanging += 4;
            }
            Event::InlineMath(text) => {
                out.write_with_style(&format!("${text}$"), out.style.fg(Color::Magenta))
            }
            Event::DisplayMath(text) => {
                out.end_line();
                out.write_with_style(
                    &format!("$$ {} $$", text.trim()),
                    out.style.fg(Color::Magenta),
                );
                out.end_line();
            }
            Event::Html(text) | Event::InlineHtml(text) => out.write(&text),
            _ => {}
        }
    }
    sections.push(Section::Text(out.finish()));
    sections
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
    fn layout(&self, out: &mut Writer, sections: &mut Vec<Section>) {
        let n = self.align.len();
        if n == 0 || self.rows.is_empty() {
            return;
        }

        let heading = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let available = out.available().saturating_sub(3 * n + 1);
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
                        out.write_with_style(": ", Style::default().fg(Color::DarkGray));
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
        let mut rows = Vec::new();
        let mut divider = 0;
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
                let fields = cells.iter().zip(&self.align).map(|(cell, alignment)| {
                    let line = cell.get(y).cloned().unwrap_or_default();
                    Cell::from(match alignment {
                        Alignment::Right => line.right_aligned(),
                        Alignment::Center => line.centered(),
                        _ => line,
                    })
                });
                rows.push(Row::new(fields));
            }
            if r == 0 {
                divider = rows.len() + 1;
                rows.push(Row::default().height(1));
            }
        }
        sections.push(Section::Text(std::mem::take(&mut out.lines)));
        sections.push(Section::Grid(Grid {
            prefix: Line::from(out.prefix(out.margin())),
            widths: widths.into_iter().map(|w| w as u16).collect(),
            rows,
            divider,
        }));
        out.newline();
    }
}

struct Writer {
    indent: bool,
    quotes: Vec<Color>,
    hanging: usize,
    line_indent: usize,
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
            quotes: Vec::new(),
            hanging: 0,
            line_indent: 0,
            width: width.max(1),
            column: 0,
            lines: Vec::new(),
            spans: Vec::new(),
            style: Style::default(),
        }
    }
    // Leave room for a wide grapheme even in deeply nested, narrow layouts.
    fn rails(&self) -> usize {
        self.quotes.len().min(self.width.saturating_sub(2) / 2)
    }
    fn margin(&self) -> usize {
        (2 * self.rails() + self.hanging).min(self.width.saturating_sub(2))
    }
    fn available(&self) -> usize {
        self.width - self.margin()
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
            if self.column > 0 && self.column + columns > self.width - self.line_indent {
                if !part.is_empty() {
                    self.spans
                        .push(Span::styled(std::mem::take(&mut part), style));
                }
                self.newline();
            }
            if self.column == 0 {
                self.line_indent = self.margin();
            }
            part.push_str(grapheme);
            self.column += columns;
        }
        if !part.is_empty() {
            self.spans.push(Span::styled(part, style));
        }
    }
    fn prefix(&self, margin: usize) -> Vec<Span<'static>> {
        let mut spans = Vec::new();
        if self.indent {
            spans.push(Span::raw("  "));
        }
        if margin > 0 {
            let rails = self.rails().min(margin / 2);
            for color in self.quotes.iter().take(rails) {
                spans.push(Span::styled("│ ", Style::default().fg(*color)));
            }
            if margin > rails * 2 {
                spans.push(Span::raw(" ".repeat(margin - rails * 2)));
            }
        }
        spans
    }
    fn newline(&mut self) {
        let mut spans = self.prefix(if self.spans.is_empty() {
            0
        } else {
            self.line_indent
        });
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
    fn render(md: &str, width: usize) -> Vec<Line<'static>> {
        sections(md, width)
            .into_iter()
            .flat_map(|s| match s {
                Section::Text(lines) | Section::Code(lines) => lines,
                Section::Grid(_) => vec![],
            })
            .collect()
    }
    fn screen(md: &str, width: usize, start: usize, height: usize) -> ratatui::buffer::Buffer {
        let mut chat = crate::transcript::Transcript::default();
        chat.extend(sections(md, width));
        let area = ratatui::layout::Rect::new(
            0,
            0,
            width as u16 + 4,
            height.min(chat.len() - start) as u16,
        );
        let mut buf = ratatui::buffer::Buffer::empty(area);
        chat.draw(area, start, &mut buf);
        buf
    }
    fn snapshot(md: &str, width: usize) -> String {
        let buf = screen(md, width, 0, usize::MAX);
        buf.content
            .chunks(buf.area.width as usize)
            .map(|row| {
                let mut skip = 0;
                let mut text = String::new();
                for cell in row {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    text.push_str(cell.symbol());
                    skip = cell.symbol().width().saturating_sub(1);
                }
                text.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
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
        let output = snapshot("| 名称 | 值 |\n| --- | --- |\n| a | b |", 80);
        assert!(output.contains("名称 │ 值"));
        assert!(output.contains("│ a    │ b  │"));
        assert!(output.contains("├──────┼────┤"));
    }
    #[test]
    fn table_wraps_mixed_width_cells_without_moving_borders() {
        let md="| 章节 | 内容 | 数值 |\n|---|:---:|---:|\n|核心能力|**工具**循环和权限审批<br>测试|1|\n|架构|CODE|12345|";
        for width in [26, 32, 44, 120] {
            let output = snapshot(md, width);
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
            assert!(screen(md, width, 0, usize::MAX)
                .content
                .iter()
                .any(|c| c.symbol() == "工" && c.modifier.contains(Modifier::BOLD)));
        }
        assert!(snapshot(md, 120).contains("│     1 │"));
        let narrow = text(&render(md, 12));
        assert!(narrow.contains("章节: ") && narrow.contains("12345"));
    }

    #[test]
    fn alerts_and_nested_content_keep_their_margins() {
        for (kind, label) in [
            ("NOTE", "备注"),
            ("TIP", "技巧"),
            ("IMPORTANT", "重要"),
            ("WARNING", "警告"),
            ("CAUTION", "注意"),
        ] {
            let md = format!("> [!{kind}]\n> 中文测试自动换行\n\n外部");
            let result = snapshot(&md, 10);
            assert!(result.contains(&format!("│ {label}")), "{result}");
            assert!(result.contains("│ 自动换行"), "{result}");
            assert!(result.ends_with("  外部"));
        }
        let grid = snapshot("> | a | b |\n> |---|---|\n> | c | d |", 32);
        assert!(grid.lines().all(|l| l.starts_with("  │ ")), "{grid}");
        let tasks = snapshot("1. first\n   - [x] 1234567890\n   - [ ] ok\n2. last", 16);
        assert!(
            tasks.contains("     • [x] 1234567\n           890"),
            "{tasks}"
        );
        assert!(tasks.ends_with("  2. last"), "{tasks}");
    }

    #[test]
    fn references_images_definition_lists_and_math_are_readable() {
        let md = "说明[^n]<br>![示例](img.png)\n\n术语\n: 解释\n\n$x^2$\n\n$$a+b$$\n\n[^n]: 参考";
        let result = snapshot(md, 60);
        for expected in [
            "说明[n]\n",
            "[图片] 示例 (img.png)",
            "术语\n    解释",
            "$x^2$",
            "$$ a+b $$",
            "[n] 参考",
        ] {
            assert!(result.contains(expected), "{expected:?} in {result}");
        }
        assert!(!snapshot("![](data:image/png;base64,AAA)", 60).contains("AAA"));
    }

    #[test]
    fn patch_colors_are_scoped_to_fenced_content() {
        let md = "~~~diff\n@@ file\n-removed\n+**literal**\n~~~\n\nplain";
        let lines = render(md, 60);
        for (label, color) in [
            ("@@ file", Some(Color::Cyan)),
            ("-removed", Some(Color::Red)),
            ("+**literal**", Some(Color::Green)),
            ("plain", None),
        ] {
            let span = lines
                .iter()
                .flat_map(|l| &l.spans)
                .find(|s| s.content == label)
                .unwrap();
            assert_eq!(span.style.fg, color);
        }
    }
    #[test]
    fn scrolled_widgets_match_full_render_during_stream_and_resize() {
        let md=format!("> [!TIP]\n> 提示\n\n- [x] 任务\n\n前文\n\n| 章节 | 内容 |\n|---|---|\n|开发|{}|\n|测试|end|\n\n~~~rust\nlet x = 1;\n~~~\n\n后文","中文abc".repeat(20));
        for width in [12, 26, 80] {
            for part in [&md[..md.find("abc").unwrap() + 2], md.as_str()] {
                let full = screen(part, width, 0, usize::MAX);
                for start in 0..full.area.height as usize {
                    for h in [1, 5] {
                        let page = screen(part, width, start, h);
                        let offset = start * full.area.width as usize;
                        assert_eq!(
                            page.content,
                            &full.content[offset..offset + page.content.len()],
                            "width={width},start={start},h={h}"
                        );
                    }
                }
            }
        }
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
