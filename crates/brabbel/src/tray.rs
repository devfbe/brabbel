//! Status notifier tray icon.
//!
//! The ksni service runs on its own thread. Menu clicks reach the GTK main
//! loop through an `async-channel`; widgets are never touched from the
//! service thread.

use std::sync::mpsc;

use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{MenuItem, Status, ToolTip};

use crate::APP_ID;

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    /// "<server> · <channel>" or a reconnect notice.
    pub header: String,
    pub muted: bool,
    pub deafened: bool,
    /// Unread private messages.
    pub attention: bool,
}

/// What the user asked for through the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    ToggleWindow,
    Show,
    SetMuted(bool),
    SetDeafened(bool),
    Disconnect,
    Quit,
}

/// Handle to the tray icon. Dropping it removes the icon.
pub struct Tray {
    updates: mpsc::Sender<TrayState>,
}

impl Tray {
    /// Starts the tray service. `on_event` runs on the GTK main loop, so
    /// this must be called from it. Without a StatusNotifierWatcher the
    /// result simply ignores updates.
    pub fn start(state: TrayState, on_event: impl Fn(TrayEvent) + 'static) -> Tray {
        let (event_tx, event_rx) = async_channel::unbounded();
        gtk::glib::spawn_future_local(async move {
            while let Ok(event) = event_rx.recv().await {
                on_event(event);
            }
        });

        let (updates, update_rx) = mpsc::channel::<TrayState>();
        let spawned = std::thread::Builder::new()
            .name("brabbel-tray".into())
            .spawn(move || run_service(state, event_tx, update_rx));
        if let Err(error) = spawned {
            tracing::info!("tray thread not started: {error}");
        }
        Tray { updates }
    }

    pub fn update(&self, state: TrayState) {
        // The service thread is gone when there is no watcher.
        let _ = self.updates.send(state);
    }
}

/// Registers the tray (this blocks, hence the own thread) and applies
/// updates until the `Tray` is dropped.
fn run_service(
    state: TrayState,
    events: async_channel::Sender<TrayEvent>,
    updates: mpsc::Receiver<TrayState>,
) {
    // Flatpak lets the app own only the names it was granted.
    let spawned = TrayIcon { state, events }
        .disable_dbus_name(crate::sandboxed())
        .spawn();
    let handle = match spawned {
        Ok(handle) => handle,
        Err(error) => {
            tracing::info!("no tray icon: {error}");
            return;
        }
    };
    while let Ok(state) = updates.recv() {
        if handle.update(|tray| tray.state = state).is_none() {
            return;
        }
    }
    handle.shutdown().wait();
}

struct TrayIcon {
    state: TrayState,
    events: async_channel::Sender<TrayEvent>,
}

impl TrayIcon {
    fn send(&self, event: TrayEvent) {
        let _ = self.events.send_blocking(event);
    }
}

impl ksni::Tray for TrayIcon {
    fn id(&self) -> String {
        APP_ID.into()
    }

    fn title(&self) -> String {
        "brabbel".into()
    }

    fn icon_name(&self) -> String {
        APP_ID.into()
    }

    fn overlay_icon_name(&self) -> String {
        if self.state.muted {
            "microphone-disabled-symbolic".into()
        } else {
            String::new()
        }
    }

    fn status(&self) -> Status {
        if self.state.attention {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn attention_icon_name(&self) -> String {
        APP_ID.into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "brabbel".into(),
            description: self.state.header.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::ToggleWindow);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        build_menu(&self.state)
    }
}

fn build_menu(state: &TrayState) -> Vec<MenuItem<TrayIcon>> {
    let muted = state.muted;
    let deafened = state.deafened;
    vec![
        StandardItem {
            label: state.header.clone(),
            enabled: false,
            ..Default::default()
        }
        .into(),
        StandardItem {
            label: "Show brabbel".into(),
            activate: Box::new(|this: &mut TrayIcon| this.send(TrayEvent::Show)),
            ..Default::default()
        }
        .into(),
        CheckmarkItem {
            label: "Mute microphone".into(),
            checked: muted,
            activate: Box::new(move |this: &mut TrayIcon| this.send(TrayEvent::SetMuted(!muted))),
            ..Default::default()
        }
        .into(),
        CheckmarkItem {
            label: "Deafen".into(),
            checked: deafened,
            activate: Box::new(move |this: &mut TrayIcon| {
                this.send(TrayEvent::SetDeafened(!deafened));
            }),
            ..Default::default()
        }
        .into(),
        MenuItem::Separator,
        StandardItem {
            label: "Disconnect".into(),
            activate: Box::new(|this: &mut TrayIcon| this.send(TrayEvent::Disconnect)),
            ..Default::default()
        }
        .into(),
        StandardItem {
            label: "Quit".into(),
            activate: Box::new(|this: &mut TrayIcon| this.send(TrayEvent::Quit)),
            ..Default::default()
        }
        .into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::{TrayState, build_menu};
    use ksni::MenuItem;

    #[test]
    fn deafened_state_is_checked() {
        let menu = build_menu(&state(false, true));
        let (MenuItem::Checkmark(mute), MenuItem::Checkmark(deafen)) = (&menu[2], &menu[3]) else {
            panic!("expected check items");
        };
        assert!(!mute.checked);
        assert!(deafen.checked);
    }

    fn state(muted: bool, deafened: bool) -> TrayState {
        TrayState {
            header: "Server · Lobby".into(),
            muted,
            deafened,
            attention: false,
        }
    }

    #[test]
    fn menu_labels_follow_state() {
        let menu = build_menu(&state(true, false));
        assert_eq!(menu.len(), 7);
        let MenuItem::Standard(header) = &menu[0] else {
            panic!("header is not a standard item");
        };
        assert_eq!(header.label, "Server · Lobby");
        assert!(!header.enabled);
        let MenuItem::Checkmark(mute) = &menu[2] else {
            panic!("mute is not a check item");
        };
        assert_eq!(mute.label, "Mute microphone");
        assert!(mute.checked);
        let MenuItem::Checkmark(deafen) = &menu[3] else {
            panic!("deafen is not a check item");
        };
        assert_eq!(deafen.label, "Deafen");
        assert!(!deafen.checked);
        assert!(matches!(menu[4], MenuItem::Separator));
    }
}
