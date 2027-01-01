//! Dependency-free token estimate for context budgeting.
//!
//! The estimate is deliberately rough: ASCII characters count at roughly four
//! characters per token, CJK characters at one token each, and other Unicode
//! at the ASCII ratio. It exists so agents and operators can budget context
//! volume without pulling in a tokenizer dependency; it is not a billing
//! number.

/// Estimate the token count of `text` using a character-class heuristic.
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else if is_cjk(ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    ascii.div_ceil(4) + cjk + other.div_ceil(4)
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::estimate_tokens;

    #[test]
    fn empty_text_estimates_zero() {
        assert_eq!(estimate_tokens(""), 0);
    }

    #[test]
    fn ascii_text_uses_four_chars_per_token() {
        // "hello world" is 11 ASCII chars -> ceil(11/4) = 3.
        assert_eq!(estimate_tokens("hello world"), 3);
    }

    #[test]
    fn cjk_text_counts_one_token_per_char() {
        assert_eq!(estimate_tokens("你好世界"), 4);
        assert_eq!(estimate_tokens("日本語"), 3);
    }

    #[test]
    fn mixed_text_sums_character_classes() {
        // 4 ASCII chars (c, a, f, space) -> 1; 2 CJK chars -> 2; 1 other (é) -> 1.
        assert_eq!(estimate_tokens("café 你好"), 4);
    }
}
