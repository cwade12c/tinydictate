use tinyasr::Word;

/// Format a slice of TinyASR words into natural text, respecting `Word::join`
/// (which marks tokens like CJK characters or syllables that attach without spaces).
pub fn format_words(words: &[Word]) -> String {
    let mut out = String::new();
    for word in words {
        let piece = word.text.trim();
        if piece.is_empty() {
            continue;
        }
        if !out.is_empty() && !word.join {
            out.push(' ');
        }
        out.push_str(piece);
    }
    out
}

/// Prepare a committed sentence for desktop text injection.
pub fn prepare_commit_text(words: &[Word], trailing_space: bool) -> Option<String> {
    let mut text = format_words(words);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() != text.len() {
        text = trimmed.to_string();
    }
    if trailing_space && !text.ends_with(char::is_whitespace) {
        text.push(' ');
    }
    Some(text)
}

/// Normalize common typographic Unicode punctuation to plain ASCII equivalents
/// so `ydotool` (which types via Linux evdev keycodes) never drops characters.
pub fn normalize_for_ydotool(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{2032}' => out.push('\''),
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{2033}' => out.push('"'),
            '\u{2013}' | '\u{2014}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{00A0}' | '\u{202F}' | '\u{2009}' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, join: bool) -> Word {
        Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    #[test]
    fn formats_regular_and_joined_words() {
        let words = vec![w("Hello,", false), w("world!", false)];
        assert_eq!(format_words(&words), "Hello, world!");

        let cjk = vec![w("你", false), w("好", true), w("。", true)];
        assert_eq!(format_words(&cjk), "你好。");
    }

    #[test]
    fn prepares_commit_with_optional_trailing_space() {
        let words = vec![w("Run", false), w("cargo", false), w("test.", false)];
        assert_eq!(
            prepare_commit_text(&words, true).as_deref(),
            Some("Run cargo test. ")
        );
        assert_eq!(
            prepare_commit_text(&words, false).as_deref(),
            Some("Run cargo test.")
        );
        assert_eq!(prepare_commit_text(&[], true), None);
        assert_eq!(prepare_commit_text(&[w("   ", false)], true), None);
    }

    #[test]
    fn normalizes_typographic_punctuation_for_ydotool() {
        let input = "It\u{2019}s \u{201C}fast\u{201D} \u{2014} really\u{2026}\u{00A0}yes";
        assert_eq!(
            normalize_for_ydotool(input),
            "It's \"fast\" - really... yes"
        );
    }
}
