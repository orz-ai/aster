//! Keep cursor positioning independent of terminal-specific Unicode widths.
use std::io::{self, Write};

use crossterm::{
    cursor::MoveTo,
    queue,
    terminal::{Clear, ClearType as Erase},
};
use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};
use unicode_width::UnicodeWidthStr;

pub struct TerminalBackend<W: Write> {
    inner: CrosstermBackend<W>,
    protect_overlay: bool,
    // Windows Terminal can leave stale glyphs outside a cell-level diff.
    // Keep complete rows so we can erase and repaint only the touched lines.
    rows: Option<Vec<Vec<Cell>>>,
}

impl<W: Write> TerminalBackend<W> {
    pub fn new(writer: W) -> Self {
        Self {
            inner: CrosstermBackend::new(writer),
            protect_overlay: false,
            rows: cfg!(windows).then(Vec::new),
        }
    }

    pub fn set_overlay(&mut self, visible: bool) {
        self.protect_overlay = visible;
    }
}

impl<W: Write> Write for TerminalBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.inner)
    }
}

// End each run after a non-ASCII cell, so the next run starts with an
// explicit cursor move even when the terminal measures that cell differently.
fn for_each_run<'a>(
    content: impl Iterator<Item = (u16, u16, &'a Cell)>,
    mut draw: impl FnMut(&[(u16, u16, &'a Cell)]) -> io::Result<()>,
) -> io::Result<()> {
    let mut run = Vec::new();
    for cell in content {
        let reposition_after = !cell.2.symbol().is_ascii();
        run.push(cell);
        if reposition_after {
            draw(&run)?;
            run.clear();
        }
    }
    if !run.is_empty() {
        draw(&run)?;
    }
    Ok(())
}

impl<W: Write> Backend for TerminalBackend<W> {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        if let Some(rows) = &mut self.rows {
            // Buffer::diff yields row-major updates and omits continuation cells.
            let mut updates = content.peekable();
            while let Some(&(_, y, _)) = updates.peek() {
                if rows.len() <= y as usize {
                    rows.resize_with(y as usize + 1, Vec::new);
                }
                let row = &mut rows[y as usize];
                while let Some((x, _, cell)) = updates.next_if(|(_, line, _)| *line == y) {
                    let x = x as usize;
                    let end = x + cell.symbol().width().max(1);
                    if row.len() < end {
                        row.resize(end, Cell::default());
                    }
                    row[x].clone_from(cell);
                    // Drop the old narrow glyphs covered by a new wide glyph.
                    row[x + 1..end].fill(Cell::default());
                }
                queue!(self.inner, MoveTo(0, y), Clear(Erase::CurrentLine))?;
                let blank = Cell::default();
                let mut next = 0;
                let cells = row.iter().enumerate().filter_map(|(x, c)| {
                    if x < next {
                        return None;
                    }
                    next = x + c.symbol().width().max(1);
                    (c != &blank && !c.skip).then_some((x as u16, y, c))
                });
                for_each_run(cells, |run| self.inner.draw(run.iter().copied()))?;
            }
            return Ok(());
        }
        // Use Ratatui's native draw path for the editor. Only overlays need
        // extra cursor anchors where their edges cover wide chat text.
        if !self.protect_overlay {
            return self.inner.draw(content);
        }
        for_each_run(content, |run| self.inner.draw(run.iter().copied()))?;
        Ok(())
    }
    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.inner.set_cursor_position(position)
    }
    fn clear(&mut self) -> io::Result<()> {
        if let Some(rows) = &mut self.rows {
            rows.clear();
        }
        self.inner.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        if clear_type == ClearType::All {
            if let Some(rows) = &mut self.rows {
                rows.clear();
            }
        }
        self.inner.clear_region(clear_type)
    }
    fn size(&self) -> io::Result<Size> {
        self.inner.size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn windows_repaints_complete_dirty_rows_from_real_frame_diffs() {
        use ratatui::{buffer::Buffer, layout::Rect, style::Style};
        let frame = |line: &str| {
            let mut buf = Buffer::empty(Rect::new(0, 0, 120, 3));
            buf.set_string(0, 0, "header", Style::default());
            buf.set_string(0, 1, line, Style::default());
            buf.set_string(0, 2, "footer", Style::default());
            buf
        };
        let blank = Buffer::empty(Rect::new(0, 0, 120, 3));
        let long = frame(&format!(
            "  same previous tool output{:>70}",
            "context_window_is_fallback"
        ));
        let short = frame("  same 中文");
        let empty = frame("");
        let mut rows = Some(Vec::new());
        let mut render = |prev: &Buffer, current: &Buffer| {
            let mut bytes = Vec::new();
            let mut backend = TerminalBackend::new(&mut bytes);
            backend.rows = rows.take();
            backend.draw(prev.diff(current).into_iter()).unwrap();
            rows = backend.rows.take();
            bytes
        };
        render(&blank, &long);
        let bytes = render(&long, &short);
        let output = String::from_utf8_lossy(&bytes);
        assert!(output.starts_with("\x1b[2;1H\x1b[2K"), "{output:?}");
        for text in ["same", "中", "文"] {
            assert!(output.contains(text));
        }
        for text in ["header", "footer", "previous", "fallback"] {
            assert!(!output.contains(text));
        }
        assert_eq!(render(&short, &empty), b"\x1b[2;1H\x1b[2K");
        assert!(render(&empty, &empty).is_empty());

        // Scroll the long line back, then cover its middle with an approval dialog.
        let scrolled = render(&empty, &long);
        let mut popup = long.clone();
        popup.set_string(10, 1, "│ 确认修改 │", Style::default());
        render(&long, &popup);
        let restored = render(&popup, &long);
        assert_eq!(restored, scrolled);
    }

    #[test]
    fn splits_runs_after_unicode() {
        let mut unicode = Cell::default();
        unicode.set_symbol("✳");
        let mut ascii = Cell::default();
        ascii.set_symbol("A");
        let mut runs = Vec::new();
        for_each_run([(0, 0, &unicode), (1, 0, &ascii)].into_iter(), |run| {
            runs.push(run.iter().map(|(x, _, _)| *x).collect::<Vec<_>>());
            Ok(())
        })
        .unwrap();
        assert_eq!(runs, vec![vec![0], vec![1]]);
    }

    #[cfg(not(windows))]
    #[test]
    fn editor_matches_native_backend_before_and_after_overlay() {
        let cells = [
            "╭", " ", "消", "息", " ", "─", "╮", "│", "›", "│", "╰", "─", "╯",
        ]
        .map(Cell::new);
        let positions = [
            (2, 0),
            (3, 0),
            (4, 0),
            (6, 0),
            (8, 0),
            (9, 0),
            (10, 0),
            (2, 1),
            (3, 1),
            (10, 1),
            (2, 2),
            (3, 2),
            (10, 2),
        ];
        let content = || {
            positions
                .into_iter()
                .zip(&cells)
                .map(|((x, y), cell)| (x, y, cell))
        };
        let mut expected = Vec::new();
        CrosstermBackend::new(&mut expected)
            .draw(content())
            .unwrap();
        for after_overlay in [false, true] {
            let mut actual = Vec::new();
            let mut backend = TerminalBackend::new(&mut actual);
            if after_overlay {
                backend.set_overlay(true);
                backend.set_overlay(false);
            }
            backend.draw(content()).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn positions_output_after_unicode_even_when_cells_are_adjacent() {
        let mut bytes = Vec::new();
        let mut backend = TerminalBackend::new(&mut bytes);
        backend.set_overlay(true);
        let mut a = Cell::default();
        a.set_symbol("✳");
        let mut b = Cell::default();
        b.set_symbol("A");
        let mut c = Cell::default();
        c.set_symbol("中");
        let mut d = Cell::default();
        d.set_symbol("B");
        backend
            .draw([(0, 0, &a), (1, 0, &b), (2, 0, &c), (4, 0, &d)].into_iter())
            .unwrap();
        drop(backend);
        let output = String::from_utf8_lossy(&bytes);
        assert!(output.contains("\x1b[1;2H"), "{output:?}");
        assert!(output.contains("\x1b[1;5H"), "{output:?}");
    }
}
