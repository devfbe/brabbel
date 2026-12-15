//! The chosen microphone and output: watches PipeWire for devices, keeps the
//! running streams on the stored choice while devices come and go, and fills
//! the device rows of Preferences.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use brabbel_audio::StreamTargets;
use brabbel_audio::devices::{AudioDevice, Debounce, DeviceKind, DeviceMonitor, resolve};
use gtk::glib;

use super::App;
use crate::store::{AudioSettings, DeviceSetting};

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const KINDS: [DeviceKind; 2] = [DeviceKind::Input, DeviceKind::Output];

/// Device state owned by [`App`].
#[derive(Default)]
pub struct Devices {
    monitor: RefCell<Option<DeviceMonitor>>,
    /// The latest list; meaningful once `received` is set.
    list: RefCell<Vec<AudioDevice>>,
    received: Cell<bool>,
    input: RefCell<Watch>,
    output: RefCell<Watch>,
    /// Open Preferences rows, rebuilt when the list changes.
    rows: RefCell<Vec<(DeviceKind, glib::WeakRef<adw::ComboRow>)>>,
    /// Set while rows are rebuilt, so their selection changes store nothing.
    updating: Cell<bool>,
}

impl Devices {
    fn watch(&self, kind: DeviceKind) -> &RefCell<Watch> {
        match kind {
            DeviceKind::Input => &self.input,
            DeviceKind::Output => &self.output,
        }
    }
}

/// Presence of the stored device of one kind and what the engine was told.
#[derive(Default)]
struct Watch {
    /// `None` until the first list after start or a new choice.
    debounce: Option<Debounce>,
    /// The settled presence.
    present: bool,
    /// The last label seen for the stored device.
    label: Option<String>,
    /// The target the running engine was last given.
    applied: Option<String>,
    /// Whether the stored device was in the previous list, unsettled.
    was_present: Option<bool>,
    /// Whether the user was told that the stored device is missing.
    told: bool,
}

impl Watch {
    /// Starts over for a new choice, taking the current presence as settled.
    fn reset(&mut self, found: Option<&AudioDevice>) {
        self.debounce = Some(Debounce::new(found.is_some()));
        self.present = found.is_some();
        self.label = found.map(|d| d.label.clone());
        self.was_present = Some(found.is_some());
        self.told = false;
    }

    /// Feeds the current match; returns its node when the stored device is
    /// back after a gap too short to settle. The session manager may have
    /// moved the stream to the default meanwhile and not back.
    fn relink(&mut self, found: Option<&AudioDevice>) -> Option<String> {
        let was_present = self.was_present.replace(found.is_some());
        let device = found?;
        (was_present == Some(false) && self.present).then(|| device.node_name.clone())
    }

    /// Feeds the current match of the stored device; returns a notice once a
    /// change in presence has settled. `name` stands in for a label never seen.
    fn update(&mut self, found: Option<&AudioDevice>, name: &str, now: Instant) -> Option<Notice> {
        let Some(debounce) = self.debounce.as_mut() else {
            self.reset(found);
            return None;
        };
        if let Some(device) = found {
            self.label = Some(device.label.clone());
        }
        let present = debounce.update(found.is_some(), now)?;
        self.present = present;
        if present {
            self.told = false;
        }
        let label = self.label.clone().unwrap_or_else(|| name.to_string());
        Some(if present {
            Notice::Back(label)
        } else {
            Notice::Gone(label)
        })
    }

    /// Whether the user is still to be told that the stored device is
    /// missing at a session start; counts as told from then on.
    fn tell_missing(&mut self) -> bool {
        !std::mem::replace(&mut self.told, true)
    }

    /// Records that `notice` was shown.
    fn shown(&mut self, notice: &Notice) {
        self.told = matches!(notice, Notice::Gone(_));
    }

    /// The target the stream should have now, or `None` to leave it as it
    /// is while a disappearance has not settled.
    fn wanted(&self, found: Option<&AudioDevice>) -> Option<Option<String>> {
        if !self.present {
            return Some(None);
        }
        found.map(|d| Some(d.node_name.clone()))
    }

    /// The target for a stream started now: the settled view once a list was
    /// seen, else the current match.
    fn start_target(
        &self,
        kind: DeviceKind,
        stored: &DeviceSetting,
        devices: &[AudioDevice],
    ) -> Start {
        let found = resolve(kind, &stored.node, stored.device.as_deref(), devices);
        let target = if self.debounce.is_none() {
            effective_target(kind, Some(stored), devices)
        } else {
            self.wanted(found).flatten()
        };
        // While a disappearance settles, its own notice follows.
        let settling = self.debounce.is_some() && self.present;
        Start {
            target,
            missing: found.is_none() && !settling,
        }
    }
}

/// Where a stream started now connects.
struct Start {
    target: Option<String>,
    /// The stored device is gone, so the stream uses the system default.
    missing: bool,
}

/// A settled change of the stored device, shown during a session.
#[derive(Debug, PartialEq)]
enum Notice {
    Gone(String),
    Back(String),
}

/// The texts for notices that happen at once: one per kind of notice,
/// naming each device once.
fn notice_texts(notices: &[Notice]) -> Vec<String> {
    let names = |gone: bool| {
        let mut labels: Vec<&str> = Vec::new();
        for notice in notices {
            let label = match notice {
                Notice::Gone(label) if gone => label,
                Notice::Back(label) if !gone => label,
                _ => continue,
            };
            if !labels.contains(&label.as_str()) {
                labels.push(label);
            }
        }
        match labels.as_slice() {
            [] => None,
            [one] => Some(one.to_string()),
            [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
        }
    };
    let gone = names(true).map(|names| format!("{names} not connected; using the system default"));
    let back = names(false).map(|names| format!("Using {names} again"));
    gone.into_iter().chain(back).collect()
}

/// What a selected row of a device list means.
#[derive(Debug, PartialEq)]
enum Choice {
    Default,
    Device(DeviceSetting),
    /// The stored device that is not connected, or no row.
    Keep,
}

pub fn setting(audio: &AudioSettings, kind: DeviceKind) -> Option<&DeviceSetting> {
    match kind {
        DeviceKind::Input => audio.input_device.as_ref(),
        DeviceKind::Output => audio.output_device.as_ref(),
    }
}

fn setting_mut(audio: &mut AudioSettings, kind: DeviceKind) -> &mut Option<DeviceSetting> {
    match kind {
        DeviceKind::Input => &mut audio.input_device,
        DeviceKind::Output => &mut audio.output_device,
    }
}

/// The node a stream of `kind` connects to: the stored device if it is
/// present, else none, which is the system default.
pub fn effective_target(
    kind: DeviceKind,
    setting: Option<&DeviceSetting>,
    devices: &[AudioDevice],
) -> Option<String> {
    let setting = setting?;
    resolve(kind, &setting.node, setting.device.as_deref(), devices).map(|d| d.node_name.clone())
}

/// The row labels of the device list of `kind` and the row to select:
/// "System default", the devices, and the stored device if it is missing.
pub fn device_rows(
    kind: DeviceKind,
    setting: Option<&DeviceSetting>,
    last_label: Option<&str>,
    devices: &[AudioDevice],
) -> (Vec<String>, usize) {
    let offered: Vec<&AudioDevice> = devices.iter().filter(|d| d.kind == kind).collect();
    let mut rows = vec!["System default".to_string()];
    rows.extend(offered.iter().map(|d| d.label.clone()));
    let Some(setting) = setting else {
        return (rows, 0);
    };
    match resolve(kind, &setting.node, setting.device.as_deref(), devices) {
        Some(found) => {
            let index = offered.iter().position(|d| std::ptr::eq(*d, found));
            (rows, index.map_or(0, |i| i + 1))
        }
        None => {
            let name = last_label
                .or(setting.label.as_deref())
                .unwrap_or(&setting.node);
            rows.push(format!("{name} (not connected)"));
            let index = rows.len() - 1;
            (rows, index)
        }
    }
}

/// Maps a row index of [`device_rows`] back to what it stands for.
fn choice_at(kind: DeviceKind, index: usize, devices: &[AudioDevice]) -> Choice {
    if index == 0 {
        return Choice::Default;
    }
    match devices.iter().filter(|d| d.kind == kind).nth(index - 1) {
        Some(device) => Choice::Device(DeviceSetting {
            node: device.node_name.clone(),
            device: device.device_name.clone(),
            label: Some(device.label.clone()),
        }),
        None => Choice::Keep,
    }
}

/// The subtitle of the device row of `kind` with row `selected` chosen: it
/// says so while the stored device is missing, since the row's own
/// "(not connected)" text may be cut off.
fn device_subtitle(kind: DeviceKind, selected: usize, devices: &[AudioDevice]) -> &'static str {
    if selected > 0 && choice_at(kind, selected, devices) == Choice::Keep {
        "Not connected — using the system default"
    } else {
        ""
    }
}

impl App {
    /// Starts watching PipeWire. Without it, only "System default" is offered.
    pub(super) fn start_devices(self: &Rc<Self>) {
        let (tx, rx) = async_channel::unbounded();
        match DeviceMonitor::start(move |list| {
            let _ = tx.try_send(list);
        }) {
            Ok(monitor) => *self.devices.monitor.borrow_mut() = Some(monitor),
            Err(err) => {
                tracing::warn!("cannot watch audio devices: {err}");
                return;
            }
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(list) = rx.recv().await {
                let Some(app) = weak.upgrade() else { break };
                *app.devices.list.borrow_mut() = list;
                app.devices.received.set(true);
                app.poll_devices();
                app.refresh_device_rows();
            }
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(POLL_INTERVAL, move || match weak.upgrade() {
            Some(app) => {
                app.poll_devices();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
    }

    /// Where a new engine connects its streams, as far as presence has
    /// settled; a stored device that is missing gives the system default.
    /// Also returns the kinds whose stored device is missing.
    pub(super) fn device_targets(&self) -> (StreamTargets, Vec<DeviceKind>) {
        let config = self.config.borrow();
        let list = self.devices.list.borrow();
        let mut missing = Vec::new();
        let mut target = |kind| {
            let mut watch = self.devices.watch(kind).borrow_mut();
            let start =
                setting(&config.audio, kind).map(|stored| watch.start_target(kind, stored, &list));
            // Before the first list nothing is known to be missing.
            if start.as_ref().is_some_and(|s| s.missing) && self.devices.received.get() {
                missing.push(kind);
            }
            let target = start.and_then(|s| s.target);
            watch.applied = target.clone();
            target
        };
        let targets = StreamTargets {
            input: target(DeviceKind::Input),
            output: target(DeviceKind::Output),
        };
        (targets, missing)
    }

    /// Tells the user that the stored devices of `kinds` are not connected,
    /// unless they were told already.
    pub(super) fn notify_missing_devices(&self, kinds: &[DeviceKind]) {
        let notices: Vec<Notice> = kinds
            .iter()
            .filter(|&&kind| self.devices.watch(kind).borrow_mut().tell_missing())
            .map(|&kind| Notice::Gone(self.device_label(kind)))
            .collect();
        self.show_notices(&notices);
    }

    fn show_notices(&self, notices: &[Notice]) {
        for text in notice_texts(notices) {
            self.toast(&text);
        }
    }

    /// The name of the device of `kind` for messages.
    pub(super) fn device_label(&self, kind: DeviceKind) -> String {
        if let Some(label) = self.devices.watch(kind).borrow().label.clone() {
            return label;
        }
        setting(&self.config.borrow().audio, kind)
            .map(|s| s.label.clone().unwrap_or_else(|| s.node.clone()))
            .unwrap_or_else(|| "the chosen device".to_string())
    }

    fn poll_devices(self: &Rc<Self>) {
        if !self.devices.received.get() {
            return;
        }
        let now = Instant::now();
        let notices: Vec<Notice> = KINDS
            .into_iter()
            .filter_map(|kind| self.poll_device(kind, now))
            .collect();
        self.show_notices(&notices);
    }

    /// Feeds the presence of the stored device of `kind` and moves the
    /// stream once a change has settled, or back to the device after a gap
    /// too short to settle. Returns the notice to show for a settled change
    /// during a session.
    fn poll_device(self: &Rc<Self>, kind: DeviceKind, now: Instant) -> Option<Notice> {
        let stored = setting(&self.config.borrow().audio, kind).cloned()?;
        let list = self.devices.list.borrow();
        let found = resolve(kind, &stored.node, stored.device.as_deref(), &list);
        if let Some(device) = found
            && stored.label.as_deref() != Some(device.label.as_str())
        {
            if let Some(setting) = setting_mut(&mut self.config.borrow_mut().audio, kind) {
                setting.label = Some(device.label.clone());
            }
            self.save_config_later();
        }
        let name = stored.label.as_deref().unwrap_or(&stored.node);
        let mut watch = self.devices.watch(kind).borrow_mut();
        let relink = watch.relink(found);
        let notice = watch.update(found, name, now);
        let wanted = watch.wanted(found);
        let conn = self.conn.borrow();
        let engine = conn.as_ref().and_then(|c| c.engine.as_ref())?;
        if let Some(target) = wanted
            && target != watch.applied
        {
            engine.set_target(kind, target.clone());
            watch.applied = target;
        } else if let Some(node) = relink {
            engine.set_target(kind, Some(node.clone()));
            watch.applied = Some(node);
        }
        if let Some(notice) = &notice {
            watch.shown(notice);
        }
        notice
    }

    /// Stores a choice from Preferences and applies it to a running session.
    fn choose_device(self: &Rc<Self>, kind: DeviceKind, choice: Option<DeviceSetting>) {
        *setting_mut(&mut self.config.borrow_mut().audio, kind) = choice.clone();
        self.save_config_later();
        let list = self.devices.list.borrow();
        let found = choice
            .as_ref()
            .and_then(|s| resolve(kind, &s.node, s.device.as_deref(), &list));
        let target = found.map(|d| d.node_name.clone());
        let mut watch = self.devices.watch(kind).borrow_mut();
        watch.reset(found);
        if let Some(engine) = self.conn.borrow().as_ref().and_then(|c| c.engine.as_ref()) {
            engine.set_target(kind, target.clone());
            watch.applied = target;
        }
    }

    /// A combo row listing the devices of `kind`, kept up to date while it
    /// exists.
    pub(super) fn device_row(self: &Rc<Self>, kind: DeviceKind) -> adw::ComboRow {
        let row = adw::ComboRow::builder()
            .title(match kind {
                DeviceKind::Input => "Microphone",
                DeviceKind::Output => "Output",
            })
            .build();
        self.fill_device_row(&row, kind);
        let weak = Rc::downgrade(self);
        row.connect_selected_notify(move |row| {
            let Some(app) = weak.upgrade() else { return };
            if app.devices.updating.get() {
                return;
            }
            let choice = choice_at(kind, row.selected() as usize, &app.devices.list.borrow());
            match choice {
                Choice::Default => app.choose_device(kind, None),
                Choice::Device(setting) => app.choose_device(kind, Some(setting)),
                Choice::Keep => return,
            }
            // Not from within the row's own signal: the rebuild swaps its model.
            let weak = Rc::downgrade(&app);
            glib::idle_add_local_once(move || {
                if let Some(app) = weak.upgrade() {
                    app.refresh_device_rows();
                }
            });
        });
        self.devices.rows.borrow_mut().push((kind, row.downgrade()));
        row
    }

    fn fill_device_row(&self, row: &adw::ComboRow, kind: DeviceKind) {
        let (labels, selected) = {
            let config = self.config.borrow();
            let watch = self.devices.watch(kind).borrow();
            device_rows(
                kind,
                setting(&config.audio, kind),
                watch.label.as_deref(),
                &self.devices.list.borrow(),
            )
        };
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        self.devices.updating.set(true);
        row.set_model(Some(&gtk::StringList::new(&labels)));
        row.set_selected(selected as u32);
        self.devices.updating.set(false);
        row.set_subtitle(device_subtitle(kind, selected, &self.devices.list.borrow()));
    }

    fn refresh_device_rows(&self) {
        let rows: Vec<(DeviceKind, adw::ComboRow)> = {
            let mut rows = self.devices.rows.borrow_mut();
            rows.retain(|(_, row)| row.upgrade().is_some());
            rows.iter()
                .filter_map(|(kind, row)| Some((*kind, row.upgrade()?)))
                .collect()
        };
        for (kind, row) in rows {
            self.fill_device_row(&row, kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brabbel_audio::devices::DEBOUNCE;

    fn dev(kind: DeviceKind, node: &str, device: Option<&str>, label: &str) -> AudioDevice {
        AudioDevice {
            kind,
            node_name: node.into(),
            device_name: device.map(Into::into),
            label: label.into(),
        }
    }

    fn setting(node: &str, device: Option<&str>) -> DeviceSetting {
        DeviceSetting {
            node: node.into(),
            device: device.map(Into::into),
            label: None,
        }
    }

    fn labelled(node: &str, label: &str) -> DeviceSetting {
        DeviceSetting {
            label: Some(label.into()),
            ..setting(node, None)
        }
    }

    fn list() -> Vec<AudioDevice> {
        vec![
            dev(DeviceKind::Input, "mic.a", Some("card.a"), "Mic A"),
            dev(DeviceKind::Input, "mic.b", None, "Mic B"),
            dev(DeviceKind::Output, "out.a", Some("card.a"), "Speakers"),
        ]
    }

    #[test]
    fn missing_choice_resolves_to_default() {
        let stored = setting("mic.gone", Some("card.gone"));
        assert_eq!(
            effective_target(DeviceKind::Input, Some(&stored), &list()),
            None
        );
        assert_eq!(effective_target(DeviceKind::Input, None, &list()), None);
        let present = setting("mic.b", None);
        assert_eq!(
            effective_target(DeviceKind::Input, Some(&present), &list()).as_deref(),
            Some("mic.b")
        );
        // A renamed node is found by its device.
        let renamed = setting("out.old", Some("card.a"));
        assert_eq!(
            effective_target(DeviceKind::Output, Some(&renamed), &list()).as_deref(),
            Some("out.a")
        );
    }

    #[test]
    fn rows_list_default_first_and_missing_entry() {
        let (rows, selected) = device_rows(DeviceKind::Input, None, None, &list());
        assert_eq!(rows, ["System default", "Mic A", "Mic B"]);
        assert_eq!(selected, 0);

        let chosen = setting("mic.b", None);
        let (rows, selected) = device_rows(DeviceKind::Input, Some(&chosen), None, &list());
        assert_eq!(rows, ["System default", "Mic A", "Mic B"]);
        assert_eq!(selected, 2);

        let gone = setting("mic.gone", None);
        let (rows, selected) =
            device_rows(DeviceKind::Input, Some(&gone), Some("Headset"), &list());
        assert_eq!(
            rows,
            [
                "System default",
                "Mic A",
                "Mic B",
                "Headset (not connected)"
            ]
        );
        assert_eq!(selected, 3);
        let (rows, selected) = device_rows(DeviceKind::Output, Some(&gone), None, &[]);
        assert_eq!(rows, ["System default", "mic.gone (not connected)"]);
        assert_eq!(selected, 1);

        // After a restart the stored label names it; a label seen since wins.
        let stored = labelled("mic.gone", "USB Mic");
        let (rows, _) = device_rows(DeviceKind::Input, Some(&stored), None, &[]);
        assert_eq!(rows, ["System default", "USB Mic (not connected)"]);
        let (rows, _) = device_rows(DeviceKind::Input, Some(&stored), Some("Seen"), &[]);
        assert_eq!(rows, ["System default", "Seen (not connected)"]);
    }

    #[test]
    fn subtitle_shows_a_missing_choice() {
        let list = list();
        let gone = setting("mic.gone", None);
        let (_, selected) = device_rows(DeviceKind::Input, Some(&gone), None, &list);
        assert_eq!(
            device_subtitle(DeviceKind::Input, selected, &list),
            "Not connected — using the system default"
        );
        let present = setting("mic.b", None);
        let (_, selected) = device_rows(DeviceKind::Input, Some(&present), None, &list);
        assert_eq!(device_subtitle(DeviceKind::Input, selected, &list), "");
        let (_, selected) = device_rows(DeviceKind::Input, None, None, &list);
        assert_eq!(device_subtitle(DeviceKind::Input, selected, &list), "");
    }

    #[test]
    fn rows_map_back_to_choices() {
        let list = list();
        assert_eq!(choice_at(DeviceKind::Input, 0, &list), Choice::Default);
        assert_eq!(
            choice_at(DeviceKind::Input, 2, &list),
            Choice::Device(labelled("mic.b", "Mic B"))
        );
        assert_eq!(
            choice_at(DeviceKind::Output, 1, &list),
            Choice::Device(DeviceSetting {
                node: "out.a".into(),
                device: Some("card.a".into()),
                label: Some("Speakers".into()),
            })
        );
        // The "(not connected)" row, or no selection.
        assert_eq!(choice_at(DeviceKind::Output, 2, &list), Choice::Keep);
        assert_eq!(
            choice_at(
                DeviceKind::Output,
                gtk::INVALID_LIST_POSITION as usize,
                &list
            ),
            Choice::Keep
        );
    }

    #[test]
    fn settled_changes_give_one_notice_each() {
        let list = list();
        let stored = setting("mic.a", None);
        let found = |devices: &[AudioDevice]| {
            resolve(DeviceKind::Input, &stored.node, None, devices).cloned()
        };
        let t0 = Instant::now();
        let mut watch = Watch::default();
        assert_eq!(watch.update(found(&list).as_ref(), "mic.a", t0), None);
        assert_eq!(
            watch.wanted(found(&list).as_ref()),
            Some(Some("mic.a".into()))
        );

        // Gone briefly: no notice, and the stream is left alone.
        assert_eq!(
            watch.update(None, "mic.a", t0 + Duration::from_secs(1)),
            None
        );
        assert_eq!(watch.wanted(None), None);
        let back = t0 + Duration::from_millis(1500);
        assert_eq!(watch.update(found(&list).as_ref(), "mic.a", back), None);

        // Gone for good: falls back to the default with the last label.
        let gone = t0 + Duration::from_secs(5);
        assert_eq!(watch.update(None, "mic.a", gone), None);
        assert_eq!(
            watch.update(None, "mic.a", gone + DEBOUNCE),
            Some(Notice::Gone("Mic A".into()))
        );
        assert_eq!(watch.wanted(None), Some(None));
        assert_eq!(watch.update(None, "mic.a", gone + DEBOUNCE * 2), None);

        let again = gone + DEBOUNCE * 3;
        assert_eq!(watch.update(found(&list).as_ref(), "mic.a", again), None);
        assert_eq!(watch.wanted(found(&list).as_ref()), Some(None));
        assert_eq!(
            watch.update(found(&list).as_ref(), "mic.a", again + DEBOUNCE),
            Some(Notice::Back("Mic A".into()))
        );
        assert_eq!(
            watch.wanted(found(&list).as_ref()),
            Some(Some("mic.a".into()))
        );
    }

    #[test]
    fn start_target_follows_the_settled_view() {
        let list = list();
        let stored = setting("mic.a", None);
        let t0 = Instant::now();

        // Before the first list: the current match.
        let watch = Watch::default();
        assert_eq!(
            watch
                .start_target(DeviceKind::Input, &stored, &list)
                .target
                .as_deref(),
            Some("mic.a")
        );

        // Just appeared, not settled: start on the default, so the settled
        // change moves the stream once.
        let mut watch = Watch::default();
        watch.reset(None);
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        assert_eq!(watch.update(mic, "mic.a", t0), None);
        assert_eq!(
            watch.start_target(DeviceKind::Input, &stored, &list).target,
            None
        );
        assert_eq!(
            watch.update(mic, "mic.a", t0 + DEBOUNCE),
            Some(Notice::Back("Mic A".into()))
        );
        assert_eq!(
            watch
                .start_target(DeviceKind::Input, &stored, &list)
                .target
                .as_deref(),
            Some("mic.a")
        );

        // Just disappeared, not settled: no node to target, so the default.
        assert_eq!(watch.update(None, "mic.a", t0 + DEBOUNCE * 2), None);
        assert_eq!(
            watch.start_target(DeviceKind::Input, &stored, &[]).target,
            None
        );
    }

    #[test]
    fn start_reports_a_missing_stored_device() {
        let list = list();
        let stored = setting("mic.a", None);
        let gone = setting("mic.gone", None);
        let t0 = Instant::now();

        // Before any presence was tracked.
        let watch = Watch::default();
        let start = watch.start_target(DeviceKind::Input, &gone, &list);
        assert_eq!((start.target, start.missing), (None, true));
        let start = watch.start_target(DeviceKind::Input, &stored, &list);
        assert_eq!(
            (start.target.as_deref(), start.missing),
            (Some("mic.a"), false)
        );

        // Settled as gone.
        let mut watch = Watch::default();
        watch.reset(None);
        let start = watch.start_target(DeviceKind::Input, &gone, &list);
        assert_eq!((start.target, start.missing), (None, true));

        // Just appeared, not settled: the default, but not missing.
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        watch.update(mic, "mic.a", t0);
        let start = watch.start_target(DeviceKind::Input, &stored, &list);
        assert_eq!((start.target, start.missing), (None, false));

        // Just disappeared, not settled: its own notice follows once settled.
        watch.update(mic, "mic.a", t0 + DEBOUNCE);
        watch.update(None, "mic.a", t0 + DEBOUNCE * 2);
        let start = watch.start_target(DeviceKind::Input, &stored, &[]);
        assert_eq!((start.target, start.missing), (None, false));
    }

    #[test]
    fn quick_return_relinks_without_notice() {
        let list = list();
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        let t0 = Instant::now();
        let mut watch = Watch::default();
        assert_eq!(watch.relink(mic), None);
        watch.update(mic, "mic.a", t0);

        // Steady presence: nothing to do.
        for later in [t0, t0 + DEBOUNCE, t0 + DEBOUNCE * 2] {
            assert_eq!(watch.relink(mic), None);
            assert_eq!(watch.update(mic, "mic.a", later), None);
        }

        // Gone for 0.5 s: the session manager may have moved the stream, so
        // the node is given again, silently.
        let gone = t0 + DEBOUNCE * 3;
        assert_eq!(watch.relink(None), None);
        assert_eq!(watch.update(None, "mic.a", gone), None);
        assert_eq!(watch.relink(mic).as_deref(), Some("mic.a"));
        let back = gone + Duration::from_millis(500);
        assert_eq!(watch.update(mic, "mic.a", back), None);
        assert_eq!(watch.relink(mic), None);
        assert_eq!(watch.update(mic, "mic.a", back + DEBOUNCE), None);
    }

    #[test]
    fn return_after_settled_absence_is_left_to_the_debounce() {
        let list = list();
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        let t0 = Instant::now();
        let mut watch = Watch::default();
        watch.reset(None);
        assert_eq!(watch.relink(None), None);
        assert_eq!(watch.relink(mic), None);
        assert_eq!(watch.update(mic, "mic.a", t0), None);
        assert_eq!(watch.wanted(mic), Some(None));
    }

    #[test]
    fn renamed_node_is_retargeted_without_notice() {
        let t0 = Instant::now();
        let old = dev(
            DeviceKind::Output,
            "bluez_output.AA.1",
            Some("bluez_card.AA"),
            "Headset",
        );
        let mut watch = Watch::default();
        watch.reset(Some(&old));
        watch.applied = Some(old.node_name.clone());

        let new = dev(
            DeviceKind::Output,
            "bluez_output.AA.a2dp-sink",
            Some("bluez_card.AA"),
            "Headset",
        );
        let stored = setting("bluez_output.AA.1", Some("bluez_card.AA"));
        let list = [new];
        let found = resolve(
            DeviceKind::Output,
            &stored.node,
            stored.device.as_deref(),
            &list,
        );
        for later in [t0, t0 + DEBOUNCE, t0 + DEBOUNCE * 2] {
            assert_eq!(watch.update(found, &stored.node, later), None);
        }
        assert_eq!(
            watch.wanted(found),
            Some(Some("bluez_output.AA.a2dp-sink".into()))
        );
    }

    #[test]
    fn notices_name_the_node_without_a_label() {
        let t0 = Instant::now();
        let mut watch = Watch::default();
        watch.reset(None);
        assert_eq!(watch.update(None, "mic.x", t0), None);
        let mic = dev(DeviceKind::Input, "mic.x", None, "Mic X");
        assert_eq!(watch.update(Some(&mic), "mic.x", t0), None);
        assert_eq!(
            watch.update(Some(&mic), "mic.x", t0 + DEBOUNCE),
            Some(Notice::Back("Mic X".into()))
        );
        let mut fresh = Watch::default();
        fresh.reset(Some(&mic));
        fresh.label = None;
        fresh.update(None, "mic.x", t0);
        assert_eq!(
            fresh.update(None, "mic.x", t0 + DEBOUNCE),
            Some(Notice::Gone("mic.x".into()))
        );
    }

    #[test]
    fn notices_at_once_give_one_text_per_kind() {
        let gone = |label: &str| Notice::Gone(label.into());
        let back = |label: &str| Notice::Back(label.into());
        assert_eq!(
            notice_texts(&[gone("Headset Mic"), gone("Headset Speakers")]),
            ["Headset Mic and Headset Speakers not connected; using the system default"]
        );
        assert_eq!(
            notice_texts(&[back("Headset Mic"), back("Headset Speakers")]),
            ["Using Headset Mic and Headset Speakers again"]
        );
        assert_eq!(
            notice_texts(&[gone("Headset"), gone("Headset")]),
            ["Headset not connected; using the system default"]
        );
        assert_eq!(
            notice_texts(&[back("Headset"), back("Headset")]),
            ["Using Headset again"]
        );
        assert_eq!(
            notice_texts(&[back("Speakers"), gone("Mic")]),
            [
                "Mic not connected; using the system default",
                "Using Speakers again"
            ]
        );
        assert!(notice_texts(&[]).is_empty());
    }

    #[test]
    fn single_notices_keep_their_texts() {
        assert_eq!(
            notice_texts(&[Notice::Gone("Headset".into())]),
            ["Headset not connected; using the system default"]
        );
        assert_eq!(
            notice_texts(&[Notice::Back("Headset".into())]),
            ["Using Headset again"]
        );
    }

    #[test]
    fn a_missing_device_is_told_once() {
        let list = list();
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        let t0 = Instant::now();

        // Missing at the first connect, then at each automatic reconnect.
        let mut watch = Watch::default();
        watch.reset(None);
        assert!(watch.tell_missing());
        assert!(!watch.tell_missing());

        // Back during a session, then gone again: the poll tells it.
        watch.update(mic, "mic.a", t0);
        let back = watch.update(mic, "mic.a", t0 + DEBOUNCE).unwrap();
        watch.shown(&back);
        watch.update(None, "mic.a", t0 + DEBOUNCE * 2);
        let gone = watch.update(None, "mic.a", t0 + DEBOUNCE * 3).unwrap();
        watch.shown(&gone);
        assert!(!watch.tell_missing());
    }

    #[test]
    fn a_device_gone_between_sessions_is_told_at_the_next_connect() {
        let list = list();
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        let t0 = Instant::now();
        let mut watch = Watch::default();
        watch.reset(mic);
        // The notice of the poll is not shown without a session.
        watch.update(None, "mic.a", t0);
        assert_eq!(
            watch.update(None, "mic.a", t0 + DEBOUNCE),
            Some(Notice::Gone("Mic A".into()))
        );
        assert!(watch.tell_missing());
        assert!(!watch.tell_missing());
    }

    #[test]
    fn presence_or_a_new_choice_forgets_what_was_told() {
        let list = list();
        let mic = resolve(DeviceKind::Input, "mic.a", None, &list);
        let t0 = Instant::now();
        let mut watch = Watch::default();
        watch.reset(None);
        assert!(watch.tell_missing());
        // Back and settled while no session runs, so no notice is shown.
        watch.update(mic, "mic.a", t0);
        assert!(watch.update(mic, "mic.a", t0 + DEBOUNCE).is_some());
        watch.update(None, "mic.a", t0 + DEBOUNCE * 2);
        watch.update(None, "mic.a", t0 + DEBOUNCE * 3);
        assert!(watch.tell_missing());

        // A choice in Preferences starts over.
        watch.reset(None);
        assert!(watch.tell_missing());
    }
}
