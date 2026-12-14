use console::{Key, Term};
use std::io::{self, Read, Write};

use super::cursor::StringCursor;

pub enum State<T> {
    Active,
    Submit(T),
    Cancel,
    Error(String),
}

#[derive(PartialEq, Eq)]
pub enum Event {
    Key(Key),
}

/// Marks the place of the terminal cursor in a rendered frame.
///
/// Screen readers and Braille displays follow the terminal cursor, not the
/// highlighting. A prompt or theme puts this mark in front of the active
/// item or at the edit position. The interaction strips every mark before
/// it writes the frame and moves the hidden cursor to the last one.
pub(crate) const CURSOR_MARK: char = '\u{FDD0}';

/// Removes the cursor marks from a frame.
///
/// Returns the frame and the byte offset of the last mark in it.
fn strip_cursor_mark(marked: &str) -> (String, Option<usize>) {
    let offset = marked
        .rfind(CURSOR_MARK)
        .map(|i| i - marked[..i].matches(CURSOR_MARK).count() * CURSOR_MARK.len_utf8());
    (marked.replace(CURSOR_MARK, ""), offset)
}

/// Locates a cursor offset of a written frame on the terminal.
///
/// Returns the number of rows between the cursor and the end of the frame,
/// and the column of the cursor.
fn cursor_position(frame: &str, offset: usize, width: usize) -> (usize, usize) {
    let width = width.max(1);
    let rows = |text: &str| wrap(text, width).matches('\n').count();
    let line_start = frame[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line_width = console::measure_text_width(&frame[line_start..offset]);
    let row = rows(&frame[..line_start]) + line_width / width;
    (rows(frame).saturating_sub(row), line_width % width)
}

/// Wraps text to fit the terminal width.
fn wrap(text: &str, width: usize) -> String {
    use textwrap::{core::Word, fill, Options, WordSeparator};

    fill(
        text,
        Options::new(width).word_separator(
            // Workaround to prevent textwrap from splitting words by spaces
            // which breaks the layout of the prompt. Instead, we treat
            // each line as a single word which forces wrapping it hardly
            // at the end of the terminal width.
            WordSeparator::Custom(|line| Box::new(vec![Word::from(line)].into_iter())),
        ),
    )
}

/// A component that renders itself as a prompt and handles user input.
///
/// Two methods are mandatory to implement:
/// [`render()`](PromptInteraction::render) and [`on()`](PromptInteraction::on).
///
/// Interaction with the user starts with [`interact()`](PromptInteraction::interact).
pub trait PromptInteraction<T> {
    /// Renders the prompt according to the interaction state.
    fn render(&mut self, state: &State<T>) -> String;

    /// Handles user input.
    fn on(&mut self, event: &Event) -> State<T>;

    /// Returns the cursor object which is going to be manipulated and modified
    /// during the user interaction.
    fn input(&mut self) -> Option<&mut StringCursor> {
        None
    }

    /// Whether features like Alt-Backspace and Alt-ArrowLeft/Right are allowed.
    /// Word editing is disabled for password prompts, for example.
    fn allow_word_editing(&self) -> bool {
        true
    }

    /// Starts the interaction with the user via stderr.
    fn interact(&mut self) -> io::Result<T> {
        self.interact_on(&mut Term::stderr())
    }

    /// Starts the interaction with the user via the given terminal.
    fn interact_on(&mut self, term: &mut Term) -> io::Result<T> {
        if !term.is_term() {
            return Err(io::ErrorKind::NotConnected.into());
        }

        term.hide_cursor()?;
        let result = self.interact_on_prepared(term);
        term.show_cursor()?;
        result
    }

    /// Starts the interaction with the user via the prepared terminal.
    /// This is a common boilerplate code.
    fn interact_on_prepared(&mut self, term: &mut Term) -> io::Result<T> {
        let mut state = State::Active;
        let mut prev_marked = String::new();
        let mut prev_frame = String::new();
        // Rows between the cursor and the end of the written frame.
        let mut rows_above_end = 0;

        loop {
            let marked = self.render(&state);

            if marked != prev_marked {
                let (frame, cursor) = strip_cursor_mark(&marked);
                let width = term.size().1 as usize;
                let prev_frame_check = wrap(&prev_frame, width);

                term.move_cursor_down(rows_above_end)?;
                term.clear_last_lines(prev_frame_check.lines().count())?;
                term.write_all(frame.as_bytes())?;
                rows_above_end = 0;

                if let (State::Active | State::Error(_), Some(offset)) = (&state, cursor) {
                    let (rows, column) = cursor_position(&frame, offset, width);
                    term.move_cursor_up(rows)?;
                    term.write_str("\r")?;
                    term.move_cursor_right(column)?;
                    rows_above_end = rows;
                }
                term.flush()?;

                prev_marked = marked;
                prev_frame = frame;
            }

            if let State::Submit(_) | State::Cancel = state {
                term.move_cursor_down(rows_above_end)?;
            }

            match state {
                State::Submit(result) => return Ok(result),
                State::Cancel => return Err(io::ErrorKind::Interrupted.into()),
                _ => {}
            }

            match term.read_key_raw() {
                Ok(Key::Escape) => {
                    state = State::Cancel;

                    // WORKAROUND: for the `Esc` key, `Cancel` means "cancellation of cancellation".
                    if let State::Cancel = self.on(&Event::Key(Key::Escape)) {
                        state = State::Active;
                    }
                }

                Ok(Key::CtrlC) => state = State::Cancel,

                Ok(key) => {
                    // Emacs-style keybindings.
                    let key = match key {
                        Key::Char('\x01') => Key::Home,      // Ctrl-A
                        Key::Char('\x05') => Key::End,       // Ctrl-E
                        Key::Char('\x10') => Key::ArrowUp,   // Ctrl-P
                        Key::Char('\x0e') => Key::ArrowDown, // Ctrl-N
                        _ => key,
                    };
                    let word_editing = self.allow_word_editing();
                    if let Some(cursor) = self.input() {
                        match key {
                            Key::Char(chr) if !chr.is_ascii_control() => cursor.insert(chr),
                            Key::Backspace => cursor.delete_left(),
                            Key::Del => cursor.delete_right(),
                            Key::ArrowLeft => cursor.move_left(),
                            Key::ArrowRight => cursor.move_right(),
                            Key::ArrowUp => cursor.move_up(),
                            Key::ArrowDown => cursor.move_down(),
                            Key::Home => cursor.move_home(),
                            Key::End => cursor.move_end(),

                            // Alt-Backspace
                            Key::Char('\u{17}') if word_editing => cursor.delete_word_to_the_left(),

                            // Alt/Ctrl
                            Key::UnknownEscSeq(ref chars) if word_editing => {
                                match chars.as_slice() {
                                    // Alt | Ctrl-Backspace
                                    ['\u{7f}'] => cursor.delete_word_to_the_left(),
                                    // Alt-ArrowLeft | Alt-b
                                    ['b'] => cursor.move_left_by_word(),
                                    // Alt-ArrowRight | Alt-f
                                    ['f'] => cursor.move_right_by_word(),
                                    // Alt | Ctrl
                                    ['[', '1', ';'] => {
                                        let mut two_chars = [0; 2];
                                        term.read_exact(&mut two_chars)?;
                                        match two_chars {
                                            // Alt | Ctrl-ArrowLeft
                                            [b'3', b'D'] | [b'5', b'D'] => {
                                                cursor.move_left_by_word()
                                            }
                                            // Alt | Ctrl-ArrowRight
                                            [b'3', b'C'] | [b'5', b'C'] => {
                                                cursor.move_right_by_word()
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }

                    state = self.on(&Event::Key(key));
                }

                // Legacy handling of Ctrl-C as a cancel event. Might not be needed, but keeping it to be safe.
                Err(e) if e.kind() == io::ErrorKind::Interrupted => state = State::Cancel,

                // Don't handle other errors, just break the loop and propagate
                // them.
                Err(e) => {
                    term.move_cursor_down(rows_above_end)?;
                    return Err(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn strip_cursor_mark_reports_the_last_mark() {
        let marked = format!("a{CURSOR_MARK}b\n{CURSOR_MARK}cd\n");
        assert_eq!(
            strip_cursor_mark(&marked),
            ("ab\ncd\n".to_string(), Some(3))
        );
        assert_eq!(strip_cursor_mark("ab\n"), ("ab\n".to_string(), None));
    }

    #[test]
    fn cursor_position_counts_rows_from_the_end() {
        let frame = "header\nitem one\nitem two\nfooter\n";
        let offset = frame.find("item two").unwrap();
        assert_eq!(cursor_position(frame, offset, 80), (2, 0));
        assert_eq!(cursor_position(frame, offset + 5, 80), (2, 5));
    }

    #[test]
    fn cursor_position_follows_wrapped_lines() {
        // The first line wraps once at width 4, the cursor sits on "fgh".
        let frame = "abcdefgh\nij\n";
        assert_eq!(cursor_position(frame, 5, 4), (2, 1));
        assert_eq!(cursor_position(frame, 9, 4), (1, 0));
    }

    #[test]
    fn cursor_position_ignores_escape_sequences() {
        let frame = format!("{}x\n", console::style("ab").reverse().force_styling(true));
        let offset = frame.find('x').unwrap();
        assert_eq!(cursor_position(&frame, offset, 80), (1, 2));
    }
}
