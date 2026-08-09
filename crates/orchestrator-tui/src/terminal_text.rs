use std::borrow::Cow;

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

pub(crate) fn escape_terminal_text(value: &str) -> Cow<'_, str> {
    escape_terminal_text_impl(value, false)
}

pub(crate) fn escape_terminal_text_preserving_newlines(value: &str) -> Cow<'_, str> {
    escape_terminal_text_impl(value, true)
}

fn escape_terminal_text_impl(value: &str, preserve_newlines: bool) -> Cow<'_, str> {
    let additional_capacity = additional_escape_capacity(value, preserve_newlines);
    if additional_capacity == 0 {
        return Cow::Borrowed(value);
    }

    let mut escaped = String::with_capacity(value.len() + additional_capacity);
    for character in value.chars() {
        if should_escape(character, preserve_newlines) {
            push_visible_escape(&mut escaped, character);
        } else {
            escaped.push(character);
        }
    }
    Cow::Owned(escaped)
}

fn additional_escape_capacity(value: &str, preserve_newlines: bool) -> usize {
    let mut ascii_additional_capacity = 0;
    for byte in value.bytes() {
        if !byte.is_ascii() {
            return value
                .chars()
                .filter(|character| should_escape(*character, preserve_newlines))
                .map(|character| visible_escape_len(character) - character.len_utf8())
                .sum();
        }
        if should_escape(char::from(byte), preserve_newlines) {
            ascii_additional_capacity += visible_escape_len(char::from(byte)) - 1;
        }
    }
    ascii_additional_capacity
}

fn push_visible_escape(output: &mut String, character: char) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let code = u32::from(character);
    let digit_count = visible_escape_digits(code);
    let mut digits = [0_u8; 6];
    let mut remaining = code;
    for digit in digits[..digit_count].iter_mut().rev() {
        *digit = HEX[(remaining & 0x0f) as usize];
        remaining >>= 4;
    }

    output.push_str("[U+");
    for digit in &digits[..digit_count] {
        output.push(char::from(*digit));
    }
    output.push(']');
}

fn visible_escape_len(character: char) -> usize {
    visible_escape_digits(u32::from(character)) + 4
}

const fn visible_escape_digits(code: u32) -> usize {
    if code <= 0xffff {
        4
    } else if code <= 0xfffff {
        5
    } else {
        6
    }
}

const fn should_escape(character: char, preserve_newlines: bool) -> bool {
    requires_visible_escape(character) && !(preserve_newlines && character == '\n')
}

pub(crate) fn contains_unsafe_terminal_text(value: &str) -> bool {
    value.chars().any(requires_visible_escape)
}

const fn requires_visible_escape(character: char) -> bool {
    matches!(
        character,
        '\u{0000}'..='\u{001f}'
            | '\u{007f}'
            | '\u{0080}'..='\u{009f}'
            | '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{2066}'..='\u{2069}'
            | '\u{206a}'..='\u{206f}'
            | '\u{2060}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, io};

    use super::{
        contains_unsafe_terminal_text, escape_terminal_text,
        escape_terminal_text_preserving_newlines, normalize_paste,
    };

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

    #[test]
    fn escapes_invisible_separators_joiners_bom_and_tags_but_preserves_emoji_zwj() {
        assert_eq!(
            escape_terminal_text(
                "safe\u{1f469}\u{200d}\u{1f4bb}\u{2028}\u{2029}\u{200b}\u{2060}\u{feff}\u{e0001}"
            ),
            "safe\u{1f469}\u{200d}\u{1f4bb}[U+2028][U+2029][U+200B][U+2060][U+FEFF][U+E0001]"
        );
    }

    #[test]
    fn visible_escape_tokens_are_stable_when_presented_again() {
        let visible = "literal [U+001B] and [U+202E]";

        assert_eq!(escape_terminal_text(visible), visible);
        assert_eq!(
            escape_terminal_text(&escape_terminal_text("\u{1b}\u{202e}")),
            "[U+001B][U+202E]"
        );
    }

    #[test]
    fn escape_ownership_borrows_safe_text_and_owns_visible_replacements() -> Result<(), io::Error> {
        let safe = "safe \u{d55c}\u{ae00} \u{1f469}\u{200d}\u{1f4bb}".repeat(1_024);
        let Cow::Borrowed(borrowed) = escape_terminal_text(&safe) else {
            return Err(io::Error::other(
                "safe terminal text allocated a replacement",
            ));
        };
        assert!(std::ptr::eq(borrowed.as_ptr(), safe.as_ptr()));
        let safe_multiline = format!("{safe}\n{safe}");
        let Cow::Borrowed(_) = escape_terminal_text_preserving_newlines(&safe_multiline) else {
            return Err(io::Error::other(
                "safe multiline text allocated a replacement",
            ));
        };
        assert_eq!(
            escape_terminal_text("unsafe \u{1b}\u{206a}"),
            Cow::<str>::Owned("unsafe [U+001B][U+206A]".to_owned())
        );
        assert_eq!(
            escape_terminal_text_preserving_newlines("unsafe\n\u{1b}"),
            Cow::<str>::Owned("unsafe\n[U+001B]".to_owned())
        );
        Ok(())
    }

    #[test]
    fn escapes_deprecated_directional_formatting_controls_through_u206f() {
        let raw = "\u{206a}\u{206b}\u{206c}\u{206d}\u{206e}\u{206f}";
        let visible = "[U+206A][U+206B][U+206C][U+206D][U+206E][U+206F]";

        assert_eq!(escape_terminal_text(raw), visible);
        assert_eq!(
            escape_terminal_text_preserving_newlines(&format!("{raw}\n{raw}")),
            format!("{visible}\n{visible}")
        );
        for character in raw.chars() {
            assert!(contains_unsafe_terminal_text(&character.to_string()));
        }
    }
}
