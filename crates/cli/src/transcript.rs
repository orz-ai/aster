//! One scroll coordinate system for text, fenced code and native table widgets.
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Rect},
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph, Row, Table, Widget},
};

#[derive(Clone)]
pub enum Section {
    Text(Vec<Line<'static>>),
    Code(Vec<Line<'static>>),
    Grid(Grid),
}

#[derive(Clone)]
pub struct Grid {
    pub prefix: Line<'static>,
    pub widths: Vec<u16>,
    // One row per visual line lets the viewport start halfway through a cell.
    pub rows: Vec<Row<'static>>,
    pub divider: usize,
}

impl Grid {
    fn draw(self, mut area: Rect, offset: usize, buf: &mut Buffer) {
        let width = self
            .widths
            .iter()
            .map(|&n| usize::from(n) + 3)
            .sum::<usize>()
            + 1;
        let margin = self.prefix.width();
        if width + margin > usize::from(area.width) {
            return;
        }
        for row in area.rows() {
            buf.set_line(row.x, row.y, &self.prefix, margin as u16);
        }
        area.x += margin as u16;
        area.width = width as u16;
        let bottom = self.rows.len() + 1;
        let style = Style::default().fg(Color::DarkGray);
        let mut borders = Borders::LEFT | Borders::RIGHT;
        if offset == 0 {
            borders |= Borders::TOP;
        }
        if offset + usize::from(area.height) > bottom {
            borders |= Borders::BOTTOM;
        }
        let block = Block::default()
            .borders(borders)
            .border_style(style)
            .padding(ratatui::widgets::Padding::horizontal(1));
        let inner = block.inner(area);
        let rows = self
            .rows
            .into_iter()
            .skip(offset.saturating_sub(1))
            .take(inner.height as usize);
        let widths = self.widths.iter().copied().map(Constraint::Length);
        Table::new(rows, widths)
            .column_spacing(3)
            .block(block)
            .render(area, buf);
        // Ratatui draws the outer frame. Add separators in the column gaps.
        for y in area.rows().map(|r| r.y) {
            let line = offset + usize::from(y - area.y);
            let joint = if line == 0 {
                "┬"
            } else if line == bottom {
                "┴"
            } else if line == self.divider {
                buf.set_string(area.x, y, format!("├{}┤", "─".repeat(width - 2)), style);
                "┼"
            } else {
                "│"
            };
            let mut x = area.x;
            for w in self.widths.iter().take(self.widths.len() - 1) {
                x += w + 3;
                buf.set_string(x, y, joint, style);
            }
        }
    }
}

#[derive(Default)]
pub struct Transcript(Vec<Section>);
impl Transcript {
    pub fn push(&mut self, line: Line<'static>) {
        match self.0.last_mut() {
            Some(Section::Text(lines)) => lines.push(line),
            _ => self.0.push(Section::Text(vec![line])),
        }
    }
    pub fn extend(&mut self, sections: Vec<Section>) {
        self.0.extend(sections);
    }
    pub fn len(&self) -> usize {
        self.0.iter().map(Section::height).sum()
    }
    pub fn draw(&self, area: Rect, mut start: usize, buf: &mut Buffer) {
        let mut y = area.y;
        for section in &self.0 {
            if y >= area.bottom() {
                break;
            }
            let height = section.height();
            if start >= height {
                start -= height;
                continue;
            }
            let count = (height - start).min(usize::from(area.bottom() - y));
            let rect = Rect::new(area.x, y, area.width, count as u16);
            match section {
                Section::Grid(table) => table.clone().draw(rect, start, buf),
                Section::Text(lines) | Section::Code(lines) => {
                    Paragraph::new(
                        lines
                            .iter()
                            .cloned()
                            .skip(start)
                            .take(count)
                            .collect::<Vec<_>>(),
                    )
                    .render(rect, buf);
                }
            }
            start = 0;
            y += count as u16;
        }
    }
}
impl Section {
    fn height(&self) -> usize {
        match self {
            Self::Text(lines) | Self::Code(lines) => lines.len(),
            Self::Grid(grid) => grid.rows.len() + 2,
        }
    }
}
