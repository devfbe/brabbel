//! The push-to-talk shortcut through the GlobalShortcuts portal (ADR 0011).
//!
//! The portal calls run on the GTK main loop: ashpd uses its `async-io`
//! backend, so no other runtime is involved.

use std::cell::RefCell;
use std::future::ready;
use std::rc::Rc;

use ashpd::WindowIdentifier;
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut,
};
use ashpd::desktop::{CreateSessionOptions, Session};
use futures_util::{StreamExt, stream};
use gtk::glib;

const SHORTCUT_ID: &str = "push-to-talk";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutState {
    Connecting,
    Bound {
        /// The key as the desktop describes it, if one is assigned.
        trigger: Option<String>,
        /// Whether the desktop can show its dialog to change the key.
        configurable: bool,
    },
    /// The desktop has no GlobalShortcuts portal, or refused.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalEvent {
    State(ShortcutState),
    Pressed(bool),
}

struct Bound {
    portal: GlobalShortcuts,
    session: Session<GlobalShortcuts>,
}

/// A bound push-to-talk shortcut. Dropping it stops listening.
pub struct PushToTalkPortal {
    window: gtk::Window,
    bound: Rc<RefCell<Option<Rc<Bound>>>>,
    task: glib::JoinHandle<()>,
}

impl PushToTalkPortal {
    pub fn start(
        window: &gtk::Window,
        app_id: &'static str,
        on_event: impl Fn(PortalEvent) + 'static,
    ) -> Self {
        let bound = Rc::new(RefCell::new(None));
        let task = glib::spawn_future_local({
            let window = window.clone();
            let bound = bound.clone();
            async move {
                on_event(PortalEvent::State(ShortcutState::Connecting));
                if let Err(err) = run(&window, app_id, &bound, &on_event).await {
                    tracing::warn!("push-to-talk shortcut unavailable: {err}");
                    on_event(PortalEvent::Pressed(false));
                    on_event(PortalEvent::State(ShortcutState::Unavailable));
                }
            }
        });
        Self {
            window: window.clone(),
            bound,
            task,
        }
    }

    /// Opens the desktop's dialog to change the key, where supported.
    pub fn configure(&self) {
        let Some(bound) = self.bound.borrow().clone() else {
            return;
        };
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            let identifier = WindowIdentifier::from_native(&window).await;
            if let Err(err) = bound
                .portal
                .configure_shortcuts(
                    &bound.session,
                    identifier.as_ref(),
                    ConfigureShortcutsOptions::default(),
                )
                .await
            {
                tracing::warn!("could not open the shortcut settings: {err}");
            }
        });
    }
}

impl Drop for PushToTalkPortal {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(
    window: &gtk::Window,
    app_id: &str,
    slot: &RefCell<Option<Rc<Bound>>>,
    on_event: &impl Fn(PortalEvent),
) -> ashpd::Result<()> {
    // Lets the desktop remember the key for an unsandboxed app. Older portals
    // lack the registry; binding then still works for the running session.
    if let Ok(app_id) = ashpd::AppID::try_from(app_id)
        && let Err(err) = ashpd::register_host_app(app_id).await
    {
        tracing::debug!("host app registration failed: {err}");
    }

    let portal = GlobalShortcuts::new().await?;
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await?;
    let identifier = WindowIdentifier::from_native(window).await;
    let shortcut = NewShortcut::new(SHORTCUT_ID, "Push to talk");
    let response = portal
        .bind_shortcuts(
            &session,
            &[shortcut],
            identifier.as_ref(),
            BindShortcutsOptions::default(),
        )
        .await?
        .response()?;
    drop(identifier);
    let configurable = portal.version() >= 2;
    on_event(PortalEvent::State(ShortcutState::Bound {
        trigger: trigger(response.shortcuts()),
        configurable,
    }));

    let ours = |id: &str| id == SHORTCUT_ID;
    let activated = portal
        .receive_activated()
        .await?
        .filter(move |s| ready(ours(s.shortcut_id())))
        .map(|_| PortalEvent::Pressed(true));
    let deactivated = portal
        .receive_deactivated()
        .await?
        .filter(move |s| ready(ours(s.shortcut_id())))
        .map(|_| PortalEvent::Pressed(false));
    let changed = portal.receive_shortcuts_changed().await?.map(move |s| {
        PortalEvent::State(ShortcutState::Bound {
            trigger: trigger(s.shortcuts()),
            configurable,
        })
    });
    *slot.borrow_mut() = Some(Rc::new(Bound { portal, session }));

    let mut events = stream::select(stream::select(activated, deactivated), changed);
    while let Some(event) = events.next().await {
        on_event(event);
    }
    Ok(())
}

fn trigger(shortcuts: &[Shortcut]) -> Option<String> {
    shortcuts
        .iter()
        .find(|s| s.id() == SHORTCUT_ID)
        .map(|s| s.trigger_description().trim().to_string())
        .filter(|t| !t.is_empty())
}
