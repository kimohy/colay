pub(crate) fn normalize_paste(value: &str) -> String {
    let mut normalized = String::with_capacity(value.len());
    let mut in_whitespace_run = false;
    for character in value.chars() {
        if matches!(character, '\r' | '\n' | '\t') {
            if !in_whitespace_run {
                normalized.push(' ');
                in_whitespace_run = true;
            }
        } else {
            normalized.push(character);
            in_whitespace_run = false;
        }
    }
    normalized
}

#[allow(dead_code)] // Render integration follows in a later interaction-safety slice.
pub(crate) fn escape_terminal_text(value: &str) -> String {
    escape_terminal_text_impl(value, false)
}

#[allow(dead_code)] // Render integration follows in a later interaction-safety slice.
pub(crate) fn escape_terminal_text_preserving_newlines(value: &str) -> String {
    escape_terminal_text_impl(value, true)
}

#[allow(dead_code)] // Called by the render-only escaping entry points above.
fn escape_terminal_text_impl(value: &str, preserve_newlines: bool) -> String {
    value
        .chars()
        .map(|character| {
            if preserve_newlines && character == '\n' {
                return character.to_string();
            }
            if requires_visible_escape(character) {
                format!("[U+{:04X}]", u32::from(character))
            } else {
                character.to_string()
            }
        })
        .collect()
}

#[allow(dead_code)] // Called by the render-only escaping entry points above.
const fn requires_visible_escape(character: char) -> bool {
    matches!(
        character,
        '\u{0000}'..='\u{001f}'
            | '\u{007f}'
            | '\u{0080}'..='\u{009f}'
            | '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

#[cfg(test)]
mod tests {
    use super::{escape_terminal_text, escape_terminal_text_preserving_newlines, normalize_paste};

    #[test]
    fn normalizes_cr_lf_and_tab_runs_to_spaces() {
        assert_eq!(
            normalize_paste("first\r\nsecond\t\tthird\n"),
            "first second third "
        );
    }

    #[test]
    fn escapes_terminal_controls_and_bidi_formatting_visibly() {
        assert_eq!(
            escape_terminal_text("ok\u{1b}]52;c;secret\u{7}\u{202e}"),
            "ok[U+001B]]52;c;secret[U+0007][U+202E]"
        );
    }

    #[test]
    fn escapes_c1_del_and_bidi_controls_but_can_preserve_newlines() {
        assert_eq!(
            escape_terminal_text("a\n\u{7f}\u{85}\u{2066}\u{61c}\u{200e}\u{200f}"),
            "a[U+000A][U+007F][U+0085][U+2066][U+061C][U+200E][U+200F]"
        );
        assert_eq!(
            escape_terminal_text_preserving_newlines("a\n\t"),
            "a\n[U+0009]"
        );
    }
}
