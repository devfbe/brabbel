//! What to notify about, and the texts and ids of desktop notifications.

use brabbel_session::{SessionError, TextTarget};

use crate::store::NotificationSettings;

const MAX_BODY_CHARS: usize = 200;
/// Input kept after image replacement; a notification shows 200 characters.
const MAX_HTML_BYTES: usize = 8 * 1024;
const PICTURE: &str = "[picture]";

/// What a notification is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Private,
    Mention,
    Channel,
    Join,
    Leave,
    /// A kick, a ban or a reconnect that was given up.
    SessionEnded,
}

/// Someone else entering or leaving the own channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Joined,
    Left,
}

/// What a user's move from `old` to `new` means for the own channel; `old`
/// is `None` for a user who just connected and `new` for one who is gone.
pub fn presence_change(old: Option<u32>, new: Option<u32>, own: Option<u32>) -> Option<Presence> {
    let own = Some(own?);
    match (old == own, new == own) {
        (false, true) => Some(Presence::Joined),
        (true, false) => Some(Presence::Left),
        _ => None,
    }
}

/// Whether `kind` is to be notified with these settings, given whether the
/// window is the active one.
pub fn should_notify(
    settings: &NotificationSettings,
    window_active: bool,
    kind: NotifyKind,
) -> bool {
    let enabled = match kind {
        NotifyKind::SessionEnded => return true,
        NotifyKind::Private => settings.private_messages,
        NotifyKind::Mention => settings.mentions,
        NotifyKind::Channel => settings.channel_messages,
        NotifyKind::Join => settings.joins,
        NotifyKind::Leave => settings.leaves,
    };
    enabled && !(settings.only_unfocused && window_active)
}

/// Whether a received message is to be notified. A channel message that
/// mentions the user also notifies when only channel messages are on.
pub fn notifies_message(
    settings: &NotificationSettings,
    window_active: bool,
    private: bool,
    mentioned: bool,
) -> bool {
    if private {
        return should_notify(settings, window_active, NotifyKind::Private);
    }
    (mentioned && should_notify(settings, window_active, NotifyKind::Mention))
        || should_notify(settings, window_active, NotifyKind::Channel)
}

/// The notification id of a conversation, so a new message replaces the
/// last one.
pub fn conversation_id(target: TextTarget) -> String {
    match target {
        TextTarget::Channel(id) => format!("conv-ch-{id}"),
        TextTarget::User(session) => format!("conv-user-{session}"),
    }
}

/// The `app.open-conversation` parameter for a conversation.
pub fn target_param(target: TextTarget) -> String {
    match target {
        TextTarget::Channel(id) => format!("ch:{id}"),
        TextTarget::User(session) => format!("user:{session}"),
    }
}

/// The conversation of an `app.open-conversation` parameter.
pub fn parse_target(param: &str) -> Option<TextTarget> {
    if let Some(id) = param.strip_prefix("ch:") {
        return id.parse().ok().map(TextTarget::Channel);
    }
    param
        .strip_prefix("user:")?
        .parse()
        .ok()
        .map(TextTarget::User)
}

/// The notification body for a session that ended for good with `err`:
/// kicks, bans and reconnects given up; `None` for anything else.
pub fn session_end_text(err: &SessionError, reconnecting: bool) -> Option<String> {
    match err {
        SessionError::Kicked { by, reason, ban } => {
            let mut text = String::from(if *ban { "Banned" } else { "Kicked" });
            if let Some(by) = by {
                text.push_str(" by ");
                text.push_str(by);
            }
            let reason = reason.as_deref().map(notification_body).unwrap_or_default();
            if !reason.is_empty() {
                text.push_str(": ");
                text.push_str(&reason);
            }
            Some(text)
        }
        _ if reconnecting => Some(format!("Stopped reconnecting: {err}")),
        _ => None,
    }
}

/// A plain-text body as freedesktop notification servers take it: those
/// advertising `body-markup` would render tags, so `&`, `<` and `>` are
/// escaped, and nothing else. Escape after shortening, so no entity is cut
/// in half.
pub fn body_for_server(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Whether bodies are escaped, given whether GLib uses its freedesktop
/// backend; `None` while that is not known yet. Escaping garbles text at
/// worst, while a body taken as markup could render tags.
pub fn escapes_bodies(freedesktop: Option<bool>) -> bool {
    freedesktop.unwrap_or(true)
}

/// Whether GLib sends notifications through its freedesktop backend, the
/// only one whose servers may read the body as markup. Mirrors GLib's
/// choice: the backend named in `GNOTIFICATION_BACKEND` if it is usable,
/// then the portal, then the GTK backend if `org.gtk.Notifications` has an
/// owner, and freedesktop last.
pub fn uses_freedesktop_backend(forced: Option<&str>, portal: bool, gtk_server: bool) -> bool {
    match forced {
        Some("freedesktop") => return true,
        Some("portal") if portal => return false,
        Some("gtk") if gtk_server => return false,
        _ => {}
    }
    !portal && !gtk_server
}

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
    use super::{
        NotifyKind, Presence, body_for_server, conversation_id, escapes_bodies, mentions,
        notification_body, notifies_message, parse_target, presence_change, session_end_text,
        should_notify, target_param, uses_freedesktop_backend,
    };
    use crate::store::NotificationSettings;
    use brabbel_session::{SessionError, TextTarget};

    #[test]
    fn server_bodies_are_escaped() {
        let text = notification_body("&lt;a href=\"http://evil\"&gt;x&lt;/a&gt; &amp; more");
        assert_eq!(text, "<a href=\"http://evil\">x</a> & more");
        assert_eq!(
            body_for_server(&text),
            "&lt;a href=\"http://evil\"&gt;x&lt;/a&gt; &amp; more"
        );
        assert_eq!(body_for_server("don't say \"hi\""), "don't say \"hi\"");
    }

    #[test]
    fn freedesktop_backend_follows_glib_order() {
        // Nothing else there: the freedesktop fallback.
        assert!(uses_freedesktop_backend(None, false, false));
        // The portal comes first, then GNOME Shell's org.gtk.Notifications.
        assert!(!uses_freedesktop_backend(None, true, false));
        assert!(!uses_freedesktop_backend(None, false, true));
        assert!(!uses_freedesktop_backend(None, true, true));
        // GNOTIFICATION_BACKEND wins if the backend it names is usable.
        assert!(uses_freedesktop_backend(Some("freedesktop"), true, true));
        assert!(!uses_freedesktop_backend(Some("gtk"), false, true));
        assert!(uses_freedesktop_backend(Some("gtk"), false, false));
        assert!(!uses_freedesktop_backend(Some("portal"), true, false));
        assert!(!uses_freedesktop_backend(Some("portal"), false, true));
        assert!(uses_freedesktop_backend(Some("unknown"), false, false));
    }

    #[test]
    fn bodies_are_escaped_until_the_backend_is_known() {
        assert!(escapes_bodies(None));
        assert!(escapes_bodies(Some(true)));
        assert!(!escapes_bodies(Some(false)));
    }

    #[test]
    fn channel_mentions_notify_through_either_switch() {
        let mut settings = NotificationSettings::default();
        assert!(notifies_message(&settings, false, false, true));
        assert!(!notifies_message(&settings, false, false, false));
        assert!(notifies_message(&settings, false, true, false));
        settings.mentions = false;
        assert!(!notifies_message(&settings, false, false, true));
        settings.channel_messages = true;
        assert!(notifies_message(&settings, false, false, true));
        assert!(notifies_message(&settings, false, false, false));
        assert!(!notifies_message(&settings, true, false, true));
    }

    #[test]
    fn targets_round_trip() {
        for target in [
            TextTarget::Channel(0),
            TextTarget::Channel(7),
            TextTarget::User(42),
        ] {
            assert_eq!(parse_target(&target_param(target)), Some(target));
        }
        assert_eq!(target_param(TextTarget::Channel(3)), "ch:3");
        assert_eq!(target_param(TextTarget::User(9)), "user:9");
        assert_eq!(conversation_id(TextTarget::Channel(3)), "conv-ch-3");
        assert_eq!(conversation_id(TextTarget::User(9)), "conv-user-9");
        for bad in ["", "ch:", "user:x", "chan:1", "ch:-1", "user:1 "] {
            assert_eq!(parse_target(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn presence_is_about_the_own_channel() {
        let own = Some(5);
        assert_eq!(presence_change(Some(1), own, own), Some(Presence::Joined));
        assert_eq!(presence_change(None, own, own), Some(Presence::Joined));
        assert_eq!(presence_change(own, Some(1), own), Some(Presence::Left));
        assert_eq!(presence_change(own, None, own), Some(Presence::Left));
        // Updates that do not move the user, and moves elsewhere.
        assert_eq!(presence_change(own, own, own), None);
        assert_eq!(presence_change(Some(1), Some(2), own), None);
        assert_eq!(presence_change(None, Some(1), own), None);
        assert_eq!(presence_change(Some(1), None, own), None);
        // The own channel is not known yet.
        assert_eq!(presence_change(Some(1), None, None), None);
        assert_eq!(presence_change(None, Some(1), None), None);
    }

    #[test]
    fn session_end_texts() {
        let kick = |by: Option<&str>, reason: Option<&str>, ban| SessionError::Kicked {
            by: by.map(Into::into),
            reason: reason.map(Into::into),
            ban,
        };
        assert_eq!(
            session_end_text(&kick(Some("Admin"), Some("<b>spam</b>"), false), false).as_deref(),
            Some("Kicked by Admin: spam")
        );
        assert_eq!(
            session_end_text(&kick(None, None, true), true).as_deref(),
            Some("Banned")
        );
        let lost = SessionError::Protocol("bad".into());
        assert_eq!(session_end_text(&lost, false), None);
        assert!(
            session_end_text(&lost, true).is_some_and(|t| t.starts_with("Stopped reconnecting"))
        );
    }

    #[test]
    fn defaults_notify_private_and_mentions_while_unfocused() {
        let settings = NotificationSettings::default();
        for kind in [NotifyKind::Private, NotifyKind::Mention] {
            assert!(should_notify(&settings, false, kind));
            assert!(!should_notify(&settings, true, kind));
        }
        for kind in [NotifyKind::Channel, NotifyKind::Join, NotifyKind::Leave] {
            assert!(!should_notify(&settings, false, kind));
            assert!(!should_notify(&settings, true, kind));
        }
    }

    #[test]
    fn session_end_always_notifies() {
        let mut settings = NotificationSettings {
            keep_running: false,
            private_messages: false,
            mentions: false,
            channel_messages: false,
            joins: false,
            leaves: false,
            only_unfocused: true,
            channel_sounds: false,
        };
        assert!(should_notify(&settings, true, NotifyKind::SessionEnded));
        assert!(should_notify(&settings, false, NotifyKind::SessionEnded));
        settings.only_unfocused = false;
        assert!(should_notify(&settings, true, NotifyKind::SessionEnded));
    }

    #[test]
    fn focused_window_notifies_when_not_only_unfocused() {
        let settings = NotificationSettings {
            channel_messages: true,
            joins: true,
            leaves: true,
            only_unfocused: false,
            ..NotificationSettings::default()
        };
        for kind in [
            NotifyKind::Private,
            NotifyKind::Mention,
            NotifyKind::Channel,
            NotifyKind::Join,
            NotifyKind::Leave,
        ] {
            assert!(should_notify(&settings, true, kind));
            assert!(should_notify(&settings, false, kind));
        }
    }

    #[test]
    fn switches_turn_kinds_off() {
        let settings = NotificationSettings {
            private_messages: false,
            mentions: false,
            ..NotificationSettings::default()
        };
        assert!(!should_notify(&settings, false, NotifyKind::Private));
        assert!(!should_notify(&settings, false, NotifyKind::Mention));
    }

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
