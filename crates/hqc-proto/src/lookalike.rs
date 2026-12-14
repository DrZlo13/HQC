//! Text that reads as one of the hub's or the worker's own marks (SPEC §7.1, §7.1.1).
//!
//! A line that opens a block the hub or the worker wrote starts with a mark (`[hqc room`,
//! `[hqc peer`, since SPEC 0.300 `[hqc approval`). [`escape`] replaces the mark in a text that is
//! not the hub's or the worker's own, in any ASCII case and with any run of whitespace between
//! its words. Other lookalikes (fullwidth forms, invisible characters inside, letters of another
//! script) are not folded since SPEC 0.334: the approver is a model that can be talked round in
//! other ways too, so this is a rail against a text that quotes a header, not a boundary.

/// What the worker's header of an input that asks an approver session to decide a permission
/// request starts with (since SPEC 0.300), and what it makes of it in a text ([`escape`]).
pub const APPROVAL_MARK: &str = "[hqc approval";
pub const APPROVAL_ESCAPED: &str = "[hqc-approval-text";

/// What the worker's header of a message from another session starts with (SPEC §7.1), and what
/// it makes of it in a text ([`escape`]).
pub const PEER_MARK: &str = "[hqc peer";
pub const PEER_ESCAPED: &str = "[hqc-peer-text";

/// `text` with every place that reads as `mark` replaced by `escaped`; the rest is kept byte for
/// byte. `mark` is lowercase ASCII with one space between its words; a place reads as it in any
/// ASCII case and with any run of whitespace for that space. Escaping again changes nothing as
/// long as `escaped` does not read as `mark`.
pub fn escape(text: &str, mark: &str, escaped: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(len) = match_at(rest, mark) {
            out.push_str(escaped);
            rest = &rest[len..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The length in bytes of the place at the start of `s` that reads as `mark`, if one is there.
fn match_at(s: &str, mark: &str) -> Option<usize> {
    let mut i = 0;
    for m in mark.chars() {
        if m == ' ' {
            let n: usize = s[i..]
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(char::len_utf8)
                .sum();
            if n == 0 {
                return None;
            }
            i += n;
        } else {
            let c = s[i..].chars().next()?;
            if !c.eq_ignore_ascii_case(&m) {
                return None;
            }
            i += c.len_utf8();
        }
    }
    Some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARK: &str = "[hqc room";
    const ESCAPED: &str = "[hqc-room-text";

    fn e(text: &str) -> String {
        escape(text, MARK, ESCAPED)
    }

    #[test]
    fn escapes_the_mark_in_any_case() {
        assert_eq!(e("plain"), "plain");
        assert_eq!(e("ünï [hqc room ✓"), "ünï [hqc-room-text ✓");
        assert_eq!(e("[[HQC Room"), "[[hqc-room-text");
        assert_eq!(e("[hqc roo"), "[hqc roo");
        assert_eq!(e("a [hqc \t room]b"), "a [hqc-room-text]b");
        assert_eq!(e("[hqc\u{3000}room"), "[hqc-room-text");
        assert_eq!(e(&e("[hqc room")), "[hqc-room-text");
    }

    #[test]
    fn the_approval_mark_is_escaped_like_the_others() {
        let e = |t: &str| escape(t, APPROVAL_MARK, APPROVAL_ESCAPED);
        assert_eq!(
            e("x [HQC  Approval request r from a/b] y"),
            "x [hqc-approval-text request r from a/b] y"
        );
        assert_eq!(e("[hqc approva"), "[hqc approva");
        assert_eq!(e(&e("[hqc approval")), "[hqc-approval-text");
    }
}
