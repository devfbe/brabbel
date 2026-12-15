//! Audio device model: which PipeWire nodes are offered, how a stored choice
//! finds its node again, and how presence changes are debounced, plus
//! [`DeviceMonitor`], which watches PipeWire for those nodes.
//!
//! Everything but the monitor thread is pure logic, so it can be tested
//! directly.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use pipewire as pw;

use crate::AudioError;

/// How long a change in presence must hold before it is acted on.
pub const DEBOUNCE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceKind {
    Input,
    Output,
}

#[derive(Clone, PartialEq, Debug)]
pub struct AudioDevice {
    pub kind: DeviceKind,
    pub node_name: String,
    pub device_name: Option<String>,
    pub label: String,
}

/// Turns the properties of a PipeWire node into an offered device, or `None`
/// for nodes brabbel does not offer (other media classes, its own nodes).
pub fn classify(props: &dyn Fn(&str) -> Option<String>) -> Option<AudioDevice> {
    let kind = match props("media.class")?.as_str() {
        "Audio/Source" | "Audio/Source/Virtual" => DeviceKind::Input,
        "Audio/Sink" => DeviceKind::Output,
        _ => return None,
    };
    let node_name = props("node.name")?;
    if node_name.starts_with("brabbel-") || props("application.name").as_deref() == Some("brabbel")
    {
        return None;
    }
    let label = props("node.description")
        .or_else(|| props("node.nick"))
        .unwrap_or_else(|| node_name.clone());
    Some(AudioDevice {
        kind,
        node_name,
        device_name: props("device.name"),
        label,
    })
}

/// Finds the device a stored choice refers to: an exact `node.name` match of
/// the same kind, else the only node of the same kind with the stored
/// `device.name`. Several such nodes (sinks of one card) match none, since
/// any of them could be the wrong one.
pub fn resolve<'a>(
    kind: DeviceKind,
    node: &str,
    device: Option<&str>,
    devices: &'a [AudioDevice],
) -> Option<&'a AudioDevice> {
    let of_kind = || devices.iter().filter(|d| d.kind == kind);
    of_kind().find(|d| d.node_name == node).or_else(|| {
        let device = device?;
        let mut same_device = of_kind().filter(|d| d.device_name.as_deref() == Some(device));
        let only = same_device.next()?;
        same_device.next().is_none().then_some(only)
    })
}

/// Reports a presence change only after it has held for [`DEBOUNCE`].
pub struct Debounce {
    settled: bool,
    pending: Option<Instant>,
}

impl Debounce {
    pub fn new(present: bool) -> Debounce {
        Debounce {
            settled: present,
            pending: None,
        }
    }

    /// Feed the current presence; returns `Some(new_state)` once per settled
    /// change. Callers poll this, so it also works without new events.
    pub fn update(&mut self, present: bool, now: Instant) -> Option<bool> {
        if present == self.settled {
            self.pending = None;
            return None;
        }
        let since = *self.pending.get_or_insert(now);
        if now.duration_since(since) >= DEBOUNCE {
            self.settled = present;
            self.pending = None;
            Some(present)
        } else {
            None
        }
    }
}

/// Offered nodes and the device names they may refer to, by global id.
#[derive(Default)]
struct DeviceTable {
    nodes: HashMap<u32, (AudioDevice, Option<u32>)>,
    device_names: HashMap<u32, String>,
}

impl DeviceTable {
    fn add_node(&mut self, id: u32, props: &dyn Fn(&str) -> Option<String>) {
        if let Some(device) = classify(props) {
            let device_id = props("device.id").and_then(|v| v.parse().ok());
            self.nodes.insert(id, (device, device_id));
        }
    }

    fn add_device(&mut self, id: u32, props: &dyn Fn(&str) -> Option<String>) {
        if let Some(name) = props("device.name") {
            self.device_names.insert(id, name);
        }
    }

    fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.device_names.remove(&id);
    }

    /// Inputs first, then by label, then by `node.name`. Nodes usually carry
    /// only `device.id`, so `device.name` comes from that Device if needed.
    fn list(&self) -> Vec<AudioDevice> {
        let mut list: Vec<AudioDevice> = self
            .nodes
            .values()
            .map(|(device, device_id)| {
                let mut device = device.clone();
                if device.device_name.is_none() {
                    device.device_name =
                        device_id.and_then(|id| self.device_names.get(&id).cloned());
                }
                device
            })
            .collect();
        list.sort_by(|a, b| {
            (a.kind != DeviceKind::Input)
                .cmp(&(b.kind != DeviceKind::Input))
                .then_with(|| a.label.cmp(&b.label))
                .then_with(|| a.node_name.cmp(&b.node_name))
        });
        list
    }
}

struct MonitorState<F> {
    table: DeviceTable,
    synced: bool,
    reported: Option<Vec<AudioDevice>>,
    on_change: F,
}

impl<F: Fn(Vec<AudioDevice>)> MonitorState<F> {
    fn report(&mut self) {
        if !self.synced {
            return;
        }
        let list = self.table.list();
        if self.reported.as_ref() != Some(&list) {
            self.reported = Some(list.clone());
            (self.on_change)(list);
        }
    }

    /// Forgets the globals of a lost connection. The next sync reports the
    /// fresh list, even if it equals the last one.
    fn restart(&mut self) {
        self.table = DeviceTable::default();
        self.synced = false;
        self.reported = None;
    }
}

/// Watches PipeWire for offered input and output devices. When the
/// connection is lost, e.g. because PipeWire restarts, it tries again every
/// [`RECONNECT_DELAY`]. Dropping it stops the thread.
pub struct DeviceMonitor {
    quit: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl DeviceMonitor {
    /// Calls `on_change` on the monitor thread with the full sorted list: once
    /// when the initial registry contents are known, then after each change,
    /// and once more after each reconnect. Fails if PipeWire cannot be
    /// reached now.
    pub fn start(
        on_change: impl Fn(Vec<AudioDevice>) + Send + 'static,
    ) -> Result<DeviceMonitor, AudioError> {
        let (quit_tx, quit_rx) = pw::channel::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("brabbel-devices".into())
            .spawn(move || {
                if let Err(err) = run_monitor(quit_rx, &ready_tx, on_change) {
                    let _ = ready_tx.send(Err(err.to_string()));
                }
            })?;
        let err = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {
                return Ok(DeviceMonitor {
                    quit: quit_tx,
                    thread: Some(thread),
                });
            }
            Ok(Err(err)) => err,
            Err(_) => "no response from PipeWire".into(),
        };
        // Don't join: the thread may still be connecting. It is not leaked,
        // because the queued quit stops its loop once it gets there.
        let _ = quit_tx.send(());
        Err(AudioError::PipeWire(err))
    }
}

impl Drop for DeviceMonitor {
    fn drop(&mut self) {
        let _ = self.quit.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_monitor<F: Fn(Vec<AudioDevice>) + 'static>(
    quit: pw::channel::Receiver<()>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
    on_change: F,
) -> Result<(), pw::Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let state = Rc::new(RefCell::new(MonitorState {
        table: DeviceTable::default(),
        synced: false,
        reported: None,
        on_change,
    }));
    let mut connection = Connection::open(&context, &mainloop, &state)?;

    let stopped = Rc::new(Cell::new(false));
    let _quit = quit.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        let stopped = stopped.clone();
        move |()| {
            stopped.set(true);
            mainloop.quit();
        }
    });
    let wait_over = mainloop.loop_().add_timer({
        let mainloop = mainloop.clone();
        move |_| mainloop.quit()
    });

    let _ = ready.send(Ok(()));
    loop {
        // Until the monitor is dropped or the connection is lost.
        mainloop.run();
        if stopped.get() {
            return Ok(());
        }
        drop(connection);
        state.borrow_mut().restart();
        connection = loop {
            wait_over
                .update_timer(Some(RECONNECT_DELAY), None)
                .into_sync_result()?;
            // Until the monitor is dropped or the wait is over.
            mainloop.run();
            if stopped.get() {
                return Ok(());
            }
            match Connection::open(&context, &mainloop, &state) {
                Ok(connection) => break connection,
                Err(err) => tracing::debug!("PipeWire is not back yet: {err}"),
            }
        };
        tracing::info!("watching audio devices again");
    }
}

/// How long the monitor waits before each attempt to reach PipeWire again.
const RECONNECT_DELAY: Duration = Duration::from_secs(1);

/// One connection to PipeWire. Fields drop in order, so each listener goes
/// before the proxy it listens on.
struct Connection {
    _core_listener: pw::core::Listener,
    _registry_listener: pw::registry::Listener,
    _registry: pw::registry::RegistryRc,
    _core: pw::core::CoreRc,
}

impl Connection {
    /// Connects and reports to `state`. Quits `mainloop` when the connection
    /// is lost.
    fn open<F: Fn(Vec<AudioDevice>) + 'static>(
        context: &pw::context::ContextRc,
        mainloop: &pw::main_loop::MainLoopRc,
        state: &Rc<RefCell<MonitorState<F>>>,
    ) -> Result<Connection, pw::Error> {
        let core = context.connect_rc(None)?;
        let registry = core.get_registry_rc()?;
        let registry_listener = registry
            .add_listener_local()
            .global({
                let state = state.clone();
                move |global| {
                    let Some(props) = global.props else {
                        return;
                    };
                    let get = |key: &str| props.get(key).map(str::to_owned);
                    let mut state = state.borrow_mut();
                    match global.type_ {
                        pw::types::ObjectType::Node => state.table.add_node(global.id, &get),
                        pw::types::ObjectType::Device => state.table.add_device(global.id, &get),
                        _ => return,
                    }
                    state.report();
                }
            })
            .global_remove({
                let state = state.clone();
                move |id| {
                    let mut state = state.borrow_mut();
                    state.table.remove(id);
                    state.report();
                }
            })
            .register();

        // The first report waits for this roundtrip, so it holds every global
        // that existed at start.
        let pending = core.sync(0)?;
        let core_listener = core
            .add_listener_local()
            .done({
                let state = state.clone();
                move |id, seq| {
                    if id == pw::core::PW_ID_CORE && seq == pending {
                        let mut state = state.borrow_mut();
                        state.synced = true;
                        state.report();
                    }
                }
            })
            .error({
                let mainloop = mainloop.clone();
                move |id, _seq, res, message| {
                    if crate::connection_lost(id, res) {
                        tracing::warn!("lost PipeWire while watching devices: {message}");
                        mainloop.quit();
                    }
                }
            })
            .register();

        Ok(Connection {
            _core_listener: core_listener,
            _registry_listener: registry_listener,
            _registry: registry,
            _core: core,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn classify_map(m: &[(&str, &str)]) -> Option<AudioDevice> {
        let map: HashMap<&str, &str> = m.iter().copied().collect();
        classify(&|k| map.get(k).map(|v| v.to_string()))
    }

    fn dev(kind: DeviceKind, node: &str, device: Option<&str>) -> AudioDevice {
        AudioDevice {
            kind,
            node_name: node.into(),
            device_name: device.map(Into::into),
            label: node.into(),
        }
    }

    #[test]
    fn classifies_sources_and_sinks() {
        let src = classify_map(&[
            ("media.class", "Audio/Source"),
            ("node.name", "alsa_input.x"),
            ("node.description", "Mic"),
            ("device.name", "alsa_card.x"),
        ])
        .unwrap();
        assert_eq!(src.kind, DeviceKind::Input);
        assert_eq!(src.label, "Mic");
        assert_eq!(src.device_name.as_deref(), Some("alsa_card.x"));
        let virt = classify_map(&[("media.class", "Audio/Source/Virtual"), ("node.name", "v")]);
        assert_eq!(virt.unwrap().kind, DeviceKind::Input);
        let sink = classify_map(&[("media.class", "Audio/Sink"), ("node.name", "s")]).unwrap();
        assert_eq!(sink.kind, DeviceKind::Output);
        for class in [
            "Audio/Duplex",
            "Stream/Output/Audio",
            "Video/Source",
            "Midi/Bridge",
        ] {
            assert!(classify_map(&[("media.class", class), ("node.name", "n")]).is_none());
        }
    }

    #[test]
    fn skips_own_and_unnamed_nodes() {
        assert!(classify_map(&[("media.class", "Audio/Sink")]).is_none());
        assert!(
            classify_map(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "brabbel-playback")
            ])
            .is_none()
        );
        assert!(
            classify_map(&[
                ("media.class", "Audio/Source"),
                ("node.name", "x"),
                ("application.name", "brabbel"),
            ])
            .is_none()
        );
    }

    #[test]
    fn label_falls_back_to_nick_then_name() {
        let nick = classify_map(&[
            ("media.class", "Audio/Sink"),
            ("node.name", "n"),
            ("node.nick", "Nick"),
        ])
        .unwrap();
        assert_eq!(nick.label, "Nick");
        let name = classify_map(&[("media.class", "Audio/Sink"), ("node.name", "n")]).unwrap();
        assert_eq!(name.label, "n");
    }

    #[test]
    fn matches_by_node_name() {
        let list = [
            dev(DeviceKind::Input, "a", Some("d1")),
            dev(DeviceKind::Input, "b", Some("d2")),
        ];
        let found = resolve(DeviceKind::Input, "b", Some("d1"), &list).unwrap();
        assert_eq!(found.node_name, "b");
    }

    #[test]
    fn matches_by_device_name_when_node_renamed() {
        let list = [dev(
            DeviceKind::Output,
            "bluez_output.AA.a2dp-sink",
            Some("bluez_card.AA"),
        )];
        let found = resolve(
            DeviceKind::Output,
            "bluez_output.AA.1",
            Some("bluez_card.AA"),
            &list,
        )
        .unwrap();
        assert_eq!(found.node_name, "bluez_output.AA.a2dp-sink");
    }

    #[test]
    fn device_name_shared_by_two_sinks_matches_neither() {
        let list = [
            dev(
                DeviceKind::Output,
                "alsa_output.pci.analog-stereo",
                Some("alsa_card.pci"),
            ),
            dev(
                DeviceKind::Output,
                "alsa_output.pci.hdmi-stereo",
                Some("alsa_card.pci"),
            ),
            dev(
                DeviceKind::Input,
                "alsa_input.pci.analog-stereo",
                Some("alsa_card.pci"),
            ),
        ];
        let stored = "alsa_output.pci.analog-surround-51";
        assert!(resolve(DeviceKind::Output, stored, Some("alsa_card.pci"), &list).is_none());
        // The source is the only input of that card, so it still matches.
        let input = resolve(DeviceKind::Input, "gone", Some("alsa_card.pci"), &list).unwrap();
        assert_eq!(input.node_name, "alsa_input.pci.analog-stereo");
        // An exact node.name match is unaffected.
        let exact = resolve(
            DeviceKind::Output,
            "alsa_output.pci.hdmi-stereo",
            Some("alsa_card.pci"),
            &list,
        )
        .unwrap();
        assert_eq!(exact.node_name, "alsa_output.pci.hdmi-stereo");
    }

    #[test]
    fn does_not_match_other_kind() {
        let list = [dev(DeviceKind::Input, "a", Some("d"))];
        assert!(resolve(DeviceKind::Output, "a", Some("d"), &list).is_none());
    }

    #[test]
    fn missing_device_resolves_none() {
        let list = [dev(DeviceKind::Input, "a", None)];
        assert!(resolve(DeviceKind::Input, "x", None, &list).is_none());
        assert!(resolve(DeviceKind::Input, "x", Some("d"), &list).is_none());
        assert!(resolve(DeviceKind::Input, "x", None, &[]).is_none());
    }

    #[test]
    fn debounce_ignores_flapping() {
        let t0 = Instant::now();
        let mut d = Debounce::new(true);
        assert_eq!(d.update(false, t0), None);
        assert_eq!(d.update(false, t0 + Duration::from_millis(1500)), None);
        assert_eq!(d.update(true, t0 + Duration::from_millis(1900)), None);
        // The cancelled blip must not count towards a later change.
        assert_eq!(d.update(false, t0 + Duration::from_millis(2500)), None);
        assert_eq!(d.update(true, t0 + Duration::from_millis(5000)), None);
    }

    #[test]
    fn debounce_reports_after_two_seconds() {
        let t0 = Instant::now();
        let mut d = Debounce::new(true);
        assert_eq!(d.update(false, t0), None);
        assert_eq!(d.update(false, t0 + DEBOUNCE), Some(false));
        assert_eq!(d.update(false, t0 + DEBOUNCE * 2), None);
        assert_eq!(d.update(true, t0 + DEBOUNCE * 2), None);
        assert_eq!(d.update(true, t0 + DEBOUNCE * 3), Some(true));
    }

    fn props<'a>(m: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            m.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn table_sorts_inputs_first_then_label_then_node() {
        let mut t = DeviceTable::default();
        t.add_node(
            1,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "s"),
                ("node.description", "A"),
            ]),
        );
        t.add_node(
            2,
            &props(&[
                ("media.class", "Audio/Source"),
                ("node.name", "z"),
                ("node.description", "B"),
            ]),
        );
        t.add_node(
            3,
            &props(&[
                ("media.class", "Audio/Source"),
                ("node.name", "y"),
                ("node.description", "B"),
            ]),
        );
        t.add_node(
            4,
            &props(&[
                ("media.class", "Audio/Source"),
                ("node.name", "x"),
                ("node.description", "C"),
            ]),
        );
        t.add_node(
            5,
            &props(&[("media.class", "Stream/Output/Audio"), ("node.name", "app")]),
        );
        let names: Vec<_> = t.list().into_iter().map(|d| d.node_name).collect();
        assert_eq!(names, ["y", "z", "x", "s"]);
    }

    #[test]
    fn table_takes_device_name_from_device_in_any_order() {
        let mut t = DeviceTable::default();
        t.add_node(
            10,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "bluez_output.AA.1"),
                ("device.id", "7"),
            ]),
        );
        assert_eq!(t.list()[0].device_name, None);
        t.add_device(7, &props(&[("device.name", "bluez_card.AA")]));
        assert_eq!(t.list()[0].device_name.as_deref(), Some("bluez_card.AA"));
        t.add_device(8, &props(&[("device.name", "alsa_card.x")]));
        t.add_node(
            11,
            &props(&[
                ("media.class", "Audio/Source"),
                ("node.name", "mic"),
                ("device.id", "8"),
            ]),
        );
        assert_eq!(t.list()[0].device_name.as_deref(), Some("alsa_card.x"));
    }

    #[test]
    fn table_prefers_device_name_on_node() {
        let mut t = DeviceTable::default();
        t.add_device(7, &props(&[("device.name", "from_device")]));
        t.add_node(
            10,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "n"),
                ("device.name", "from_node"),
                ("device.id", "7"),
            ]),
        );
        assert_eq!(t.list()[0].device_name.as_deref(), Some("from_node"));
    }

    #[test]
    fn table_remove_drops_nodes_and_devices() {
        let mut t = DeviceTable::default();
        t.add_device(7, &props(&[("device.name", "card")]));
        t.add_node(
            10,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "n"),
                ("device.id", "7"),
            ]),
        );
        t.remove(7);
        assert_eq!(t.list()[0].device_name, None);
        t.remove(10);
        assert!(t.list().is_empty());
        t.remove(99);
    }

    #[test]
    fn monitor_reports_after_sync_and_only_on_change() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut state = MonitorState {
            table: DeviceTable::default(),
            synced: false,
            reported: None,
            on_change: {
                let calls = calls.clone();
                move |list: Vec<AudioDevice>| calls.borrow_mut().push(list)
            },
        };
        state.report();
        state.table.add_node(
            10,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "n"),
                ("device.id", "7"),
            ]),
        );
        state.report();
        assert!(calls.borrow().is_empty());

        state.table.remove(10);
        state.synced = true;
        state.report();
        assert_eq!(*calls.borrow(), [Vec::<AudioDevice>::new()]);

        state.report();
        state.table.remove(99);
        state.report();
        assert_eq!(calls.borrow().len(), 1);

        state.table.add_node(
            10,
            &props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "n"),
                ("device.id", "7"),
            ]),
        );
        state.report();
        assert_eq!(calls.borrow().len(), 2);
        state
            .table
            .add_device(7, &props(&[("device.name", "card")]));
        state.report();
        state.report();
        let calls = calls.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2][0].device_name.as_deref(), Some("card"));
    }

    #[test]
    fn monitor_reports_the_fresh_list_after_a_reconnect() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let mut state = MonitorState {
            table: DeviceTable::default(),
            synced: false,
            reported: None,
            on_change: {
                let calls = calls.clone();
                move |list: Vec<AudioDevice>| calls.borrow_mut().push(list)
            },
        };
        let sink = props(&[("media.class", "Audio/Sink"), ("node.name", "n")]);
        state.table.add_node(10, &sink);
        state.synced = true;
        state.report();
        assert_eq!(calls.borrow().len(), 1);

        // The new connection gives new ids; nothing is reported before its
        // sync, then the same list is reported again.
        state.restart();
        state.table.add_node(31, &sink);
        state.report();
        assert_eq!(calls.borrow().len(), 1);
        state.synced = true;
        state.report();
        let calls = calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1], calls[0]);
    }
}
