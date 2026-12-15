//! PipeWire capture and playback streams (ADR 0005).
//!
//! The process callbacks only copy samples between PipeWire buffers and the
//! lock-free ring buffers; they never block, lock or allocate.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use pipewire as pw;
use pw::spa;
use pw::spa::pod::Pod;
use rtrb::{Consumer, Producer};

use crate::SAMPLE_RATE;
use crate::devices::DeviceKind;
use crate::engine::AudioEvent;

const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();

/// Counters the backend shares with the audio worker.
#[derive(Debug, Default)]
pub(crate) struct BackendStats {
    /// Playback callbacks that found too few samples.
    pub underruns: AtomicU32,
    /// Capture samples dropped because the worker fell behind.
    pub overruns: AtomicU32,
}

pub(crate) enum BackendCommand {
    Quit,
    /// Reconnects one stream to the node with this `node.name`, or without a
    /// target for `None`.
    Retarget(DeviceKind, Option<String>),
}

/// Where the streams connect when the backend starts.
#[derive(Debug, Default, Clone)]
pub struct StreamTargets {
    pub input: Option<String>,
    pub output: Option<String>,
}

pub(crate) struct BackendParts {
    pub capture: Producer<f32>,
    pub playback: Consumer<f32>,
    pub stats: Arc<BackendStats>,
    pub targets: StreamTargets,
    pub commands: pw::channel::Receiver<BackendCommand>,
    pub events: crossbeam_channel::Sender<AudioEvent>,
    pub ready: std::sync::mpsc::Sender<Result<(), String>>,
}

/// Runs the PipeWire main loop until `BackendCommand::Quit` arrives.
pub(crate) fn run(parts: BackendParts) {
    let ready = parts.ready.clone();
    if let Err(err) = run_inner(parts) {
        let _ = ready.send(Err(err.to_string()));
    }
}

fn run_inner(parts: BackendParts) -> Result<(), pw::Error> {
    let BackendParts {
        capture,
        playback,
        stats,
        targets,
        commands,
        events,
        ready,
    } = parts;

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let capture_data = CaptureData {
        ring: Rc::new(RefCell::new(capture)),
        stats: stats.clone(),
    };
    let playback_data = PlaybackData {
        ring: Rc::new(RefCell::new(playback)),
        stats,
    };
    let capture_stream =
        open_with_fallback(&core, targets.input.as_deref(), &capture_data, &events)?;
    let playback_stream =
        open_with_fallback(&core, targets.output.as_deref(), &playback_data, &events)?;
    let streams = Rc::new(RefCell::new(Streams {
        capture: Some(capture_stream),
        playback: Some(playback_stream),
        capture_data,
        playback_data,
        core,
        events,
    }));

    let _commands = commands.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        let streams = streams.clone();
        move |command| match command {
            BackendCommand::Quit => mainloop.quit(),
            BackendCommand::Retarget(kind, node) => {
                streams.borrow_mut().retarget(kind, node.as_deref())
            }
        }
    });

    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
}

/// The properties a stream of `kind` is created with. `target.object` is
/// only present when a target is set; without it the session manager links
/// the stream to the default device and follows changes of the default.
fn stream_props(kind: DeviceKind, target: Option<&str>) -> Vec<(&'static str, String)> {
    let (category, name, description) = match kind {
        DeviceKind::Input => ("Capture", CAPTURE_NAME, "brabbel microphone"),
        DeviceKind::Output => ("Playback", PLAYBACK_NAME, "brabbel voice"),
    };
    let mut props = vec![
        (*pw::keys::MEDIA_TYPE, "Audio".to_owned()),
        (*pw::keys::MEDIA_CATEGORY, category.to_owned()),
        (*pw::keys::MEDIA_ROLE, "Communication".to_owned()),
        (*pw::keys::APP_NAME, "brabbel".to_owned()),
        (*pw::keys::NODE_NAME, name.to_owned()),
        (*pw::keys::NODE_DESCRIPTION, description.to_owned()),
        (
            *pw::keys::NODE_LATENCY,
            format!("{}/{SAMPLE_RATE}", crate::FRAME),
        ),
    ];
    if let Some(target) = target {
        props.push((*pw::keys::TARGET_OBJECT, target.to_owned()));
    }
    props
}

const CAPTURE_NAME: &str = "brabbel-capture";
const PLAYBACK_NAME: &str = "brabbel-playback";

// The ring buffer ends are shared through `Rc<RefCell<…>>` so that a stream
// can be recreated with the same ring. Only the process callback borrows the
// `RefCell`; the main loop only clones or drops the `Rc`, and does that only
// while no stream holding that ring is connected.
#[derive(Clone)]
struct CaptureData {
    ring: Rc<RefCell<Producer<f32>>>,
    stats: Arc<BackendStats>,
}

#[derive(Clone)]
struct PlaybackData {
    ring: Rc<RefCell<Consumer<f32>>>,
    stats: Arc<BackendStats>,
}

trait StreamData: Clone + 'static {
    const KIND: DeviceKind;
    fn process(stream: &pw::stream::Stream, data: &mut Self);
}

impl StreamData for CaptureData {
    const KIND: DeviceKind = DeviceKind::Input;

    fn process(stream: &pw::stream::Stream, data: &mut Self) {
        let Ok(mut producer) = data.ring.try_borrow_mut() else {
            return;
        };
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let Some(data_buf) = buffer.datas_mut().first_mut() else {
            return;
        };
        let offset = data_buf.chunk().offset() as usize;
        let size = data_buf.chunk().size() as usize;
        let Some(bytes) = data_buf.data() else { return };
        let end = (offset + size).min(bytes.len());
        let (samples, _) = bytes[offset.min(end)..end].as_chunks::<SAMPLE_BYTES>();
        let wanted = samples.len();
        let free = producer.slots().min(wanted);
        if free < wanted {
            data.stats
                .overruns
                .fetch_add((wanted - free) as u32, Ordering::Relaxed);
        }
        if let Ok(chunk) = producer.write_chunk_uninit(free) {
            chunk.fill_from_iter(samples.iter().map(|s| f32::from_le_bytes(*s)));
        }
    }
}

impl StreamData for PlaybackData {
    const KIND: DeviceKind = DeviceKind::Output;

    fn process(stream: &pw::stream::Stream, data: &mut Self) {
        let Ok(mut consumer) = data.ring.try_borrow_mut() else {
            return;
        };
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        let requested = buffer.requested() as usize;
        let Some(data_buf) = buffer.datas_mut().first_mut() else {
            return;
        };
        let Some(bytes) = data_buf.data() else { return };
        let mut frames = bytes.len() / SAMPLE_BYTES;
        if requested > 0 {
            frames = frames.min(requested);
        }
        let available = consumer.slots().min(frames);
        if available < frames {
            data.stats.underruns.fetch_add(1, Ordering::Relaxed);
        }
        let out = &mut bytes[..frames * SAMPLE_BYTES];
        let mut written = 0;
        if let Ok(chunk) = consumer.read_chunk(available) {
            let (a, b) = chunk.as_slices();
            for (dst, s) in out
                .as_chunks_mut::<SAMPLE_BYTES>()
                .0
                .iter_mut()
                .zip(a.iter().chain(b))
            {
                *dst = s.to_le_bytes();
                written += 1;
            }
            chunk.commit_all();
        }
        out[written * SAMPLE_BYTES..].fill(0);
        let chunk = data_buf.chunk_mut();
        *chunk.offset_mut() = 0;
        *chunk.stride_mut() = SAMPLE_BYTES as i32;
        *chunk.size_mut() = (frames * SAMPLE_BYTES) as u32;
    }
}

/// A connected stream with its listener.
struct OpenStream<D: 'static> {
    // Dropped before `stream`, after `drop` has disconnected it.
    _listener: pw::stream::StreamListener<D>,
    stream: pw::stream::StreamRc,
}

impl<D> Drop for OpenStream<D> {
    fn drop(&mut self) {
        // Disconnecting waits for the data thread, so the process callback
        // has stopped before the listener and its ring are released.
        let _ = self.stream.disconnect();
    }
}

fn open_stream<D: StreamData>(
    core: &pw::core::CoreRc,
    target: Option<&str>,
    data: &D,
) -> Result<OpenStream<D>, pw::Error> {
    let mut props = pw::properties::PropertiesBox::new();
    for (key, value) in stream_props(D::KIND, target) {
        props.insert(key, value);
    }
    let (name, direction) = match D::KIND {
        DeviceKind::Input => (CAPTURE_NAME, spa::utils::Direction::Input),
        DeviceKind::Output => (PLAYBACK_NAME, spa::utils::Direction::Output),
    };
    let stream = pw::stream::StreamRc::new(core.clone(), name, props)?;
    let listener = stream
        .add_local_listener_with_user_data(data.clone())
        .process(D::process)
        .register()?;
    let open = OpenStream {
        _listener: listener,
        stream,
    };
    let format = format_pod();
    open.stream.connect(
        direction,
        None,
        pw::stream::StreamFlags::AUTOCONNECT
            | pw::stream::StreamFlags::MAP_BUFFERS
            | pw::stream::StreamFlags::RT_PROCESS,
        &mut [Pod::from_bytes(&format).expect("valid format pod")],
    )?;
    Ok(open)
}

/// Opens a stream to `target`; if that fails, reports `TargetFailed` and
/// opens it without a target.
fn open_with_fallback<D: StreamData>(
    core: &pw::core::CoreRc,
    target: Option<&str>,
    data: &D,
    events: &crossbeam_channel::Sender<AudioEvent>,
) -> Result<OpenStream<D>, pw::Error> {
    match open_stream(core, target, data) {
        Ok(open) => Ok(open),
        Err(err) if target.is_some() => {
            tracing::warn!(
                "could not connect {:?} stream to {target:?}: {err}",
                D::KIND
            );
            let _ = events.send(AudioEvent::TargetFailed(D::KIND));
            open_stream(core, None, data)
        }
        Err(err) => Err(err),
    }
}

struct Streams {
    // Dropped before the ring data below.
    capture: Option<OpenStream<CaptureData>>,
    playback: Option<OpenStream<PlaybackData>>,
    capture_data: CaptureData,
    playback_data: PlaybackData,
    core: pw::core::CoreRc,
    events: crossbeam_channel::Sender<AudioEvent>,
}

impl Streams {
    /// Replaces one stream with a new one connected to `target`. The bindings
    /// offer no safe `pw_stream_update_properties`, so the stream is
    /// recreated from `stream_props`; the ring and the other stream stay.
    fn retarget(&mut self, kind: DeviceKind, target: Option<&str>) {
        let result = match kind {
            DeviceKind::Input => {
                self.capture = None;
                open_with_fallback(&self.core, target, &self.capture_data, &self.events)
                    .map(|open| self.capture = Some(open))
            }
            DeviceKind::Output => {
                self.playback = None;
                open_with_fallback(&self.core, target, &self.playback_data, &self.events)
                    .map(|open| self.playback = Some(open))
            }
        };
        if let Err(err) = result {
            tracing::error!("could not reconnect {kind:?} stream: {err}");
            if target.is_none() {
                let _ = self.events.send(AudioEvent::TargetFailed(kind));
            }
        }
    }
}

/// `F32LE`, 48 kHz, mono.
fn format_pod() -> Vec<u8> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_rate(SAMPLE_RATE);
    info.set_channels(1);
    let mut position = [0; spa::param::audio::MAX_CHANNELS];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: info.into(),
        }),
    )
    .expect("serializing a fixed format cannot fail")
    .0
    .into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_object_only_when_set() {
        let target = |props: &[(&str, String)]| {
            props
                .iter()
                .find(|(key, _)| *key == "target.object")
                .map(|(_, value)| value.clone())
        };
        for kind in [DeviceKind::Input, DeviceKind::Output] {
            let props = stream_props(kind, None);
            assert_eq!(target(&props), None);
            assert!(props.iter().any(|(key, _)| *key == "node.name"));
            assert_eq!(
                target(&stream_props(kind, Some("alsa_card.headset"))),
                Some("alsa_card.headset".into())
            );
        }
        let category = |kind| {
            stream_props(kind, None)
                .into_iter()
                .find(|(key, _)| *key == "media.category")
                .map(|(_, value)| value)
        };
        assert_eq!(category(DeviceKind::Input).as_deref(), Some("Capture"));
        assert_eq!(category(DeviceKind::Output).as_deref(), Some("Playback"));
    }
}
