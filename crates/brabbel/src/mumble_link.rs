//! `mumble://` links (ADR 0017): which server to connect to and which
//! channel to join.
//!
//! The format is the official client's:
//! `mumble://[user[:password]@]host[:port]/[channel/path]?version=…&title=…`.

use std::collections::BTreeMap;

use brabbel_session::Channel;
use gtk::glib::{self, UriFlags};

/// Mumble's default port.
pub const DEFAULT_PORT: u16 = 64738;

/// A parsed `mumble://` link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MumbleLink {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Channel names below the root, outermost first; empty for the root.
    pub channel: Vec<String>,
    /// The server's name, from `?title=`.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a valid link")]
    Invalid,
    #[error("not a mumble:// link")]
    WrongScheme,
    #[error("the link has no server address")]
    NoHost,
}

/// Whether `uri` uses the `mumble` scheme.
pub fn is_mumble_link(uri: &str) -> bool {
    uri.trim()
        .get(..9)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("mumble://"))
}

/// A `mumble://` link to a channel, given its path below the root.
pub fn channel_link(host: &str, port: u16, path: &[&str]) -> String {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let mut link = format!("mumble://{host}:{port}/");
    for (i, segment) in path.iter().enumerate() {
        if i > 0 {
            link.push('/');
        }
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                link.push(char::from(byte));
            } else {
                link.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    link
}

/// Parses a `mumble://` link.
pub fn parse(uri: &str) -> Result<MumbleLink, LinkError> {
    // The path stays encoded so that an escaped slash inside a channel name
    // does not split it.
    let parsed = glib::Uri::parse(
        uri.trim(),
        UriFlags::HAS_PASSWORD | UriFlags::ENCODED_PATH | UriFlags::ENCODED_QUERY,
    )
    .map_err(|_| LinkError::Invalid)?;
    if !parsed.scheme().eq_ignore_ascii_case("mumble") {
        return Err(LinkError::WrongScheme);
    }
    let host = parsed
        .host()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .ok_or(LinkError::NoHost)?;
    let port = match parsed.port() {
        -1 => DEFAULT_PORT,
        port => u16::try_from(port)
            .ok()
            .filter(|&p| p != 0)
            .ok_or(LinkError::Invalid)?,
    };
    let channel = parsed
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| unescape(segment).ok_or(LinkError::Invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let title = parsed.query().and_then(|query| {
        query
            .split('&')
            .filter_map(|param| param.split_once('='))
            .find(|(key, _)| *key == "title")
            .and_then(|(_, value)| unescape(value))
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    });
    let non_empty = |s: Option<glib::GString>| s.map(|s| s.to_string()).filter(|s| !s.is_empty());
    Ok(MumbleLink {
        host,
        port,
        username: non_empty(parsed.user()),
        password: non_empty(parsed.password()),
        channel,
        title,
    })
}

/// The channel at `path` below the root. Names match exactly; a name that
/// matches no channel exactly may match one case-insensitively, for links
/// typed by hand.
pub fn find_channel(channels: &BTreeMap<u32, Channel>, path: &[String]) -> Option<u32> {
    let mut current = channels.values().find(|c| c.parent.is_none())?.id;
    for name in path {
        let mut children = channels.values().filter(|c| c.parent == Some(current));
        let child = children
            .clone()
            .find(|c| c.name == *name)
            .or_else(|| children.find(|c| c.name.to_lowercase() == name.to_lowercase()))?;
        current = child.id;
    }
    Some(current)
}

fn unescape(s: &str) -> Option<String> {
    glib::Uri::unescape_string(s, None::<&str>).map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(host: &str, port: u16, channel: &[&str]) -> MumbleLink {
        MumbleLink {
            host: host.into(),
            port,
            username: None,
            password: None,
            channel: channel.iter().map(|s| s.to_string()).collect(),
            title: None,
        }
    }

    fn channels(list: &[(u32, Option<u32>, &str)]) -> BTreeMap<u32, Channel> {
        list.iter()
            .map(|&(id, parent, name)| {
                let channel = Channel {
                    id,
                    parent,
                    name: name.into(),
                    ..Default::default()
                };
                (id, channel)
            })
            .collect()
    }

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn finds_channels_by_path() {
        let tree = channels(&[
            (0, None, "Root"),
            (1, Some(0), "Games"),
            (2, Some(1), "Among Us"),
            (3, Some(0), "Among Us"),
        ]);
        assert_eq!(find_channel(&tree, &[]), Some(0));
        assert_eq!(find_channel(&tree, &path(&["Games", "Among Us"])), Some(2));
        assert_eq!(find_channel(&tree, &path(&["Among Us"])), Some(3));
        assert_eq!(find_channel(&tree, &path(&["Games", "Missing"])), None);
        assert_eq!(find_channel(&BTreeMap::new(), &[]), None);
    }

    #[test]
    fn exact_names_win_over_case_insensitive_ones() {
        let tree = channels(&[(0, None, "Root"), (1, Some(0), "afk"), (2, Some(0), "AFK")]);
        assert_eq!(find_channel(&tree, &path(&["AFK"])), Some(2));
        assert_eq!(find_channel(&tree, &path(&["afk"])), Some(1));
        assert_eq!(find_channel(&tree, &path(&["Afk"])), Some(1));
    }

    #[test]
    fn host_only_uses_the_default_port_and_the_root() {
        assert_eq!(
            parse("mumble://example.org"),
            Ok(link("example.org", 64738, &[]))
        );
        assert_eq!(
            parse("mumble://example.org/"),
            Ok(link("example.org", 64738, &[]))
        );
    }

    #[test]
    fn port_and_channel_path() {
        assert_eq!(
            parse("mumble://example.org:1234/Games/Among%20Us"),
            Ok(link("example.org", 1234, &["Games", "Among Us"]))
        );
    }

    #[test]
    fn escaped_slash_stays_inside_a_channel_name() {
        assert_eq!(
            parse("mumble://h/a%2Fb/c"),
            Ok(link("h", 64738, &["a/b", "c"]))
        );
    }

    #[test]
    fn utf8_channel_names() {
        assert_eq!(
            parse("mumble://h:64738/socializing/k%C3%BCche"),
            Ok(link("h", 64738, &["socializing", "küche"]))
        );
    }

    #[test]
    fn user_password_and_title() {
        let parsed = parse("mumble://alice:s%3Acret@h/?version=1.2.0&title=Our%20Server").unwrap();
        assert_eq!(parsed.username.as_deref(), Some("alice"));
        assert_eq!(parsed.password.as_deref(), Some("s:cret"));
        assert_eq!(parsed.title.as_deref(), Some("Our Server"));
        assert!(parsed.channel.is_empty());
    }

    #[test]
    fn user_without_password() {
        let parsed = parse("mumble://bob@h").unwrap();
        assert_eq!(parsed.username.as_deref(), Some("bob"));
        assert_eq!(parsed.password, None);
    }

    #[test]
    fn ipv6_host() {
        assert_eq!(parse("mumble://[::1]:64739/"), Ok(link("::1", 64739, &[])));
    }

    #[test]
    fn scheme_is_case_insensitive() {
        assert_eq!(parse("MUMBLE://h"), Ok(link("h", 64738, &[])));
        assert!(is_mumble_link("Mumble://h"));
        assert!(!is_mumble_link("https://h"));
        assert!(!is_mumble_link("mumble:"));
    }

    #[test]
    fn rejects_other_and_broken_links() {
        assert_eq!(parse("https://h/"), Err(LinkError::WrongScheme));
        assert_eq!(parse("mumble:///channel"), Err(LinkError::NoHost));
        assert_eq!(parse("mumble://h:99999/"), Err(LinkError::Invalid));
        assert_eq!(parse("not a link"), Err(LinkError::Invalid));
    }

    #[test]
    fn round_trips_the_copy_link_format() {
        let copied = channel_link("::1", 64738, &["a b/c?", "küche"]);
        assert_eq!(parse(&copied), Ok(link("::1", 64738, &["a b/c?", "küche"])));
    }

    #[test]
    fn channel_links_are_encoded() {
        assert_eq!(
            channel_link("h", 64738, &["socializing", "küche"]),
            "mumble://h:64738/socializing/k%C3%BCche"
        );
        assert_eq!(
            channel_link("h", 1, &["a b/c?"]),
            "mumble://h:1/a%20b%2Fc%3F"
        );
        assert_eq!(channel_link("::1", 64738, &[]), "mumble://[::1]:64738/");
    }
}
