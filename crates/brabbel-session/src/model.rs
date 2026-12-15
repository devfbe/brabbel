//! The client's view of the server: channels and users, built from partial
//! `ChannelState` and `UserState` updates.

use std::collections::{BTreeMap, BTreeSet};

use brabbel_protocol::tcp;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    pub id: u32,
    /// `None` only for the root channel.
    pub parent: Option<u32>,
    pub name: String,
    pub description: String,
    /// SHA-1 of the description when the server withheld a long one.
    pub description_hash: Option<Vec<u8>>,
    pub position: i32,
    pub temporary: bool,
    pub max_users: u32,
    pub links: BTreeSet<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    pub session: u32,
    pub name: String,
    /// Registered user id, if the user is registered.
    pub user_id: Option<u32>,
    pub channel_id: u32,
    pub mute: bool,
    pub deaf: bool,
    pub suppress: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub priority_speaker: bool,
    pub recording: bool,
    pub comment: String,
    /// SHA-1 of the comment when the server withheld a long one.
    pub comment_hash: Option<Vec<u8>>,
    /// Certificate hash (lowercase hex as sent), if the user has a certificate.
    pub hash: Option<String>,
}

impl Channel {
    /// The server announced a description it has not sent yet.
    pub fn description_pending(&self) -> bool {
        self.description_hash.is_some() && self.description.is_empty()
    }
}

impl User {
    /// The server announced a comment it has not sent yet.
    pub fn comment_pending(&self) -> bool {
        self.comment_hash.is_some() && self.comment.is_empty()
    }

    /// Whether the server will forward audio from this user.
    pub fn can_speak(&self) -> bool {
        !(self.mute || self.suppress || self.self_mute)
    }
}

/// One row of the flattened channel tree, see [`ServerModel::tree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeEntry<'a> {
    Channel {
        channel: &'a Channel,
        depth: usize,
        user_count: usize,
    },
    User {
        user: &'a User,
        depth: usize,
    },
}

#[derive(Debug, Default, Clone)]
pub struct ServerModel {
    pub channels: BTreeMap<u32, Channel>,
    pub users: BTreeMap<u32, User>,
}

impl ServerModel {
    /// Applies a `ChannelState` and returns the updated channel, or `None` if
    /// the message carried no channel id.
    pub fn apply_channel_state(&mut self, msg: &tcp::ChannelState) -> Option<&Channel> {
        let id = msg.channel_id?;
        let channel = self.channels.entry(id).or_insert_with(|| Channel {
            id,
            ..Default::default()
        });
        if let Some(parent) = msg.parent {
            // The server never sends a channel as its own parent; guard anyway so
            // tree walks cannot loop.
            channel.parent = (parent != id).then_some(parent);
        }
        if let Some(name) = &msg.name {
            channel.name.clone_from(name);
        }
        if let Some(description) = &msg.description {
            channel.description.clone_from(description);
        }
        if let Some(hash) = &msg.description_hash {
            if channel.description_hash.as_deref() != Some(&hash[..]) {
                channel.description.clear();
            }
            channel.description_hash = Some(hash.to_vec());
        }
        if let Some(position) = msg.position {
            channel.position = position;
        }
        if let Some(temporary) = msg.temporary {
            channel.temporary = temporary;
        }
        if let Some(max_users) = msg.max_users {
            channel.max_users = max_users;
        }
        if !msg.links.is_empty() {
            channel.links = msg.links.iter().copied().collect();
        }
        channel.links.extend(msg.links_add.iter().copied());
        for removed in &msg.links_remove {
            channel.links.remove(removed);
        }
        self.channels.get(&id)
    }

    pub fn remove_channel(&mut self, id: u32) -> Option<Channel> {
        let removed = self.channels.remove(&id);
        for channel in self.channels.values_mut() {
            channel.links.remove(&id);
        }
        removed
    }

    /// Applies a `UserState` and returns the updated user, or `None` if the
    /// message carried no session id.
    pub fn apply_user_state(&mut self, msg: &tcp::UserState) -> Option<&User> {
        let session = msg.session?;
        let user = self.users.entry(session).or_insert_with(|| User {
            session,
            ..Default::default()
        });
        if let Some(name) = &msg.name {
            user.name.clone_from(name);
        }
        if let Some(user_id) = msg.user_id {
            // Upstream uses u32::MAX (-1) to signal "not registered".
            user.user_id = (user_id != u32::MAX).then_some(user_id);
        }
        if let Some(channel_id) = msg.channel_id {
            user.channel_id = channel_id;
        }
        macro_rules! copy_flags {
            ($($field:ident),*) => {
                $(if let Some(v) = msg.$field { user.$field = v; })*
            };
        }
        copy_flags!(
            mute,
            deaf,
            suppress,
            self_mute,
            self_deaf,
            priority_speaker,
            recording
        );
        if let Some(hash) = &msg.comment_hash {
            if user.comment_hash.as_deref() != Some(&hash[..]) {
                user.comment.clear();
            }
            user.comment_hash = Some(hash.to_vec());
        }
        if let Some(comment) = &msg.comment {
            user.comment.clone_from(comment);
        }
        if let Some(hash) = &msg.hash {
            user.hash = Some(hash.clone());
        }
        self.users.get(&session)
    }

    pub fn remove_user(&mut self, session: u32) -> Option<User> {
        self.users.remove(&session)
    }

    /// Users in a channel, sorted by name (case-insensitive).
    pub fn users_in(&self, channel_id: u32) -> Vec<&User> {
        let mut users: Vec<_> = self
            .users
            .values()
            .filter(|u| u.channel_id == channel_id)
            .collect();
        users.sort_by_key(|u| u.name.to_lowercase());
        users
    }

    /// Child channels, sorted by position and then name like upstream.
    pub fn children_of(&self, channel_id: u32) -> Vec<&Channel> {
        let mut children: Vec<_> = self
            .channels
            .values()
            .filter(|c| c.parent == Some(channel_id))
            .collect();
        children.sort_by(|a, b| channel_order(a, b));
        children
    }

    /// The channel tree from the root in display order: each channel is
    /// followed by its users and then its sub-channels. Channels the server
    /// placed in a parent cycle or outside the root's subtree are left out.
    ///
    /// Runs in O(n log n) without recursion, since the server controls the
    /// shape and size of the tree.
    pub fn tree(&self) -> Vec<TreeEntry<'_>> {
        let mut children: BTreeMap<u32, Vec<&Channel>> = BTreeMap::new();
        for channel in self.channels.values() {
            if let Some(parent) = channel.parent {
                children.entry(parent).or_default().push(channel);
            }
        }
        for list in children.values_mut() {
            list.sort_by(|a, b| channel_order(a, b));
        }
        let mut users: BTreeMap<u32, Vec<&User>> = BTreeMap::new();
        for user in self.users.values() {
            users.entry(user.channel_id).or_default().push(user);
        }
        for list in users.values_mut() {
            list.sort_by_key(|u| u.name.to_lowercase());
        }

        let mut entries = Vec::new();
        let mut visited = BTreeSet::new();
        let mut stack = vec![(0u32, 0usize)];
        while let Some((id, depth)) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            let Some(channel) = self.channels.get(&id) else {
                continue;
            };
            let channel_users = users.remove(&id).unwrap_or_default();
            entries.push(TreeEntry::Channel {
                channel,
                depth,
                user_count: channel_users.len(),
            });
            entries.extend(channel_users.into_iter().map(|user| TreeEntry::User {
                user,
                depth: depth + 1,
            }));
            if let Some(kids) = children.get(&id) {
                stack.extend(kids.iter().rev().map(|c| (c.id, depth + 1)));
            }
        }
        entries
    }
}

/// Upstream's channel order: by position, then by name ignoring case.
fn channel_order(a: &Channel, b: &Channel) -> std::cmp::Ordering {
    a.position
        .cmp(&b.position)
        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_user_updates_merge() {
        let mut model = ServerModel::default();
        model.apply_user_state(&tcp::UserState {
            session: Some(7),
            name: Some("alice".into()),
            channel_id: Some(0),
            user_id: Some(u32::MAX),
            ..Default::default()
        });
        let user = model
            .apply_user_state(&tcp::UserState {
                session: Some(7),
                self_mute: Some(true),
                channel_id: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(user.name, "alice");
        assert_eq!(user.channel_id, 3);
        assert_eq!(user.user_id, None);
        assert!(user.self_mute);
        assert!(!user.can_speak());
    }

    #[test]
    fn description_hash_is_kept_and_cleared_text_on_change() {
        let mut model = ServerModel::default();
        let state = |hash: Option<&[u8]>, text: Option<&str>| tcp::ChannelState {
            channel_id: Some(1),
            description_hash: hash.map(bytes::Bytes::copy_from_slice),
            description: text.map(str::to_owned),
            ..Default::default()
        };
        let c = model
            .apply_channel_state(&state(Some(b"h1"), None))
            .unwrap();
        assert!(c.description_pending());
        let c = model.apply_channel_state(&state(None, Some("x"))).unwrap();
        assert_eq!(c.description, "x");
        assert!(!c.description_pending());
        let c = model
            .apply_channel_state(&state(Some(b"h2"), None))
            .unwrap();
        assert_eq!(c.description, "");
        assert!(c.description_pending());
        model.apply_channel_state(&state(None, Some("y")));
        let c = model
            .apply_channel_state(&state(Some(b"h2"), None))
            .unwrap();
        assert_eq!(c.description, "y");
        assert!(!c.description_pending());
    }

    #[test]
    fn comment_and_cert_hash_are_tracked() {
        let mut model = ServerModel::default();
        let state = |hash: Option<&[u8]>, text: Option<&str>| tcp::UserState {
            session: Some(1),
            comment_hash: hash.map(bytes::Bytes::copy_from_slice),
            comment: text.map(str::to_owned),
            ..Default::default()
        };
        let u = model.apply_user_state(&state(Some(b"h1"), None)).unwrap();
        assert!(u.comment_pending());
        let u = model.apply_user_state(&state(None, Some("x"))).unwrap();
        assert_eq!(u.comment, "x");
        assert!(!u.comment_pending());
        let u = model.apply_user_state(&state(Some(b"h2"), None)).unwrap();
        assert!(u.comment.is_empty() && u.comment_pending());
        model.apply_user_state(&state(None, Some("y")));
        let u = model.apply_user_state(&state(Some(b"h2"), None)).unwrap();
        assert_eq!(u.comment, "y");
        let u = model
            .apply_user_state(&tcp::UserState {
                session: Some(1),
                hash: Some("ab12".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(u.hash.as_deref(), Some("ab12"));
    }

    #[test]
    fn channel_links_replace_add_remove() {
        let mut model = ServerModel::default();
        let state = |links: Vec<u32>, add: Vec<u32>, remove: Vec<u32>| tcp::ChannelState {
            channel_id: Some(1),
            links,
            links_add: add,
            links_remove: remove,
            ..Default::default()
        };
        model.apply_channel_state(&state(vec![2, 3], vec![], vec![]));
        model.apply_channel_state(&state(vec![], vec![4], vec![2]));
        assert_eq!(
            model.channels[&1].links,
            BTreeSet::from([3, 4]),
            "links_add/links_remove modify, empty links keep"
        );
        model.apply_channel_state(&tcp::ChannelState {
            channel_id: Some(4),
            ..Default::default()
        });
        model.remove_channel(4);
        assert_eq!(model.channels[&1].links, BTreeSet::from([3]));
    }

    #[test]
    fn self_parent_is_ignored() {
        let mut model = ServerModel::default();
        let channel = model
            .apply_channel_state(&tcp::ChannelState {
                channel_id: Some(5),
                parent: Some(5),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(channel.parent, None);
    }

    #[test]
    fn children_sorted_by_position_then_name() {
        let mut model = ServerModel::default();
        for (id, name, position) in [(1, "b", 0), (2, "A", 0), (3, "a", -1)] {
            model.apply_channel_state(&tcp::ChannelState {
                channel_id: Some(id),
                parent: Some(0),
                name: Some(name.into()),
                position: Some(position),
                ..Default::default()
            });
        }
        let ids: Vec<_> = model.children_of(0).iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
    }

    fn channel(model: &mut ServerModel, id: u32, parent: u32, name: &str) {
        model.apply_channel_state(&tcp::ChannelState {
            channel_id: Some(id),
            parent: Some(parent),
            name: Some(name.into()),
            ..Default::default()
        });
    }

    fn describe(entries: &[TreeEntry<'_>]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                TreeEntry::Channel { channel, depth, .. } => format!("{depth}#{}", channel.name),
                TreeEntry::User { user, depth } => format!("{depth}@{}", user.name),
            })
            .collect()
    }

    #[test]
    fn tree_lists_users_before_subchannels() {
        let mut model = ServerModel::default();
        model.apply_channel_state(&tcp::ChannelState {
            channel_id: Some(0),
            name: Some("Root".into()),
            ..Default::default()
        });
        channel(&mut model, 1, 0, "Gaming");
        channel(&mut model, 2, 1, "Squad");
        channel(&mut model, 3, 0, "AFK");
        model.apply_user_state(&tcp::UserState {
            session: Some(1),
            name: Some("bob".into()),
            channel_id: Some(1),
            ..Default::default()
        });
        assert_eq!(
            describe(&model.tree()),
            ["0#Root", "1#AFK", "1#Gaming", "2@bob", "2#Squad"]
        );
    }

    #[test]
    fn tree_survives_parent_cycles() {
        let mut model = ServerModel::default();
        model.apply_channel_state(&tcp::ChannelState {
            channel_id: Some(0),
            name: Some("Root".into()),
            ..Default::default()
        });
        channel(&mut model, 1, 0, "A");
        channel(&mut model, 2, 1, "B");
        // A malicious server makes A a child of B: A <-> B.
        channel(&mut model, 1, 2, "A");
        let tree = model.tree();
        assert_eq!(describe(&tree), ["0#Root"]);

        // A cycle reachable from the root is cut at the repeated channel.
        channel(&mut model, 3, 0, "C");
        channel(&mut model, 2, 3, "B");
        assert_eq!(describe(&model.tree()), ["0#Root", "1#C", "2#B", "3#A"]);
    }

    #[test]
    fn deep_trees_do_not_overflow_the_stack() {
        let mut model = ServerModel::default();
        model.apply_channel_state(&tcp::ChannelState {
            channel_id: Some(0),
            ..Default::default()
        });
        for id in 1..100_000 {
            channel(&mut model, id, id - 1, "x");
        }
        assert_eq!(model.tree().len(), 100_000);
    }

    #[test]
    fn messages_without_ids_are_ignored() {
        let mut model = ServerModel::default();
        assert!(model.apply_user_state(&tcp::UserState::default()).is_none());
        assert!(
            model
                .apply_channel_state(&tcp::ChannelState::default())
                .is_none()
        );
        assert!(model.users.is_empty() && model.channels.is_empty());
    }
}
