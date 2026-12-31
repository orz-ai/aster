use crate::transcript::Transcript;
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Selection {
    area: Rect,
    start: usize,
    width: u16,
    anchor: Option<(usize, usize)>,
    end: (usize, usize),
    dragging: bool,
    moved: bool,
    pointer: (u16, u16),
    text: String,
}

impl Selection {
    pub fn clear(&mut self) {
        self.anchor = None;
        self.dragging = false;
        self.moved = false;
        self.text.clear();
    }
    pub fn active(&self) -> bool {
        self.anchor.is_some() && self.moved
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    fn point(&self, x: u16, y: u16) -> (usize, usize) {
        let row = y.clamp(self.area.y, self.area.bottom().saturating_sub(1));
        let col = x.clamp(self.area.x, self.area.right().saturating_sub(1));
        (
            self.start + usize::from(row - self.area.y),
            usize::from(col - self.area.x),
        )
    }
    pub fn down(&mut self, x: u16, y: u16) -> bool {
        if self.area.width == 0 || self.area.height == 0 || !self.area.contains((x, y).into()) {
            self.clear();
            return false;
        }
        self.clear();
        let p = self.point(x, y);
        self.anchor = Some(p);
        self.end = p;
        self.pointer = (x, y);
        self.dragging = true;
        true
    }
    pub fn drag(&mut self, x: u16, y: u16) {
        if !self.dragging {
            return;
        }
        self.pointer = (x, y);
        self.end = self.point(x, y);
        self.moved |= self.anchor != Some(self.end);
    }
    // Returns true only for a real drag, allowing ordinary clicks to reach work items.
    pub fn up(&mut self, x: u16, y: u16) -> Option<bool> {
        if !self.dragging {
            return None;
        }
        self.drag(x, y);
        self.dragging = false;
        if !self.moved {
            self.clear();
            return Some(false);
        }
        Some(true)
    }
    pub fn render(
        &mut self,
        transcript: &Transcript,
        area: Rect,
        start: usize,
        buffer: &mut Buffer,
    ) {
        if self.width != 0 && self.width != area.width {
            self.clear();
        }
        self.area = area;
        self.width = area.width;
        self.start = start;
        if self.dragging && self.moved {
            self.end = self.point(self.pointer.0, self.pointer.1);
        }
        let Some(anchor) = self.anchor.filter(|_| self.moved) else {
            return;
        };
        if area.width == 0 || transcript.len() == 0 {
            self.clear();
            return;
        }
        let (first, last) = if anchor <= self.end {
            (anchor, self.end)
        } else {
            (self.end, anchor)
        };
        let last_row = last.0.min(transcript.len() - 1);
        if first.0 > last_row {
            self.clear();
            return;
        }
        let mut result = Vec::new();
        // Draw selected rows in bounded chunks, including rows outside the current viewport.
        let mut row = first.0;
        while row <= last_row {
            let count = (last_row - row + 1).min(512) as u16;
            let rect = Rect::new(0, 0, area.width, count);
            let mut snapshot = Buffer::empty(rect);
            transcript.draw(rect, row, &mut snapshot);
            for dy in 0..count {
                let absolute = row + usize::from(dy);
                let mut left = if absolute == first.0 { first.1 } else { 0 };
                let mut right = if absolute == last.0 {
                    last.1.saturating_add(1)
                } else {
                    usize::from(area.width)
                }
                .min(usize::from(area.width));
                if left > 0
                    && left < usize::from(area.width)
                    && snapshot[((left - 1) as u16, dy)].symbol().width() > 1
                {
                    left -= 1;
                }
                if right > 0
                    && right < usize::from(area.width)
                    && snapshot[((right - 1) as u16, dy)].symbol().width() > 1
                {
                    right += 1;
                }
                let mut line = String::new();
                let mut x = left.min(right);
                while x < right {
                    let cell = &snapshot[(x as u16, dy)];
                    let symbol = cell.symbol();
                    line.push_str(symbol);
                    x += symbol.width().max(1);
                }
                if absolute != last.0 {
                    line.truncate(line.trim_end().len());
                }
                result.push(line);
                if absolute >= start && absolute < start + usize::from(area.height) {
                    let y = area.y + (absolute - start) as u16;
                    for x in left.min(right)..right {
                        buffer[(area.x + x as u16, y)]
                            .set_bg(Color::Gray)
                            .set_fg(Color::Black);
                    }
                }
            }
            row += usize::from(count);
        }
        self.text = result.join("\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Line;

    fn view(s: &mut Selection, text: &Transcript, start: usize) -> Buffer {
        let area = Rect::new(0, 0, 12, 2);
        let mut buf = Buffer::empty(area);
        text.draw(area, start, &mut buf);
        s.render(text, area, start, &mut buf);
        buf
    }

    #[test]
    fn drag_selects_unicode_across_scroll_and_can_reverse() {
        let mut t = Transcript::default();
        for line in ["hello 世界", "second line", "third line", "last line"] {
            t.push(Line::from(line));
        }
        let mut s = Selection::default();
        view(&mut s, &t, 0);
        assert!(s.down(6, 0));
        s.drag(7, 1);
        let b = view(&mut s, &t, 0);
        assert_eq!(b[(6, 0)].bg, Color::Gray);
        assert_eq!(s.text(), "世界\nsecond l");
        view(&mut s, &t, 2);
        assert_eq!(s.text(), "世界\nsecond line\nthird line\nlast lin");
        assert_eq!(s.up(7, 1), Some(true));
        view(&mut s, &t, 0);
        assert_eq!(s.text(), "世界\nsecond line\nthird line\nlast lin");
        s.clear();
        view(&mut s, &t, 0);
        assert!(s.down(7, 1));
        s.drag(6, 0);
        view(&mut s, &t, 0);
        assert_eq!(s.text(), "世界\nsecond l");
    }

    #[test]
    fn click_is_not_a_selection_and_resize_clears() {
        let mut t = Transcript::default();
        t.push(Line::from("example"));
        let mut s = Selection::default();
        view(&mut s, &t, 0);
        assert!(s.down(2, 0));
        assert_eq!(s.up(2, 0), Some(false));
        assert!(!s.active());
        assert!(s.down(1, 0));
        s.drag(4, 0);
        view(&mut s, &t, 0);
        assert!(s.active());
        let area = Rect::new(0, 0, 10, 2);
        s.render(&t, area, 0, &mut Buffer::empty(area));
        assert!(!s.active());
    }
}
