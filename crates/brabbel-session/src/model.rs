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
}

impl User {
    /// Whether the server will forward audio from this user.
    pub fn can_speak(&self) -> bool {
        !(self.mute || self.suppress || self.self_mute)
    }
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
        if let Some(comment) = &msg.comment {
            user.comment.clone_from(comment);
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
        children.sort_by(|a, b| {
            a.position
                .cmp(&b.position)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        children
    }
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
