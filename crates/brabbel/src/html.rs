//! Converts the HTML of Mumble text messages to plain text.

/// Strips tags, turns `<br>`, `<p>` and `<li>` into line breaks and decodes
/// the common entities. Good enough for chat; images and links become their
/// text (or nothing).
pub fn to_plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut chars = html.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '<' => {
                let rest = &html[i + 1..];
                // `tag_len` excludes the closing '>', `end` includes it.
                let (tag_len, end) = rest
                    .find('>')
                    .map_or((rest.len(), rest.len()), |e| (e, e + 1));
                let tag = rest[..tag_len].trim().to_ascii_lowercase();
                let name = tag
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("");
                if matches!(name, "br" | "p" | "div" | "li" | "tr")
                    && !out.is_empty()
                    && !out.ends_with('\n')
                {
                    out.push('\n');
                }
                while chars.peek().is_some_and(|&(j, _)| j <= i + end) {
                    chars.next();
                }
            }
            '&' => {
                let rest = &html[i..];
                match rest.bytes().take(11).position(|b| b == b';') {
                    Some(e) => {
                        let entity = &rest[1..e];
                        match decode_entity(entity) {
                            Some(decoded) => {
                                out.push(decoded);
                                while chars.peek().is_some_and(|&(j, _)| j <= i + e) {
                                    chars.next();
                                }
                            }
                            None => out.push('&'),
                        }
                    }
                    None => out.push('&'),
                }
            }
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{a0}'),
        _ => {
            let number = entity.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::to_plain_text;

    #[test]
    fn long_ampersand_runs_stay_linear() {
        let html = "&".repeat(200_000);
        assert_eq!(to_plain_text(&html).len(), 200_000);
    }

    #[test]
    fn strips_tags_and_decodes_entities() {
        assert_eq!(to_plain_text("<b>hi</b> &amp; &lt;bye&gt;"), "hi & <bye>");
        assert_eq!(to_plain_text("a<br/>b<br>c"), "a\nb\nc");
        assert_eq!(to_plain_text("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(to_plain_text("&#228;&#x1F600;"), "ä😀");
        assert_eq!(to_plain_text("Tom & Jerry"), "Tom & Jerry");
        assert_eq!(to_plain_text("&bogus; <unclosed"), "&bogus;");
    }

    #[test]
    fn roundtrips_brabbel_escaping() {
        let text = "a<b>&\"c\"\nd";
        assert_eq!(to_plain_text(&brabbel_session::text_to_html(text)), text);
    }

    #[test]
    fn handles_multibyte_text() {
        assert_eq!(to_plain_text("<i>Grüße</i> — 你好"), "Grüße — 你好");
    }

    #[test]
    fn unclosed_tag_with_multibyte_text_does_not_panic() {
        assert_eq!(to_plain_text("hi <ä"), "hi");
        assert_eq!(to_plain_text("<你好"), "");
    }
}
