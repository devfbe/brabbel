//! Status notifier tray icon.
//!
//! The ksni service runs on its own thread. Menu clicks reach the GTK main
//! loop through an `async-channel`; widgets are never touched from the
//! service thread.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{MenuItem, OfflineReason, Status, ToolTip};

use crate::APP_ID;
use crate::status_icon::{self, Look};

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    /// "<server> · <channel>" or a reconnect notice.
    pub header: String,
    pub muted: bool,
    pub deafened: bool,
    /// The microphone is sending.
    pub transmitting: bool,
    /// Waiting to reconnect.
    pub reconnecting: bool,
    /// Unread private messages.
    pub attention: bool,
}

impl TrayState {
    fn look(&self) -> Look {
        if self.reconnecting {
            Look::Reconnecting
        } else if self.deafened {
            Look::Deafened
        } else if self.muted {
            Look::Muted
        } else if self.transmitting {
            Look::Sending
        } else {
            Look::Idle
        }
    }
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
    /// Whether the icon is shown: false while no StatusNotifierWatcher
    /// takes it.
    Available(bool),
}

/// Handle to the tray icon. Dropping it removes the icon and stops its
/// events.
pub struct Tray {
    updates: mpsc::Sender<TrayState>,
    live: Rc<Cell<bool>>,
}

impl Tray {
    /// Starts the tray service. `on_event` runs on the GTK main loop, so
    /// this must be called from it. It learns through
    /// [`TrayEvent::Available`] whether the icon is shown.
    pub fn start(state: TrayState, on_event: impl Fn(TrayEvent) + 'static) -> Tray {
        let (event_tx, event_rx) = async_channel::unbounded();
        let live = Rc::new(Cell::new(true));
        let alive = live.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok(event) = event_rx.recv().await {
                if !alive.get() {
                    break;
                }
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
        Tray { updates, live }
    }

    pub fn update(&self, state: TrayState) {
        // The service thread is gone when there is no watcher.
        let _ = self.updates.send(state);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.live.set(false);
    }
}

/// Registers the tray (this blocks, hence the own thread) and applies
/// updates until the `Tray` is dropped.
fn run_service(
    state: TrayState,
    events: async_channel::Sender<TrayEvent>,
    updates: mpsc::Receiver<TrayState>,
) {
    let icon = TrayIcon {
        state,
        events: events.clone(),
        offline: AtomicBool::new(false),
    };
    // Flatpak lets the app own only the names it was granted. A missing
    // watcher is reported through `watcher_offline`, so one that starts
    // later still gets the icon.
    let spawned = icon
        .disable_dbus_name(crate::sandboxed())
        .assume_sni_available(true)
        .spawn();
    let handle = match spawned {
        Ok(handle) => handle,
        Err(error) => {
            tracing::info!("no tray icon: {error}");
            let _ = events.send_blocking(TrayEvent::Available(false));
            return;
        }
    };
    // Runs under the service's lock, so it cannot overtake a watcher change.
    handle.update(|tray| {
        if !tray.offline.load(Ordering::Relaxed) {
            tray.send(TrayEvent::Available(true));
        }
    });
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
    /// No watcher shows the icon.
    offline: AtomicBool,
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

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        status_icon::pixmaps(self.state.look(), self.state.attention)
    }

    fn status(&self) -> Status {
        if self.state.attention {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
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

    fn watcher_online(&self) {
        self.offline.store(false, Ordering::Relaxed);
        self.send(TrayEvent::Available(true));
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        tracing::info!("tray icon not shown: {reason:?}");
        self.offline.store(true, Ordering::Relaxed);
        self.send(TrayEvent::Available(false));
        // Keep the service, so the icon comes back with the watcher.
        true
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
            transmitting: false,
            reconnecting: false,
            attention: false,
        }
    }

    #[test]
    fn look_follows_state() {
        use crate::status_icon::Look;
        let mut s = state(false, false);
        assert_eq!(s.look(), Look::Idle);
        s.transmitting = true;
        assert_eq!(s.look(), Look::Sending);
        s.muted = true;
        assert_eq!(s.look(), Look::Muted);
        s.deafened = true;
        assert_eq!(s.look(), Look::Deafened);
        s.reconnecting = true;
        assert_eq!(s.look(), Look::Reconnecting);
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
