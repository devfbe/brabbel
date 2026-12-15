//! Rich text in chat messages, like the official client: received HTML is
//! turned into Pango markup and inline images, and typed text with a few
//! Markdown-style markers is turned into HTML.
//!
//! Received HTML is untrusted. Only a fixed set of formatting is mapped to
//! Pango markup, all text and attribute values are escaped, links are limited
//! to web and mail addresses, and only images embedded as `data:` URIs are
//! shown; nothing is ever fetched from the network.

use base64::Engine;
use html5gum::{Token, Tokenizer};

/// Embedded images larger than this (base64-encoded) are not decoded.
const MAX_IMAGE_SOURCE: usize = 4 * 1024 * 1024;
/// Formatting nested deeper than this is ignored; deep nesting of `<big>`
/// and the like would make text layout very slow.
const MAX_DEPTH: usize = 16;

/// A piece of a rendered message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// Pango markup.
    Markup(String),
    /// An embedded image file (PNG, JPEG or GIF), not yet decoded.
    Image(Vec<u8>),
}

/// Converts message HTML into blocks of Pango markup and images.
pub fn render(html: &str) -> Vec<Block> {
    let mut r = Renderer::default();
    for token in Tokenizer::new(html).flatten() {
        match token {
            Token::StartTag(tag) => {
                let name = String::from_utf8_lossy(&tag.name).into_owned();
                let attr = |key: &str| {
                    tag.attributes
                        .get(key.as_bytes())
                        .map(|v| String::from_utf8_lossy(v).into_owned())
                };
                r.start(&name, &attr, tag.self_closing);
            }
            Token::EndTag(tag) => r.end(&String::from_utf8_lossy(&tag.name)),
            Token::String(text) => r.text(&String::from_utf8_lossy(&text)),
            _ => {}
        }
    }
    r.finish()
}

struct Frame {
    name: String,
    open: String,
    close: String,
    /// Next item number for `<ol>`.
    counter: Option<u32>,
}

#[derive(Default)]
struct Renderer {
    blocks: Vec<Block>,
    markup: String,
    stack: Vec<Frame>,
    /// Inside `<script>`, `<style>` and the like.
    hidden: usize,
    /// Inside `<pre>`: keep white space.
    pre: usize,
}

impl Renderer {
    fn start(&mut self, name: &str, attr: &dyn Fn(&str) -> Option<String>, self_closing: bool) {
        match name {
            "br" => return self.markup.push('\n'),
            "hr" => {
                self.line_break();
                self.markup.push_str("──────────\n");
                return;
            }
            "img" => return self.image(attr("src").as_deref().unwrap_or("")),
            "script" | "style" | "head" | "title" | "template" => {
                if !self_closing {
                    self.hidden += 1;
                    self.push_frame(name, String::new(), String::new());
                }
                return;
            }
            _ => {}
        }
        if self_closing || is_void(name) {
            return;
        }

        let mut open = String::new();
        let mut close = String::new();
        let mut wrap = |tag: &str, attrs: &str| {
            open.push_str(&format!("<{tag}{attrs}>"));
            close.insert_str(0, &format!("</{tag}>"));
        };
        match name {
            "b" | "strong" => wrap("b", ""),
            "i" | "em" | "cite" | "var" => wrap("i", ""),
            "u" | "ins" => wrap("u", ""),
            "s" | "strike" | "del" => wrap("s", ""),
            "code" | "tt" | "kbd" | "samp" => wrap("tt", ""),
            "sub" => wrap("sub", ""),
            "sup" => wrap("sup", ""),
            "small" => wrap("small", ""),
            "big" => wrap("big", ""),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.line_break();
                let size = match name {
                    "h1" => "x-large",
                    "h2" => "large",
                    _ => "medium",
                };
                wrap("span", &format!(" size=\"{size}\" weight=\"bold\""));
            }
            "pre" => {
                self.line_break();
                self.pre += 1;
                wrap("tt", "");
            }
            "a" => {
                if let Some(href) = attr("href").filter(|h| is_safe_link(h)) {
                    wrap("a", &format!(" href=\"{}\"", escape(&href)));
                }
            }
            "p" | "div" | "ul" | "ol" | "table" | "tr" | "blockquote" | "center" | "dl" | "dt"
            | "dd" => self.line_break(),
            "li" => {
                self.line_break();
                let number = self
                    .stack
                    .iter_mut()
                    .rev()
                    .find(|f| f.name == "ol" || f.name == "ul")
                    .and_then(|f| f.counter.as_mut().map(|c| std::mem::replace(c, *c + 1)));
                let indent = "  ".repeat(self.list_depth().clamp(1, 8) - 1);
                match number {
                    Some(n) => self.markup.push_str(&format!("{indent}{n}. ")),
                    None => self.markup.push_str(&format!("{indent}• ")),
                }
            }
            "td" | "th" => {
                if !self.markup.ends_with('\n') && !self.markup.is_empty() {
                    self.markup.push('\t');
                }
                if name == "th" {
                    wrap("b", "");
                }
            }
            _ => {}
        }
        // Styles from Qt's rich text editor and `<font>`.
        let mut span = String::new();
        if let Some(style) = attr("style") {
            span.push_str(&style_attributes(&style));
        }
        if name == "font"
            && let Some(color) = attr("color").filter(|c| is_color(c))
        {
            span.push_str(&format!(" foreground=\"{color}\""));
        }
        if !span.is_empty() {
            wrap("span", &span);
        }
        if self.stack.len() >= MAX_DEPTH {
            open.clear();
            close.clear();
        }
        self.markup.push_str(&open);
        self.push_frame(name, open, close);
        if name == "ol"
            && let Some(frame) = self.stack.last_mut()
        {
            frame.counter = Some(attr("start").and_then(|s| s.parse().ok()).unwrap_or(1));
        }
    }

    fn push_frame(&mut self, name: &str, open: String, close: String) {
        self.stack.push(Frame {
            name: name.to_string(),
            open,
            close,
            counter: None,
        });
    }

    fn end(&mut self, name: &str) {
        let Some(pos) = self.stack.iter().rposition(|f| f.name == name) else {
            if name == "br" {
                self.markup.push('\n');
            }
            return;
        };
        // Closes everything opened after the matching tag, as browsers do.
        for frame in self.stack.drain(pos..).rev().collect::<Vec<_>>() {
            self.markup.push_str(&frame.close);
            match frame.name.as_str() {
                "script" | "style" | "head" | "title" | "template" => {
                    self.hidden = self.hidden.saturating_sub(1);
                }
                "pre" => self.pre = self.pre.saturating_sub(1),
                _ => {}
            }
            if is_block(&frame.name) {
                self.line_break();
            }
        }
    }

    fn text(&mut self, text: &str) {
        if self.hidden > 0 {
            return;
        }
        if self.pre > 0 {
            self.markup.push_str(&escape(text));
            return;
        }
        let mut collapsed = String::with_capacity(text.len());
        let mut space = self.markup.is_empty()
            || self.markup.ends_with(['\n', ' ', '\t'])
            || self.markup.ends_with("• ")
            || self.markup.ends_with(". ");
        for c in text.chars() {
            if c.is_whitespace() && c != '\u{a0}' {
                if !space {
                    collapsed.push(' ');
                    space = true;
                }
            } else {
                collapsed.push(c);
                space = false;
            }
        }
        self.markup.push_str(&escape(&collapsed));
    }

    fn image(&mut self, src: &str) {
        if let Some(bytes) = decode_data_image(src) {
            self.flush();
            self.blocks.push(Block::Image(bytes));
        } else if is_safe_link(src) && src.starts_with("http") {
            // Like the official client, remote images are never loaded.
            self.markup
                .push_str(&format!("<a href=\"{}\">[image]</a>", escape(src)));
        } else {
            self.markup.push_str("[image]");
        }
    }

    fn line_break(&mut self) {
        if !self.markup.is_empty() && !visible_text(&self.markup).ends_with('\n') {
            self.markup.push('\n');
        }
    }

    fn list_depth(&self) -> usize {
        self.stack
            .iter()
            .filter(|f| f.name == "ul" || f.name == "ol")
            .count()
    }

    /// Ends the current markup block, keeping open formatting for the next.
    fn flush(&mut self) {
        let closes: String = self.stack.iter().rev().map(|f| f.close.as_str()).collect();
        let opens: String = self.stack.iter().map(|f| f.open.as_str()).collect();
        let markup = std::mem::take(&mut self.markup) + &closes;
        self.push_markup(markup);
        self.markup = opens;
    }

    fn push_markup(&mut self, markup: String) {
        let trimmed = trim_markup(&markup);
        if !visible_text(&trimmed).trim().is_empty() {
            self.blocks.push(Block::Markup(trimmed));
        }
    }

    fn finish(mut self) -> Vec<Block> {
        let closes: String = self.stack.iter().rev().map(|f| f.close.as_str()).collect();
        let markup = std::mem::take(&mut self.markup) + &closes;
        self.push_markup(markup);
        self.blocks
    }
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area" | "base" | "col" | "embed" | "input" | "link" | "meta" | "param" | "source" | "wbr"
    )
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "ul"
            | "ol"
            | "li"
            | "table"
            | "tr"
            | "blockquote"
            | "center"
            | "pre"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "dl"
            | "dt"
            | "dd"
    )
}

/// The text of markup without its tags, enough to see where lines end.
fn visible_text(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut in_tag = false;
    for c in markup.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Removes line breaks at the very start and end of a block.
fn trim_markup(markup: &str) -> String {
    let start = markup.len() - markup.trim_start_matches('\n').len();
    let mut s = markup[start..].to_string();
    // Trailing breaks may sit before closing tags: "text\n</b>".
    loop {
        let before = s.len();
        if s.ends_with('\n') {
            s.pop();
        } else if let Some(pos) = s.rfind("\n<") {
            let tail = &s[pos + 1..];
            if tail.starts_with("</") && !visible_text(tail).contains(|c: char| !c.is_whitespace())
            {
                s.remove(pos);
            }
        }
        if s.len() == before {
            break;
        }
    }
    s
}

/// Maps the CSS that Qt's rich text editor writes to Pango span attributes.
fn style_attributes(style: &str) -> String {
    let mut out = String::new();
    for declaration in style.split(';') {
        let Some((property, value)) = declaration.split_once(':') else {
            continue;
        };
        let value = value.trim().to_ascii_lowercase();
        match property.trim().to_ascii_lowercase().as_str() {
            "font-weight" => {
                if value == "bold" || value.parse::<u32>().is_ok_and(|w| w >= 600) {
                    out.push_str(" weight=\"bold\"");
                }
            }
            "font-style" if value == "italic" || value == "oblique" => {
                out.push_str(" style=\"italic\"");
            }
            "text-decoration" => {
                if value.contains("underline") {
                    out.push_str(" underline=\"single\"");
                }
                if value.contains("line-through") {
                    out.push_str(" strikethrough=\"true\"");
                }
            }
            "color" if is_color(&value) => out.push_str(&format!(" foreground=\"{value}\"")),
            _ => {}
        }
    }
    out
}

fn is_color(value: &str) -> bool {
    match value.strip_prefix('#') {
        Some(hex) => matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit()),
        None => {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "black"
                    | "white"
                    | "red"
                    | "green"
                    | "blue"
                    | "yellow"
                    | "orange"
                    | "purple"
                    | "pink"
                    | "brown"
                    | "gray"
                    | "grey"
                    | "cyan"
                    | "magenta"
                    | "lime"
                    | "navy"
                    | "teal"
                    | "maroon"
                    | "olive"
                    | "silver"
            )
        }
    }
}

fn is_safe_link(href: &str) -> bool {
    let lower = href.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:", "mumble://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

/// Decodes `data:image/{png,jpeg,gif};base64,…`.
pub(crate) fn decode_data_image(src: &str) -> Option<Vec<u8>> {
    let rest = src.trim().strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mut parts = meta.split(';').map(str::trim);
    let mime = parts.next()?.to_ascii_lowercase();
    if !matches!(
        mime.as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/gif"
    ) || !parts.any(|p| p.eq_ignore_ascii_case("base64"))
        || data.len() > MAX_IMAGE_SOURCE
    {
        return None;
    }
    let compact: Vec<u8> = percent_decode(data)
        .into_iter()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(compact)
        .ok()
}

/// Decodes `%XX` escapes; the official client percent-encodes the base64 of
/// the images it sends. Anything else is kept as it is.
fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    out
}

/// Removes the `<a>` tags that [`render`] writes. GTK labels understand
/// them, but Pango's own markup parser does not.
pub fn without_links(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(start) = rest.find("<a href=\"") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        match after.find("\">") {
            Some(end) => rest = &after[end + 2..],
            None => {
                out.push_str(after);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out.replace("</a>", "")
}

/// Escapes text for Pango markup and HTML alike.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Turns typed text into message HTML: special characters are escaped,
/// web addresses become links, line breaks are kept, and `**bold**`,
/// `*italic*`, `~~strikethrough~~` and `` `code` `` are formatted.
pub fn compose(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push_str("<br/>");
        }
        // Code spans are taken literally; an unpaired backtick stays as is.
        let parts: Vec<&str> = line.split('`').collect();
        for (j, part) in parts.iter().enumerate() {
            if j % 2 == 1 && j + 1 < parts.len() {
                out.push_str("<code>");
                out.push_str(&escape(part));
                out.push_str("</code>");
            } else {
                if j % 2 == 1 {
                    out.push('`');
                }
                out.push_str(&format_inline(part));
            }
        }
    }
    out
}

/// Links and emphasis for text outside code spans.
fn format_inline(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = find_url(rest) {
        out.push_str(&emphasis(&escape(&rest[..start])));
        let len = url_len(&rest[start..]);
        let url = &rest[start..start + len];
        out.push_str(&format!("<a href=\"{}\">{}</a>", escape(url), escape(url)));
        rest = &rest[start + len..];
    }
    out.push_str(&emphasis(&escape(rest)));
    out
}

fn find_url(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    ["https://", "http://"]
        .iter()
        .filter_map(|scheme| lower.find(scheme))
        .filter(|&i| i == 0 || !text[..i].ends_with(|c: char| c.is_alphanumeric()))
        .min()
}

fn url_len(text: &str) -> usize {
    let end = text
        .find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"')
        .unwrap_or(text.len());
    // Punctuation after an address usually ends the sentence.
    text[..end]
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\''])
        .len()
}

/// Applies the emphasis markers to escaped text.
fn emphasis(escaped: &str) -> String {
    let s = pairs(escaped, "**", "b");
    let s = pairs(&s, "~~", "s");
    pairs(&s, "*", "i")
}

/// Replaces `marker text marker` with `<tag>text</tag>` when the text is not
/// empty and does not start or end with a space.
fn pairs(text: &str, marker: &str, tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(marker) {
        let after = &rest[open + marker.len()..];
        let close = after.find(marker).filter(|&c| {
            let inner = &after[..c];
            !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ')
        });
        match close {
            Some(close) => {
                out.push_str(&rest[..open]);
                out.push_str(&format!("<{tag}>{}</{tag}>", &after[..close]));
                rest = &after[close + marker.len()..];
            }
            None => {
                out.push_str(&rest[..open + marker.len()]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markup(html: &str) -> String {
        match render(html).as_slice() {
            [Block::Markup(m)] => m.clone(),
            other => panic!("expected one markup block, got {other:?}"),
        }
    }

    #[test]
    fn formatting_maps_to_pango() {
        assert_eq!(markup("<b>bold</b> <i>it</i>"), "<b>bold</b> <i>it</i>");
        assert_eq!(markup("<strong>a</strong><em>b</em>"), "<b>a</b><i>b</i>");
        assert_eq!(markup("<code>x &lt; y</code>"), "<tt>x &lt; y</tt>");
        assert_eq!(
            markup("<span style=\" font-weight:600; color:#ff0000;\">red</span>"),
            "<span weight=\"bold\" foreground=\"#ff0000\">red</span>"
        );
        assert_eq!(
            markup("<font color=\"blue\">c</font>"),
            "<span foreground=\"blue\">c</span>"
        );
    }

    #[test]
    fn text_is_escaped_and_whitespace_collapsed() {
        assert_eq!(markup("a  &amp;\n  b &lt;c&gt;"), "a &amp; b &lt;c&gt;");
        assert_eq!(markup("<pre>a  b\n c</pre>"), "<tt>a  b\n c</tt>");
        assert_eq!(markup("x<br>y<br/>z"), "x\ny\nz");
    }

    #[test]
    fn blocks_and_lists_break_lines() {
        assert_eq!(markup("<p>one</p><p>two</p>"), "one\ntwo");
        assert_eq!(markup("<ul><li>a</li><li>b</li></ul>"), "• a\n• b");
        assert_eq!(markup("<ol><li>a</li><li>b</li></ol>"), "1. a\n2. b");
        assert_eq!(
            markup("<h1>Title</h1>text"),
            "<span size=\"x-large\" weight=\"bold\">Title</span>\ntext"
        );
    }

    #[test]
    fn only_safe_links_are_kept() {
        assert_eq!(
            markup("<a href=\"https://x.org/?a=1&amp;b=2\">x</a>"),
            "<a href=\"https://x.org/?a=1&amp;b=2\">x</a>"
        );
        assert_eq!(markup("<a href=\"javascript:alert(1)\">x</a>"), "x");
        assert_eq!(markup("<a href=\"file:///etc/passwd\">x</a>"), "x");
    }

    #[test]
    fn hostile_markup_cannot_escape() {
        assert_eq!(markup("<span style='color:red\" font=\"99'>x</span>"), "x");
        assert_eq!(
            markup("<a href='https://a\"><big>x</big>'>y</a>"),
            "<a href=\"https://a&quot;&gt;&lt;big&gt;x&lt;/big&gt;\">y</a>"
        );
        assert_eq!(markup("<script>alert(1)</script>ok"), "ok");
        assert_eq!(markup("<style>b{}</style><unknown>ok</unknown>"), "ok");
        // Misnested tags are closed properly.
        assert_eq!(markup("<b><i>x</b>y</i>"), "<b><i>x</i></b>y");
        // Unclosed tags are closed at the end.
        assert_eq!(markup("<b>x"), "<b>x</b>");
    }

    #[test]
    fn nesting_depth_is_limited() {
        let html = "<big>".repeat(10_000) + "x";
        let m = markup(&html);
        assert_eq!(m.matches("<big>").count(), MAX_DEPTH);
        assert_eq!(m.matches("</big>").count(), MAX_DEPTH);
        assert!(gtk::pango::parse_markup(&m, '\0').is_ok());
        let lists = "<ul><li>".repeat(100) + "deep";
        assert!(markup(&lists).ends_with("              • deep"));
    }

    #[test]
    fn embedded_images_become_blocks() {
        // A 1×1 PNG.
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let html = format!("<b>look:</b><br/><img src=\"data:image/png;base64,{png}\"/>nice");
        let blocks = render(&html);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], Block::Markup("<b>look:</b>".into()));
        assert!(matches!(&blocks[1], Block::Image(b) if b.starts_with(b"\x89PNG")));
        assert_eq!(blocks[2], Block::Markup("nice".into()));
    }

    #[test]
    fn formatting_continues_after_an_image() {
        let html = "<b>a<img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\">b</b>";
        let blocks = render(html);
        assert_eq!(blocks[0], Block::Markup("<b>a</b>".into()));
        assert_eq!(blocks[2], Block::Markup("<b>b</b>".into()));
    }

    /// Like `Log::imageToImg` in the official client: base64 in lines of 72,
    /// each line percent-encoded.
    fn official_client_img(mime: &str, bytes: &[u8]) -> String {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let lines: Vec<String> = b64
            .as_bytes()
            .chunks(72)
            .map(|line| {
                line.iter()
                    .map(|&c| match c {
                        b'+' => "%2B".to_string(),
                        b'/' => "%2F".to_string(),
                        b'=' => "%3D".to_string(),
                        c => (c as char).to_string(),
                    })
                    .collect()
            })
            .collect();
        format!(
            "<img src=\"data:image/{mime};base64,{}\" />",
            lines.join("\n")
        )
    }

    #[test]
    fn images_from_the_official_client_are_decoded() {
        // Enough bytes for several lines, with '+', '/' and '=' in the base64.
        let bytes: Vec<u8> = (0..200u32)
            .map(|i| (i * 251 % 256) as u8)
            .chain([0xfb, 0xff])
            .collect();
        let html = official_client_img("JPEG", &bytes);
        assert!(html.contains("%2B") && html.contains("%2F") && html.contains("%3D"));
        assert_eq!(render(&html), vec![Block::Image(bytes)]);
    }

    #[test]
    fn remote_and_unknown_images_are_not_loaded() {
        assert_eq!(
            markup("<img src=\"https://tracker.example/x.png\">"),
            "<a href=\"https://tracker.example/x.png\">[image]</a>"
        );
        assert_eq!(
            markup("<img src=\"data:image/svg+xml;base64,PHN2Zz4=\">"),
            "[image]"
        );
        assert_eq!(markup("<img src=\"data:image/png;base64,!!!\">"), "[image]");
    }

    #[test]
    fn compose_escapes_and_formats() {
        assert_eq!(compose("a < b & c"), "a &lt; b &amp; c");
        assert_eq!(compose("**bold** and *it*"), "<b>bold</b> and <i>it</i>");
        assert_eq!(compose("~~old~~ new"), "<s>old</s> new");
        assert_eq!(compose("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(compose("one\ntwo"), "one<br/>two");
        assert_eq!(
            compose("run `a *b* <c>` now"),
            "run <code>a *b* &lt;c&gt;</code> now"
        );
        assert_eq!(compose("odd ` tick"), "odd ` tick");
    }

    #[test]
    fn compose_links_addresses() {
        assert_eq!(
            compose("see https://example.org/a_b?x=1&y=2."),
            "see <a href=\"https://example.org/a_b?x=1&amp;y=2\">https://example.org/a_b?x=1&amp;y=2</a>."
        );
        assert_eq!(
            compose("*https://x.org/*"),
            "*<a href=\"https://x.org/*\">https://x.org/*</a>"
        );
    }

    #[test]
    fn markup_with_links_is_valid_pango() {
        let html = "<b>psst</b> <a href=\"https://x.org/?a=1&amp;b=\">plan</a> <i>ok</i>";
        let markup = markup(html);
        assert_eq!(without_links(&markup), "<b>psst</b> plan <i>ok</i>");
        assert!(gtk::pango::parse_markup(&without_links(&markup), '\0').is_ok());
    }

    #[test]
    fn composed_html_renders_back() {
        let html = compose("**hi** <there> https://x.org");
        assert_eq!(
            markup(&html),
            "<b>hi</b> &lt;there&gt; <a href=\"https://x.org\">https://x.org</a>"
        );
    }
}
