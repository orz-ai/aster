//! Keep cursor positioning independent of terminal-specific Unicode widths.
use std::io::{self, Write};

use ratatui::{
    backend::{Backend, ClearType, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
};

pub struct TerminalBackend<W: Write> {
    inner: CrosstermBackend<W>,
    join_rules: bool,
}

impl<W: Write> TerminalBackend<W> {
    pub fn new(writer: W) -> Self {
        Self {
            inner: CrosstermBackend::new(writer),
            join_rules: false,
        }
    }

    // Run once on the empty alternate screen, before the first frame.
    pub fn measure_rules(&mut self) -> io::Result<()> {
        use crossterm::{
            cursor::{position, MoveTo},
            execute,
            style::{Attribute, Print, SetAttribute},
            terminal::{Clear, ClearType},
        };
        let sample = "╭─╮│╰─╯";
        if self.size()?.width <= 2 * sample.chars().count() as u16 {
            return Ok(());
        }
        execute!(
            self,
            MoveTo(0, 0),
            SetAttribute(Attribute::Hidden),
            Print(sample),
            SetAttribute(Attribute::Reset)
        )?;
        let end = position();
        execute!(self, MoveTo(0, 0), Clear(ClearType::CurrentLine))?;
        self.join_rules = end.ok() == Some((sample.chars().count() as u16, 0));
        Ok(())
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

// Keep adjacent box strokes together only after verifying single-column
// advances. Re-anchor after other Unicode, including the Chinese title.
fn for_each_run<'a>(
    join_rules: bool,
    content: impl Iterator<Item = (u16, u16, &'a Cell)>,
    mut draw: impl FnMut(&[(u16, u16, &'a Cell)]) -> io::Result<()>,
) -> io::Result<()> {
    let mut run = Vec::new();
    for cell in content {
        let symbol = cell.2.symbol();
        let stroke = join_rules && matches!(symbol, "╭" | "╮" | "╰" | "╯" | "─" | "│");
        let reposition_after = !symbol.is_ascii() && !stroke;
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
        for_each_run(self.join_rules, content, |run| {
            self.inner.draw(run.iter().copied())
        })?;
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
        self.inner.clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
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

    #[test]
    fn splits_runs_after_unicode() {
        let mut unicode = Cell::default();
        unicode.set_symbol("✳");
        let mut ascii = Cell::default();
        ascii.set_symbol("A");
        let mut runs = Vec::new();
        for_each_run(
            true,
            [(0, 0, &unicode), (1, 0, &ascii)].into_iter(),
            |run| {
                runs.push(run.iter().map(|(x, _, _)| *x).collect::<Vec<_>>());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(runs, vec![vec![0], vec![1]]);
    }

    #[cfg(not(windows))]
    #[test]
    fn only_joins_rules_measured_as_single_columns() {
        for join in [false, true] {
            let mut bytes = Vec::new();
            let mut backend = TerminalBackend::new(&mut bytes);
            backend.join_rules = join;
            let cells = ["╭", "─", "消", "息", "─", "╮", "╰", "─", "╯"].map(Cell::new);
            let positions = [
                (2, 0),
                (3, 0),
                (4, 0),
                (6, 0),
                (8, 0),
                (9, 0),
                (2, 2),
                (3, 2),
                (4, 2),
            ];
            backend
                .draw(
                    positions
                        .into_iter()
                        .zip(&cells)
                        .map(|((x, y), cell)| (x, y, cell)),
                )
                .unwrap();
            let output = String::from_utf8(bytes).unwrap();
            assert_eq!(output.contains("╭─"), join);
            assert_eq!(output.contains("─╮"), join);
            assert_eq!(output.contains("╰─╯"), join);
            assert!(output.contains("\x1b[1;9H"));
            assert!(output.contains("\x1b[3;3H"));
        }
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
