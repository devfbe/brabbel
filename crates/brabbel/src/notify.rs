//! Text helpers for desktop notifications.

// The UI wires these into the session window in a later change.
#![allow(dead_code)]

const MAX_BODY_CHARS: usize = 200;
/// Input kept after image replacement; a notification shows 200 characters.
const MAX_HTML_BYTES: usize = 8 * 1024;
const PICTURE: &str = "[picture]";

/// Plain text of a received HTML message for a notification body: images
/// shown as `[picture]`, whitespace collapsed, at most 200 characters.
pub fn notification_body(html: &str) -> String {
    let html = replace_images(html);
    let mut end = html.len().min(MAX_HTML_BYTES);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let text = crate::html::to_plain_text(&html[..end]);
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_BODY_CHARS {
        return collapsed;
    }
    let mut short: String = collapsed.chars().take(MAX_BODY_CHARS - 1).collect();
    short.push('…');
    short
}

/// Replaces every `<img …>` tag with the picture placeholder, which
/// `to_plain_text` would otherwise drop.
fn replace_images(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = find_img_tag(rest) {
        out.push_str(&rest[..start]);
        out.push(' ');
        out.push_str(PICTURE);
        out.push(' ');
        match tag_end(&rest[start..]) {
            Some(end) => rest = &rest[start + end + 1..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Index of the `>` closing the tag at the start of `tag`, skipping quoted
/// attribute values.
fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in tag.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn find_img_tag(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(i) = text[from..].find('<') {
        let at = from + i;
        let name = bytes.get(at + 1..at + 4)?;
        let after = bytes.get(at + 4).copied();
        if name.eq_ignore_ascii_case(b"img")
            && after.is_none_or(|b| b.is_ascii_whitespace() || b == b'/' || b == b'>')
        {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Whether `text` contains `name` as a whole word, ignoring case. Unicode
/// letters and digits count as word characters.
pub fn mentions(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let name = name.to_lowercase();
    text.match_indices(&name).any(|(start, found)| {
        let before = text[..start].chars().next_back();
        let after = text[start + found.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

#[cfg(test)]
mod tests {
    use super::{mentions, notification_body};

    #[test]
    fn body_replaces_pictures_and_shortens() {
        assert_eq!(
            notification_body("<b>hi</b> <img src=\"data:image/png;base64,AAAA\"/> there"),
            "hi [picture] there"
        );
        let long = notification_body(&"a".repeat(500));
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn body_handles_odd_image_tags() {
        assert_eq!(notification_body("<img src=\"x"), "[picture]");
        assert_eq!(notification_body("<IMG SRC=x>"), "[picture]");
        assert_eq!(
            notification_body("<img alt=\">\" src=x> ok"),
            "[picture] ok"
        );
        assert_eq!(notification_body("<img alt='>' src=x> ok"), "[picture] ok");
    }

    #[test]
    fn body_counts_characters_not_bytes() {
        let body = notification_body(&"ä".repeat(500));
        assert_eq!(body.chars().count(), 200);
        assert!(body.ends_with('…'));
    }

    #[test]
    fn body_survives_hostile_input() {
        let hostile = format!("{}{}", "&".repeat(500_000), "<".repeat(500_000));
        assert_eq!(notification_body(&hostile).chars().count(), 200);
        let images = "<img src=\"data:image/png;base64,AAAA\">".repeat(30_000);
        assert!(notification_body(&images).ends_with('…'));
    }

    #[test]
    fn mentions_whole_words_only() {
        assert!(mentions("hey Sam!", "sam"));
        assert!(!mentions("samstag", "sam"));
        assert!(mentions("@sam:", "sam"));
        assert!(mentions("Jürgen ok", "jürgen"));
        assert!(!mentions("xjürgen", "jürgen"));
        assert!(!mentions("hello", ""));
        assert!(mentions("samstag sam", "sam"));
    }
}
