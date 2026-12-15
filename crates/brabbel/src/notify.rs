//! Text helpers for desktop notifications.

// The UI wires these into the session window in a later change.
#![allow(dead_code)]

const MAX_BODY_CHARS: usize = 200;
const PICTURE: &str = "[picture]";

/// Plain text of a received HTML message for a notification body: images
/// shown as `[picture]`, whitespace collapsed, at most 200 characters.
pub fn notification_body(html: &str) -> String {
    let text = crate::html::to_plain_text(&replace_images(html));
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
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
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
