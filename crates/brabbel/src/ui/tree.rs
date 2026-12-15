//! Layout of the tidy channel tree (pure logic, no GTK types).
//!
//! Turns a [`ServerModel`] into the flat list of rows the session window
//! shows: per-subtree people counts, collapsed empty branches, folded runs of
//! empty siblings and the "With people" filter.

// Consumed by the session window in a later task.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use brabbel_session::{ServerModel, TreeEntry};

use crate::store::TreeFilter;

pub struct TreeView<'a> {
    pub filter: TreeFilter,
    /// Session id of the own user.
    pub own: Option<u32>,
    /// Manual expansion choices by channel id.
    pub expanded: &'a HashMap<u32, bool>,
    /// First channel ids of runs of empty siblings the user unfolded.
    pub unfolded: &'a HashSet<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expand {
    Leaf,
    Expanded,
    Collapsed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Channel {
        id: u32,
        depth: usize,
        /// People in the whole subtree.
        people: usize,
        /// The own user is directly in this channel.
        own_here: bool,
        state: Expand,
        /// Descendants hidden by a collapsed state.
        hidden_channels: usize,
        has_info: bool,
        linked: bool,
        /// `(people directly in the channel, max users)`.
        limit: Option<(usize, u32)>,
    },
    User {
        session: u32,
        depth: usize,
    },
    /// A run of `count` adjacent empty sibling channels starting at `first`.
    Folded {
        first: u32,
        count: usize,
        depth: usize,
    },
}

struct Node {
    id: u32,
    depth: usize,
    children: Vec<usize>,
    users: Vec<u32>,
    people: usize,
    has_own_below: bool,
    visible: bool,
    /// Visible descendants.
    descendants: usize,
}

enum Work {
    Node(usize),
    User { session: u32, depth: usize },
    Folded { first: usize, count: usize },
}

/// Lays out the visible rows. The order is that of [`ServerModel::tree`].
pub fn layout(model: &ServerModel, view: &TreeView) -> Vec<Row> {
    let own_channel = view
        .own
        .and_then(|s| model.users.get(&s))
        .map(|u| u.channel_id);

    // `tree()` is a pre-order walk, so parents can be recovered from depths.
    let mut nodes: Vec<Node> = Vec::new();
    let mut path: Vec<usize> = Vec::new();
    for entry in model.tree() {
        match entry {
            TreeEntry::Channel { channel, depth, .. } => {
                let idx = nodes.len();
                path.truncate(depth);
                if let Some(&parent) = path.last() {
                    nodes[parent].children.push(idx);
                }
                path.push(idx);
                nodes.push(Node {
                    id: channel.id,
                    depth,
                    children: Vec::new(),
                    users: Vec::new(),
                    people: 0,
                    has_own_below: false,
                    visible: true,
                    descendants: 0,
                });
            }
            TreeEntry::User { user, .. } => {
                if let Some(&idx) = path.last() {
                    nodes[idx].users.push(user.session);
                    nodes[idx].people += 1;
                    if view.own == Some(user.session) {
                        nodes[idx].has_own_below = true;
                    }
                }
            }
        }
    }
    // Pre-order indices put children after parents, so a reverse pass sees
    // every child before its parent.
    for idx in (0..nodes.len()).rev() {
        let children = nodes[idx].children.clone();
        let mut people = nodes[idx].people;
        let mut own = nodes[idx].has_own_below;
        let mut descendants = 0;
        for &c in &children {
            people += nodes[c].people;
            own |= nodes[c].has_own_below;
            if nodes[c].visible {
                descendants += 1 + nodes[c].descendants;
            }
        }
        let node = &mut nodes[idx];
        node.people = people;
        node.has_own_below = own;
        node.descendants = descendants;
        node.visible = idx == 0
            || own
            || view.filter == TreeFilter::All
            || people > 0
            || own_channel == Some(node.id);
    }
    let mut rows = Vec::new();
    if nodes.is_empty() {
        return rows;
    }
    let mut stack = vec![Work::Node(0)];
    while let Some(work) = stack.pop() {
        let idx = match work {
            Work::User { session, depth } => {
                rows.push(Row::User { session, depth });
                continue;
            }
            Work::Folded { first, count } => {
                rows.push(Row::Folded {
                    first: nodes[first].id,
                    count,
                    depth: nodes[first].depth,
                });
                continue;
            }
            Work::Node(idx) => idx,
        };
        let node = &nodes[idx];
        let channel = &model.channels[&node.id];
        let visible_children: Vec<usize> = node
            .children
            .iter()
            .copied()
            .filter(|&c| nodes[c].visible)
            .collect();
        let state = if visible_children.is_empty() {
            Expand::Leaf
        } else {
            let open = node.has_own_below
                || view
                    .expanded
                    .get(&node.id)
                    .copied()
                    .unwrap_or(node.people > 0);
            if open {
                Expand::Expanded
            } else {
                Expand::Collapsed
            }
        };
        let own_here = own_channel == Some(node.id);
        rows.push(Row::Channel {
            id: node.id,
            depth: node.depth,
            people: node.people,
            own_here,
            state,
            hidden_channels: if state == Expand::Collapsed {
                node.descendants
            } else {
                0
            },
            has_info: !channel.description.is_empty() || channel.description_hash.is_some(),
            linked: !channel.links.is_empty(),
            limit: (channel.max_users > 0).then_some((node.users.len(), channel.max_users)),
        });
        if state == Expand::Collapsed {
            continue;
        }
        // Pushed in reverse so the users come first, then the children.
        let mut work = Vec::new();
        let mut i = 0;
        while i < visible_children.len() {
            let first = visible_children[i];
            let mut j = i;
            while j < visible_children.len() && nodes[visible_children[j]].people == 0 {
                j += 1;
            }
            let run = j - i;
            if run >= 2 && !view.unfolded.contains(&nodes[first].id) {
                work.push(Work::Folded { first, count: run });
            } else {
                work.extend(
                    visible_children[i..j.max(i + 1)]
                        .iter()
                        .map(|&c| Work::Node(c)),
                );
            }
            i = j.max(i + 1);
        }
        stack.extend(work.into_iter().rev());
        for &session in node.users.iter().rev() {
            stack.push(Work::User {
                session,
                depth: node.depth + 1,
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use brabbel_session::{Channel, ServerModel, User};

    use super::*;

    const AFK: u32 = 1;
    const WILLKOMMEN: u32 = 5;
    const GAMING: u32 = 6;
    const GAMES: u32 = 7;
    const LIVE: u32 = 20;
    const SOCIALIZING: u32 = 21;
    const WOHNUNG: u32 = 24;
    const BUSY: u32 = 51;
    const CODING: u32 = 52;
    const READING: u32 = 53;
    const OWN: u32 = 1;

    fn channel(model: &mut ServerModel, id: u32, parent: u32, name: &str, position: i32) {
        model.channels.insert(
            id,
            Channel {
                id,
                parent: (id != 0).then_some(parent),
                name: name.into(),
                position,
                ..Default::default()
            },
        );
    }

    fn user(model: &mut ServerModel, session: u32, channel: u32) {
        model.users.insert(
            session,
            User {
                session,
                name: format!("user{session}"),
                channel_id: channel,
                ..Default::default()
            },
        );
    }

    fn fixture() -> ServerModel {
        let mut m = ServerModel::default();
        channel(&mut m, 0, 0, "Root", 0);
        channel(&mut m, AFK, 0, "afk", 0);
        for id in 2..=4 {
            channel(&mut m, id, AFK, &format!("afk{id}"), 0);
        }
        channel(&mut m, WILLKOMMEN, 0, "Willkommensraum", 1);
        channel(&mut m, GAMING, 0, "gaming", 2);
        channel(&mut m, GAMES, GAMING, "games", 0);
        for id in 8..=19 {
            channel(&mut m, id, GAMES, &format!("g{id:02}"), 0);
        }
        channel(&mut m, LIVE, GAMING, "Live", 1);
        channel(&mut m, SOCIALIZING, 0, "socializing", 3);
        channel(&mut m, 22, SOCIALIZING, "weltraum", 0);
        channel(&mut m, 23, SOCIALIZING, "kaminzimmer", 1);
        channel(&mut m, WOHNUNG, SOCIALIZING, "wohnung", 2);
        for id in 25..=50 {
            channel(&mut m, id, WOHNUNG, &format!("w{id}"), 0);
        }
        channel(&mut m, BUSY, 0, "busy", 4);
        channel(&mut m, CODING, 0, "coding", 5);
        channel(&mut m, READING, 0, "reading", 6);
        user(&mut m, OWN, WILLKOMMEN);
        user(&mut m, 2, LIVE);
        for s in 10..17 {
            user(&mut m, s, 22);
        }
        user(&mut m, 30, 23);
        m
    }

    fn rows(m: &ServerModel, filter: TreeFilter, ex: &[(u32, bool)], un: &[u32]) -> Vec<Row> {
        let expanded = ex.iter().copied().collect();
        let unfolded = un.iter().copied().collect();
        layout(
            m,
            &TreeView {
                filter,
                own: Some(OWN),
                expanded: &expanded,
                unfolded: &unfolded,
            },
        )
    }

    fn find(rows: &[Row], want: u32) -> Option<&Row> {
        rows.iter()
            .find(|r| matches!(r, Row::Channel { id, .. } if *id == want))
    }

    fn people(rows: &[Row], id: u32) -> usize {
        match find(rows, id) {
            Some(Row::Channel { people, .. }) => *people,
            _ => panic!("channel {id} not in rows"),
        }
    }

    #[test]
    fn people_are_counted_per_subtree() {
        let r = rows(&fixture(), TreeFilter::All, &[], &[]);
        assert_eq!(people(&r, 0), 10);
        assert_eq!(people(&r, SOCIALIZING), 8);
        assert_eq!(people(&r, GAMING), 1);
    }

    #[test]
    fn empty_branches_collapse_and_report_their_size() {
        let r = rows(&fixture(), TreeFilter::All, &[], &[]);
        match find(&r, GAMES) {
            Some(Row::Channel {
                state,
                hidden_channels,
                ..
            }) => {
                assert_eq!(*state, Expand::Collapsed);
                assert_eq!(*hidden_channels, 12);
            }
            other => panic!("{other:?}"),
        }
        assert!(find(&r, 8).is_none());
        // wohnung: 26 empty descendants
        assert!(matches!(
            find(&r, WOHNUNG),
            Some(Row::Channel {
                state: Expand::Collapsed,
                hidden_channels: 26,
                ..
            })
        ));
        // people-bearing branches are expanded
        assert!(matches!(
            find(&r, SOCIALIZING),
            Some(Row::Channel {
                state: Expand::Expanded,
                ..
            })
        ));
    }

    #[test]
    fn empty_siblings_fold() {
        let r = rows(&fixture(), TreeFilter::All, &[], &[]);
        assert!(r.contains(&Row::Folded {
            first: BUSY,
            count: 3,
            depth: 1
        }));
        assert!(find(&r, BUSY).is_none());
    }

    #[test]
    fn unfolding_shows_them() {
        let r = rows(&fixture(), TreeFilter::All, &[], &[BUSY]);
        assert!(
            !r.iter()
                .any(|r| matches!(r, Row::Folded { first, .. } if *first == BUSY))
        );
        for id in [BUSY, CODING, READING] {
            assert!(find(&r, id).is_some());
        }
    }

    #[test]
    fn manual_expansion_wins() {
        let r = rows(&fixture(), TreeFilter::All, &[(GAMES, true)], &[]);
        assert!(matches!(
            find(&r, GAMES),
            Some(Row::Channel {
                state: Expand::Expanded,
                hidden_channels: 0,
                ..
            })
        ));
        assert!(r.contains(&Row::Folded {
            first: 8,
            count: 12,
            depth: 3
        }));
        // and a people-bearing channel can be collapsed by hand
        let r = rows(&fixture(), TreeFilter::All, &[(SOCIALIZING, false)], &[]);
        assert!(matches!(
            find(&r, SOCIALIZING),
            Some(Row::Channel {
                state: Expand::Collapsed,
                hidden_channels: 29,
                ..
            })
        ));
    }

    #[test]
    fn with_people_hides_empty_channels() {
        let r = rows(&fixture(), TreeFilter::WithPeople, &[], &[]);
        let ids: Vec<u32> = r
            .iter()
            .filter_map(|r| match r {
                Row::Channel { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        assert_eq!(ids, [0, WILLKOMMEN, GAMING, LIVE, SOCIALIZING, 22, 23]);
        assert!(!r.iter().any(|r| matches!(r, Row::Folded { .. })));
    }

    #[test]
    fn users_follow_their_channel_in_full() {
        let r = rows(&fixture(), TreeFilter::All, &[], &[]);
        let at = r
            .iter()
            .position(|r| matches!(r, Row::Channel { id: 22, .. }))
            .unwrap();
        for (i, row) in r[at + 1..at + 8].iter().enumerate() {
            assert!(
                matches!(row, Row::User { session, depth: 3 } if *session == 10 + i as u32),
                "{row:?}"
            );
        }
    }

    #[test]
    fn own_channel_is_never_hidden() {
        // Own user alone in a channel of the empty run.
        let mut m = fixture();
        user(&mut m, OWN, CODING);
        let r = rows(&m, TreeFilter::All, &[], &[]);
        assert!(matches!(
            find(&r, CODING),
            Some(Row::Channel { own_here: true, .. })
        ));
        assert!(find(&r, BUSY).is_some() && find(&r, READING).is_some());

        // Below a manually collapsed parent.
        let mut m = fixture();
        user(&mut m, OWN, 8);
        let r = rows(
            &m,
            TreeFilter::All,
            &[(GAMES, false), (GAMING, false), (0, false)],
            &[],
        );
        for id in [0, GAMING, GAMES, 8] {
            assert!(find(&r, id).is_some(), "{id} hidden");
        }
        assert!(matches!(
            find(&r, 8),
            Some(Row::Channel { own_here: true, .. })
        ));

        // With the people filter, too.
        let r = rows(&m, TreeFilter::WithPeople, &[], &[]);
        for id in [0, GAMING, GAMES, 8] {
            assert!(find(&r, id).is_some(), "{id} hidden");
        }
        assert!(find(&r, 9).is_none());
    }

    #[test]
    fn single_empty_sibling_is_not_folded() {
        let mut m = fixture();
        m.channels.remove(&CODING);
        m.channels.remove(&READING);
        let r = rows(&m, TreeFilter::All, &[], &[]);
        assert!(find(&r, BUSY).is_some());
        assert!(
            !r.iter()
                .any(|r| matches!(r, Row::Folded { first, .. } if *first == BUSY))
        );
    }

    #[test]
    fn non_empty_sibling_breaks_a_run() {
        let mut m = fixture();
        user(&mut m, 40, CODING);
        let r = rows(&m, TreeFilter::All, &[], &[]);
        assert!(find(&r, BUSY).is_some());
        assert!(find(&r, CODING).is_some());
        assert!(find(&r, READING).is_some());
        assert!(
            !r.iter()
                .any(|r| matches!(r, Row::Folded { first, .. } if *first == BUSY))
        );
    }

    #[test]
    fn channel_flags_come_from_the_model() {
        let mut m = fixture();
        {
            let c = m.channels.get_mut(&LIVE).unwrap();
            c.description_hash = Some(vec![1; 20]);
            c.max_users = 5;
            c.links.insert(AFK);
        }
        let r = rows(&m, TreeFilter::All, &[], &[]);
        assert!(matches!(
            find(&r, LIVE),
            Some(Row::Channel {
                has_info: true,
                linked: true,
                limit: Some((1, 5)),
                ..
            })
        ));
        assert!(matches!(
            find(&r, GAMING),
            Some(Row::Channel {
                has_info: false,
                linked: false,
                limit: None,
                ..
            })
        ));
    }

    #[test]
    fn cycles_and_orphans_do_not_loop() {
        let mut m = fixture();
        channel(&mut m, 100, 999, "orphan", 0);
        channel(&mut m, 101, 102, "a", 0);
        channel(&mut m, 102, 101, "b", 0);
        let r = rows(&m, TreeFilter::All, &[], &[]);
        for id in [100, 101, 102] {
            assert!(find(&r, id).is_none());
        }
        assert_eq!(people(&r, 0), 10);
    }
}
