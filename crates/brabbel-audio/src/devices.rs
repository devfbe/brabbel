//! Audio device model: which PipeWire nodes are offered, how a stored choice
//! finds its node again, and how presence changes are debounced.
//!
//! Pure logic without PipeWire, so it can be tested directly.

use std::time::{Duration, Instant};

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
/// the same kind, else the first of the same kind with the stored `device.name`.
pub fn resolve<'a>(
    kind: DeviceKind,
    node: &str,
    device: Option<&str>,
    devices: &'a [AudioDevice],
) -> Option<&'a AudioDevice> {
    let of_kind = || devices.iter().filter(|d| d.kind == kind);
    of_kind().find(|d| d.node_name == node).or_else(|| {
        let device = device?;
        of_kind().find(|d| d.device_name.as_deref() == Some(device))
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
}
