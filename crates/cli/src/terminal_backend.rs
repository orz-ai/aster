//! Keep cursor positioning independent of terminal-specific Unicode widths.
use std::io::{self, Write};

use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};

pub struct TerminalBackend<W: Write>(CrosstermBackend<W>);

impl<W: Write> TerminalBackend<W> {
    pub fn new(writer: W) -> Self {
        Self(CrosstermBackend::new(writer))
    }
}

impl<W: Write> Write for TerminalBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.0)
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
        for_each_run(content, |run| self.0.draw(run.iter().copied()))?;
        Ok(())
    }
    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.0.append_lines(n)
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        self.0.hide_cursor()
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        self.0.show_cursor()
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        self.0.get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        self.0.set_cursor_position(position)
    }
    fn clear(&mut self) -> io::Result<()> {
        self.0.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.0.clear_region(clear_type)
    }
    fn size(&self) -> io::Result<Size> {
        self.0.size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        self.0.window_size()
    }
    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn positions_output_after_unicode_even_when_cells_are_adjacent() {
        let mut bytes = Vec::new();
        let mut backend = TerminalBackend::new(&mut bytes);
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
