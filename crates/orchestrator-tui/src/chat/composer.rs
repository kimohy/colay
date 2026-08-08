use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::terminal_text::{escape_terminal_text, normalize_paste};

pub const MAX_COMPOSER_BYTES: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    Changed,
    Unchanged,
    Truncated,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerBuffer {
    text: String,
    cursor_byte: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerViewport {
    pub text: String,
    pub cursor_column: u16,
}

impl From<&str> for ComposerBuffer {
    fn from(value: &str) -> Self {
        let (text, _) = truncate_to_limit(value);
        let cursor_byte = text.len();
        Self { text, cursor_byte }
    }
}

impl ComposerBuffer {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub const fn cursor_byte(&self) -> usize {
        self.cursor_byte
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn set(&mut self, value: &str) -> InsertOutcome {
        let (text, truncated) = truncate_to_limit(value);
        let cursor_byte = text.len();
        if truncated {
            self.text = text;
            self.cursor_byte = cursor_byte;
            InsertOutcome::Truncated
        } else if self.text == text && self.cursor_byte == cursor_byte {
            InsertOutcome::Unchanged
        } else {
            self.text = text;
            self.cursor_byte = cursor_byte;
            InsertOutcome::Changed
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
    }

    pub fn insert_char(&mut self, value: char) -> InsertOutcome {
        self.insert(value.encode_utf8(&mut [0; 4]))
    }

    pub fn insert_paste(&mut self, value: &str) -> InsertOutcome {
        let normalized = normalize_paste(value);
        self.insert(&normalized)
    }

    pub fn backspace(&mut self) {
        let Some(start) = self.previous_boundary() else {
            return;
        };
        self.text.replace_range(start..self.cursor_byte, "");
        self.cursor_byte = start;
    }

    pub fn delete(&mut self) {
        let Some(end) = self.next_boundary() else {
            return;
        };
        self.text.replace_range(self.cursor_byte..end, "");
    }

    pub fn move_left(&mut self) {
        if let Some(start) = self.previous_boundary() {
            self.cursor_byte = start;
        }
    }

    pub fn move_right(&mut self) {
        if let Some(end) = self.next_boundary() {
            self.cursor_byte = end;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_byte = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor_byte = self.text.len();
    }

    #[must_use]
    pub fn display_window(&self, width: u16) -> ComposerViewport {
        if width == 0 {
            return ComposerViewport {
                text: String::new(),
                cursor_column: 0,
            };
        }

        let available_columns = usize::from(width - 1);
        let boundaries = grapheme_boundaries(&self.text);
        let presented = boundaries
            .windows(2)
            .map(|boundary| escape_terminal_text(&self.text[boundary[0]..boundary[1]]))
            .collect::<Vec<_>>();
        let cursor_index = boundaries
            .iter()
            .position(|&boundary| boundary == self.cursor_byte)
            .unwrap_or_default();
        let mut start_index = cursor_index;
        let mut end_index = cursor_index;
        let mut used_columns: usize = 0;

        while start_index > 0 {
            let candidate_width = UnicodeWidthStr::width(presented[start_index - 1].as_str());
            if used_columns.saturating_add(candidate_width) > available_columns {
                break;
            }
            start_index -= 1;
            used_columns += candidate_width;
        }

        let cursor_column = used_columns;
        while end_index + 1 < boundaries.len() {
            let candidate_width = UnicodeWidthStr::width(presented[end_index].as_str());
            if used_columns.saturating_add(candidate_width) > available_columns {
                break;
            }
            end_index += 1;
            used_columns += candidate_width;
        }

        ComposerViewport {
            text: presented[start_index..end_index].concat(),
            cursor_column: u16::try_from(cursor_column).unwrap_or(width - 1),
        }
    }

    fn insert(&mut self, value: &str) -> InsertOutcome {
        if value.is_empty() {
            return InsertOutcome::Unchanged;
        }

        let remaining = MAX_COMPOSER_BYTES.saturating_sub(self.text.len());
        let (inserted, truncated) = truncate_to_byte_limit(value, remaining);
        if inserted.is_empty() {
            return InsertOutcome::Truncated;
        }
        self.text.insert_str(self.cursor_byte, &inserted);
        let inserted_end = self.cursor_byte + inserted.len();
        self.cursor_byte = grapheme_boundaries(&self.text)
            .into_iter()
            .find(|&boundary| boundary >= inserted_end)
            .unwrap_or(self.text.len());
        if truncated {
            InsertOutcome::Truncated
        } else {
            InsertOutcome::Changed
        }
    }

    fn previous_boundary(&self) -> Option<usize> {
        grapheme_boundaries(&self.text)
            .into_iter()
            .rfind(|&boundary| boundary < self.cursor_byte)
    }

    fn next_boundary(&self) -> Option<usize> {
        grapheme_boundaries(&self.text)
            .into_iter()
            .find(|&boundary| boundary > self.cursor_byte)
    }
}

fn grapheme_boundaries(value: &str) -> Vec<usize> {
    let mut boundaries = value
        .grapheme_indices(true)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    boundaries.push(value.len());
    boundaries
}

fn truncate_to_limit(value: &str) -> (String, bool) {
    truncate_to_byte_limit(value, MAX_COMPOSER_BYTES)
}

fn truncate_to_byte_limit(value: &str, byte_limit: usize) -> (String, bool) {
    let mut truncated = false;
    let mut result = String::new();
    for grapheme in value.graphemes(true) {
        if result.len().saturating_add(grapheme.len()) > byte_limit {
            truncated = true;
            break;
        }
        result.push_str(grapheme);
    }
    (result, truncated)
}

#[cfg(test)]
mod tests {
    use super::{ComposerBuffer, InsertOutcome, MAX_COMPOSER_BYTES};

    #[test]
    fn edits_unicode_on_grapheme_boundaries() {
        let mut buffer = ComposerBuffer::from("Ae\u{301}👩🏽‍💻");
        buffer.move_home();
        buffer.move_right();
        assert_eq!(buffer.cursor_byte(), 1);
        buffer.delete();
        assert_eq!(buffer.as_str(), "A👩🏽‍💻");
        buffer.move_end();
        buffer.backspace();
        assert_eq!(buffer.as_str(), "A");
    }

    #[test]
    fn inserts_a_character_at_the_grapheme_cursor() {
        let mut buffer = ComposerBuffer::from("ab");
        buffer.move_home();
        buffer.move_right();

        assert_eq!(buffer.insert_char('X'), InsertOutcome::Changed);
        assert_eq!(buffer.as_str(), "aXb");
        assert_eq!(buffer.cursor_byte(), 2);
    }

    #[test]
    fn char_insertion_repositions_cursor_after_a_merged_grapheme() {
        let mut buffer = ComposerBuffer::from("👩👩");
        buffer.move_home();
        buffer.move_right();

        assert_eq!(buffer.insert_char('\u{200d}'), InsertOutcome::Changed);
        assert_eq!(buffer.as_str(), "👩\u{200d}👩");
        assert_eq!(buffer.cursor_byte(), buffer.as_str().len());

        buffer.backspace();
        assert!(buffer.is_empty());
    }

    #[test]
    fn paste_insertion_repositions_cursor_after_a_merged_grapheme() {
        let mut buffer = ComposerBuffer::from("👩👩");
        buffer.move_home();
        buffer.move_right();

        assert_eq!(buffer.insert_paste("\u{200d}"), InsertOutcome::Changed);
        assert_eq!(buffer.as_str(), "👩\u{200d}👩");
        assert_eq!(buffer.cursor_byte(), buffer.as_str().len());

        buffer.backspace();
        assert!(buffer.is_empty());
    }

    #[test]
    fn truncates_at_exactly_4096_utf8_bytes_without_splitting_a_grapheme() {
        let mut buffer = ComposerBuffer::from("a".repeat(MAX_COMPOSER_BYTES - 1).as_str());

        assert_eq!(buffer.insert_paste("bc"), InsertOutcome::Truncated);
        assert_eq!(buffer.as_str().len(), MAX_COMPOSER_BYTES);
        assert!(buffer.as_str().ends_with('b'));
    }

    #[test]
    fn display_window_reserves_a_cell_for_the_caret() {
        let mut buffer = ComposerBuffer::from("界x");
        buffer.move_end();

        let viewport = buffer.display_window(2);

        assert!(viewport.cursor_column < 2);
    }

    #[test]
    fn presentation_window_escapes_controls_without_changing_raw_text_or_cursor() {
        let raw = "A\u{202e}\u{1b}]52;c;secret\u{7}B";
        let buffer = ComposerBuffer::from(raw);

        let viewport = buffer.display_window(80);

        assert_eq!(buffer.as_str(), raw);
        assert_eq!(buffer.cursor_byte(), raw.len());
        assert_eq!(viewport.text, "A[U+202E][U+001B]]52;c;secret[U+0007]B");
        assert_eq!(viewport.cursor_column, 38);
    }
}
