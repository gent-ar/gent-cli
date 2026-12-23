use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    layout::{Rect, Size},
    style::{Color, Modifier, Style},
    text::Line,
};

use super::{super::inline_view::compose, rows_above, settled, text_widths, write_lines};
use crate::terminal::inline_tests::mid_turn;

fn written(lines: &[Line<'_>]) -> String {
    let mut out = Vec::new();
    write_lines(&mut out, lines).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn committed_lines_end_where_their_text_ends() {
    assert_eq!(
        written(&[Line::raw("● Done"), Line::default(), Line::raw("  next")]),
        "● Done\r\n\r\n  next\r\n"
    );
}

#[test]
fn committed_lines_keep_their_style_and_drop_terminal_controls() {
    let styled = Line::styled(
        "a\u{1b}[2J\tb",
        Style::default()
            .fg(Color::Red)
            .add_modifier(Modifier::BOLD | Modifier::ITALIC),
    );
    let text = written(&[styled]);
    assert!(text.contains("a[2J\tb"), "{text:?}");
    assert!(
        text.contains("\u{1b}[1m") && text.contains("\u{1b}[3m"),
        "{text:?}"
    );
    assert!(
        text.starts_with("\u{1b}[38;5;") && text.ends_with("\u{1b}[0m\r\n"),
        "{text:?}"
    );
}

#[test]
fn the_composer_never_fills_the_last_column_so_a_wider_terminal_joins_no_rows() {
    let mut state = mid_turn();
    state.replace_input("word ".repeat(60));
    let width = 60;
    let composition = compose(&state, &[], None, None, width);
    let height = composition.height(30);
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            composition.draw(frame, &state);
        })
        .unwrap();
    let widths = text_widths(terminal.backend().buffer(), height);
    assert_eq!(widths.into_iter().max(), Some(width - 1));
}

#[test]
fn a_resize_in_progress_is_waited_out_before_anything_is_drawn() {
    let mut widths = [90, 100, 110, 110, 120].into_iter();
    let size = settled(Size::new(80, 30), || {
        Ok(Size::new(widths.next().unwrap(), 30))
    });
    assert_eq!(size.unwrap(), Size::new(110, 30));
    assert_eq!(widths.next(), Some(120));
}

#[test]
fn the_composer_top_is_found_after_a_narrower_terminal_wrapped_its_rows() {
    let mut drawn = Buffer::empty(Rect::new(0, 19, 80, 4));
    drawn.set_string(0, 20, "─".repeat(79), Style::default());
    drawn.set_string(0, 21, "x".repeat(40), Style::default());
    let above = text_widths(&drawn, 22);
    assert_eq!(above, [0, 79, 40]);
    assert_eq!(rows_above(&above, 4, 114), 3);
    assert_eq!(rows_above(&above, 4, 79), 3);
    assert_eq!(rows_above(&above, 4, 40), 4);
    assert_eq!(rows_above(&above, 45, 39), 7);
}
