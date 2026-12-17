//! Compares a page the Rust app renders with the PHP app's answer to the same request, as replay
//! compares them (`futago_diff::normalize_html`): byte for byte once the CSRF tags are dropped,
//! the whitespace between tags removed and other whitespace runs collapsed. A stricter check
//! would fail on Blade's indentation, which replay accepts; a looser one, on elements only,
//! missed Chirper's `GET /` (` />` against `/>`). `futago port` stores the PHP answers of a
//! route's corpus probes under `tests/php/`.

use futago_diff::normalize_html;

const CONTEXT: usize = 60;

/// Panics, naming the first differing byte and the text around it, unless `actual` is the PHP
/// page `expected` as replay compares them.
///
/// # Panics
///
/// When the pages differ.
#[track_caller]
pub fn assert_same(actual: &str, expected: &str) {
    if let Some(message) = difference(actual, expected) {
        panic!("{message}");
    }
}

/// How `actual` differs from the PHP page `expected`, `None` when replay would match them.
#[must_use]
pub fn difference(actual: &str, expected: &str) -> Option<String> {
    let actual = normalize_html(actual.as_bytes());
    let expected = normalize_html(expected.as_bytes());
    if actual == expected {
        return None;
    }
    let offset = actual
        .bytes()
        .zip(expected.bytes())
        .position(|(left, right)| left != right)
        .unwrap_or_else(|| actual.len().min(expected.len()));
    Some(format!(
        "the page differs from the PHP answer at byte {offset} of the normalised pages (Rust {} bytes, PHP {} bytes)\n  Rust: {:?}\n  PHP:  {:?}",
        actual.len(),
        expected.len(),
        around(&actual, offset),
        around(&expected, offset),
    ))
}

fn around(text: &str, offset: usize) -> &str {
    let mut start = offset.saturating_sub(CONTEXT);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (offset + CONTEXT).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    &text[start..end]
}

#[cfg(test)]
mod tests {
    use super::{assert_same, difference};

    const PHP: &str = "<svg><path d=\"M1\" /><path d=\"M2\"/></svg>";

    #[test]
    fn fails_on_a_one_byte_difference() {
        // Chirper's `GET /`: the dark art closes its paths with `/>`, the generated macro wrote ` />`.
        let rust = "<svg><path d=\"M1\" /><path d=\"M2\" /></svg>";
        let message = difference(rust, PHP).expect("one extra space is a difference");
        assert!(message.contains("at byte 32"), "{message}");
        assert!(message.contains("(Rust 41 bytes, PHP 40 bytes)"), "{message}");
    }

    #[test]
    #[should_panic(expected = "differs from the PHP answer")]
    fn fails_on_untrimmed_text() {
        // Chirper's navigation: Blade trims a component's `$slot`, `caller()` was not trimmed.
        assert_same("<a href=\"/profile\"> Profile </a>", "<a href=\"/profile\">Profile</a>");
    }

    #[test]
    fn accepts_other_csrf_tokens_and_indentation_between_tags() {
        let php = "<head>\n            <meta name=\"csrf-token\" content=\"aaa\">\n</head><form><input type=\"hidden\" name=\"_token\" value=\"aaa\" autocomplete=\"off\"></form>";
        let rust = "<head>\n    <meta name=\"csrf-token\" content=\"bbbb\">\n</head><form><input type=\"hidden\" name=\"_token\" value=\"bbbb\" autocomplete=\"off\"></form>";
        assert_same(rust, php);
        assert_same(PHP, PHP);
    }
}
