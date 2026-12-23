use std::{
    io::{self, Stdout, Write},
    time::Duration,
};

use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute, queue,
    style::{Attribute, ContentStyle, Print, PrintStyledContent},
    terminal::{SetTitle, disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    backend::CrosstermBackend,
    buffer::Buffer,
    layout::{Position, Size},
    style::{Modifier, Style},
    text::Line,
};

use super::{inline_view::Composition, state::UiState};

const RESIZE_SETTLE: Duration = Duration::from_millis(60);

pub(super) struct InlineScreen {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    height: u16,
    size: Size,
    above_cursor: Vec<u16>,
    column: u16,
    title: String,
}

impl InlineScreen {
    pub(super) fn open() -> io::Result<Self> {
        enable_raw_mode()?;
        if let Err(error) = execute!(io::stdout(), EnableBracketedPaste) {
            let _ = disable_raw_mode();
            return Err(error);
        }
        let terminal = inline_terminal(1)?;
        Ok(Self {
            size: terminal.size()?,
            terminal,
            height: 1,
            above_cursor: Vec::new(),
            column: 0,
            title: String::new(),
        })
    }

    pub(super) fn sync(&mut self) -> io::Result<Size> {
        let mut size = self.terminal.size()?;
        if size != self.size {
            size = settled(size, || {
                std::thread::sleep(RESIZE_SETTLE);
                self.terminal.size()
            })?;
            let cursor = self.terminal.get_cursor_position()?;
            let above = rows_above(&self.above_cursor, self.column, size.width);
            self.size = size;
            self.terminal
                .set_cursor_position((0, cursor.y.saturating_sub(above)))?;
            execute!(
                io::stdout(),
                crossterm::terminal::Clear(crossterm::terminal::ClearType::FromCursorDown)
            )?;
            self.anchor(self.height)?;
        }
        Ok(size)
    }

    pub(super) fn fit(&mut self, height: u16) -> io::Result<()> {
        if height != self.height {
            self.terminal.clear()?;
            self.anchor(height)?;
        }
        Ok(())
    }

    pub(super) fn commit(&mut self, lines: &[Line<'_>]) -> io::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        self.terminal.clear()?;
        write_lines(&mut io::stdout(), lines)?;
        self.anchor(self.height)
    }

    pub(super) fn draw(&mut self, composition: &Composition, state: &UiState) -> io::Result<()> {
        let mut cursor = Position::ORIGIN;
        let frame = self
            .terminal
            .draw(|frame| cursor = composition.draw(frame, state))?;
        self.above_cursor = text_widths(frame.buffer, cursor.y);
        self.column = cursor.x;
        Ok(())
    }

    pub(super) fn show_title(&mut self, title: String) -> io::Result<()> {
        if title != self.title {
            execute!(io::stdout(), SetTitle(&title))?;
            self.title = title;
        }
        Ok(())
    }

    pub(super) fn suspend(&mut self) -> io::Result<()> {
        self.show_title(String::new())?;
        self.terminal.clear()?;
        disable_raw_mode()
    }

    pub(super) fn resume(&mut self) -> io::Result<()> {
        enable_raw_mode()?;
        self.terminal.clear()?;
        self.anchor(self.height)
    }

    fn anchor(&mut self, height: u16) -> io::Result<()> {
        self.terminal = inline_terminal(height)?;
        self.height = height;
        self.above_cursor = vec![0; usize::from(height.saturating_sub(1))];
        self.column = 0;
        Ok(())
    }
}

impl Drop for InlineScreen {
    fn drop(&mut self) {
        let _ = self.show_title(String::new());
        let _ = self.terminal.clear();
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = self.terminal.show_cursor();
    }
}

fn inline_terminal(height: u16) -> io::Result<Terminal<CrosstermBackend<Stdout>>> {
    Terminal::with_options(
        CrosstermBackend::new(io::stdout()),
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )
}

fn settled(mut size: Size, mut read: impl FnMut() -> io::Result<Size>) -> io::Result<Size> {
    loop {
        let next = read()?;
        if next == size {
            return Ok(size);
        }
        size = next;
    }
}

fn text_widths(buffer: &Buffer, until: u16) -> Vec<u16> {
    let area = buffer.area;
    (area.top()..until)
        .map(|row| {
            (area.left()..area.right())
                .rev()
                .find(|column| buffer[(*column, row)].symbol() != " ")
                .map_or(0, |column| column + 1)
        })
        .collect()
}

fn rows_above(widths: &[u16], column: u16, width: u16) -> u16 {
    let width = width.max(1);
    widths
        .iter()
        .map(|used| used.div_ceil(width).max(1))
        .sum::<u16>()
        + column / width
}

fn write_lines(out: &mut impl Write, lines: &[Line<'_>]) -> io::Result<()> {
    for line in lines {
        for span in &line.spans {
            let text = span
                .content
                .chars()
                .filter(|character| *character == '\t' || !character.is_control())
                .collect::<String>();
            let style = content_style(line.style.patch(span.style));
            queue!(out, PrintStyledContent(style.apply(text)))?;
        }
        queue!(out, Print("\r\n"))?;
    }
    out.flush()
}

fn content_style(style: Style) -> ContentStyle {
    let mut content = ContentStyle {
        foreground_color: style.fg.map(Into::into),
        background_color: style.bg.map(Into::into),
        ..ContentStyle::default()
    };
    for (modifier, attribute) in [
        (Modifier::BOLD, Attribute::Bold),
        (Modifier::ITALIC, Attribute::Italic),
    ] {
        if style.add_modifier.contains(modifier) {
            content.attributes.set(attribute);
        }
    }
    content
}

#[cfg(test)]
#[path = "inline_screen_tests.rs"]
mod tests;
