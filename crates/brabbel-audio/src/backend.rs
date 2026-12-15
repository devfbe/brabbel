//! PipeWire capture and playback streams (ADR 0005).
//!
//! The process callbacks only copy samples between PipeWire buffers and the
//! lock-free ring buffers; they never block, lock or allocate.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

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

/// How often queued retargets are applied.
const RETARGET_POLL: Duration = Duration::from_millis(50);

fn run_inner(parts: BackendParts) -> Result<(), Box<dyn std::error::Error>> {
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
    // Declared before the listener, so it outlives it.
    let core = context.connect_rc(None)?;
    let _core_listener = core
        .add_listener_local()
        .error({
            let events = events.clone();
            move |id, _seq, res, message| match core_error_event(id, res) {
                Some(event) => {
                    tracing::warn!("PipeWire connection lost: {message}");
                    let _ = events.send(event);
                }
                None => tracing::debug!("PipeWire error on object {id}: {message}"),
            }
        })
        .register();

    let mut streams = Streams {
        capture: Slot::new(capture),
        playback: Slot::new(playback),
        shared: Shared {
            core: core.clone(),
            stats,
            events,
        },
    };
    streams
        .capture
        .connect(&streams.shared, targets.input.as_deref())?;
    streams
        .playback
        .connect(&streams.shared, targets.output.as_deref())?;
    let streams = RefCell::new(streams);

    // The channel callback runs with the channel locked, which would block
    // `AudioEngine::set_target` for the whole reconnect; it only queues.
    let pending = Rc::new(RefCell::new(VecDeque::new()));
    let _commands = commands.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        let pending = pending.clone();
        move |command| match command {
            BackendCommand::Quit => mainloop.quit(),
            BackendCommand::Retarget(kind, node) => pending.borrow_mut().push_back((kind, node)),
        }
    });
    let retargets = mainloop.loop_().add_timer(move |_| {
        loop {
            let Some((kind, node)) = pending.borrow_mut().pop_front() else {
                break;
            };
            streams.borrow_mut().retarget(kind, node.as_deref());
        }
    });
    retargets
        .update_timer(Some(RETARGET_POLL), Some(RETARGET_POLL))
        .into_sync_result()?;

    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
}

/// The event a core `error` event gives, if any.
fn core_error_event(id: u32, res: i32) -> Option<AudioEvent> {
    crate::connection_lost(id, res).then_some(AudioEvent::Disconnected)
}

/// What differs between the capture and the playback stream.
struct KindInfo {
    name: &'static str,
    direction: spa::utils::Direction,
    category: &'static str,
    description: &'static str,
}

fn kind_info(kind: DeviceKind) -> KindInfo {
    match kind {
        DeviceKind::Input => KindInfo {
            name: "brabbel-capture",
            direction: spa::utils::Direction::Input,
            category: "Capture",
            description: "brabbel microphone",
        },
        DeviceKind::Output => KindInfo {
            name: "brabbel-playback",
            direction: spa::utils::Direction::Output,
            category: "Playback",
            description: "brabbel voice",
        },
    }
}

/// The properties a stream of `kind` is created with. `target.object` is
/// only present when a target is set; without it the session manager links
/// the stream to the default device and follows changes of the default.
fn stream_props(kind: DeviceKind, target: Option<&str>) -> Vec<(&'static str, String)> {
    let info = kind_info(kind);
    let mut props = vec![
        (*pw::keys::MEDIA_TYPE, "Audio".to_owned()),
        (*pw::keys::MEDIA_CATEGORY, info.category.to_owned()),
        (*pw::keys::MEDIA_ROLE, "Communication".to_owned()),
        (*pw::keys::APP_NAME, "brabbel".to_owned()),
        (*pw::keys::NODE_NAME, info.name.to_owned()),
        (*pw::keys::NODE_DESCRIPTION, info.description.to_owned()),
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

/// Listener user data: owns one ring end while its stream exists. The
/// process callback runs on the data thread, so this must be `Send`.
struct RingData<R> {
    ring: Option<R>,
    home: mpsc::Sender<R>,
    stats: Arc<BackendStats>,
}

impl<R> Drop for RingData<R> {
    // Runs on the main loop when the listener is dropped, after the stream
    // was disconnected, and hands the ring back for the next stream.
    fn drop(&mut self) {
        if let Some(ring) = self.ring.take() {
            let _ = self.home.send(ring);
        }
    }
}

type CaptureData = RingData<Producer<f32>>;
type PlaybackData = RingData<Consumer<f32>>;

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<CaptureData>();
    assert_send::<PlaybackData>();
};

trait StreamData: Sized + 'static {
    const KIND: DeviceKind;
    fn process(stream: &pw::stream::Stream, data: &mut Self);
}

impl StreamData for CaptureData {
    const KIND: DeviceKind = DeviceKind::Input;

    fn process(stream: &pw::stream::Stream, data: &mut Self) {
        let Some(producer) = data.ring.as_mut() else {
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
        let Some(consumer) = data.ring.as_mut() else {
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
        // has stopped before the listener and its user data are dropped.
        let _ = self.stream.disconnect();
    }
}

/// Creates and connects a stream. On failure `data` is dropped, which sends
/// its ring home.
fn open_stream<D: StreamData>(
    core: &pw::core::CoreRc,
    target: Option<&str>,
    data: D,
) -> Result<OpenStream<D>, pw::Error> {
    let mut props = pw::properties::PropertiesBox::new();
    for (key, value) in stream_props(D::KIND, target) {
        props.insert(key, value);
    }
    let info = kind_info(D::KIND);
    let stream = pw::stream::StreamRc::new(core.clone(), info.name, props)?;
    let listener = stream
        .add_local_listener_with_user_data(data)
        .process(D::process)
        .register()?;
    let open = OpenStream {
        _listener: listener,
        stream,
    };
    let format = format_pod();
    open.stream.connect(
        info.direction,
        None,
        pw::stream::StreamFlags::AUTOCONNECT
            | pw::stream::StreamFlags::MAP_BUFFERS
            | pw::stream::StreamFlags::RT_PROCESS,
        &mut [Pod::from_bytes(&format).expect("valid format pod")],
    )?;
    Ok(open)
}

struct Shared {
    core: pw::core::CoreRc,
    stats: Arc<BackendStats>,
    events: crossbeam_channel::Sender<AudioEvent>,
}

/// One stream, or none, and the way home for its ring end.
struct Slot<R: 'static> {
    open: Option<OpenStream<RingData<R>>>,
    home: mpsc::Sender<R>,
    returned: mpsc::Receiver<R>,
}

impl<R: 'static> Slot<R>
where
    RingData<R>: StreamData,
{
    fn new(ring: R) -> Self {
        let (home, returned) = mpsc::channel();
        let _ = home.send(ring);
        Self {
            open: None,
            home,
            returned,
        }
    }

    fn open_to(&mut self, shared: &Shared, target: Option<&str>) -> Result<(), String> {
        let ring = self
            .returned
            .try_recv()
            .map_err(|_| "the ring buffer was not returned".to_owned())?;
        let data = RingData {
            ring: Some(ring),
            home: self.home.clone(),
            stats: shared.stats.clone(),
        };
        self.open = Some(open_stream(&shared.core, target, data).map_err(|e| e.to_string())?);
        Ok(())
    }

    /// Replaces the stream with one connected to `target`. If that fails,
    /// connects without a target and reports `TargetFailed`.
    fn connect(&mut self, shared: &Shared, target: Option<&str>) -> Result<(), String> {
        let kind = RingData::<R>::KIND;
        self.open = None;
        match self.open_to(shared, target) {
            Ok(()) => Ok(()),
            Err(err) if target.is_some() => {
                tracing::warn!("could not connect {kind:?} stream to {target:?}: {err}");
                self.open_to(shared, None)?;
                let _ = shared.events.send(AudioEvent::TargetFailed(kind));
                Ok(())
            }
            Err(err) => Err(err),
        }
    }
}

struct Streams {
    capture: Slot<Producer<f32>>,
    playback: Slot<Consumer<f32>>,
    shared: Shared,
}

impl Streams {
    /// Replaces one stream. The bindings offer no safe
    /// `pw_stream_update_properties`, so the stream is recreated from
    /// `stream_props`; its ring and the other stream stay.
    fn retarget(&mut self, kind: DeviceKind, target: Option<&str>) {
        let result = match kind {
            DeviceKind::Input => self.capture.connect(&self.shared, target),
            DeviceKind::Output => self.playback.connect(&self.shared, target),
        };
        if let Err(err) = result {
            tracing::error!("{kind:?} stream is closed: {err}");
            let _ = self.shared.events.send(AudioEvent::StreamFailed(kind));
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
        for kind in [DeviceKind::Input, DeviceKind::Output] {
            let plain = stream_props(kind, None);
            assert!(plain.iter().all(|(key, _)| *key != "target.object"));
            assert!(plain.iter().any(|(key, _)| *key == "node.name"));
            let mut expected = plain;
            expected.push(("target.object", "alsa_card.headset".into()));
            assert_eq!(stream_props(kind, Some("alsa_card.headset")), expected);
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

    #[test]
    fn lost_core_reports_disconnected() {
        let epipe = -32;
        assert_eq!(
            core_error_event(pw::core::PW_ID_CORE, epipe),
            Some(AudioEvent::Disconnected)
        );
        assert_eq!(core_error_event(pw::core::PW_ID_CORE, -2), None);
        assert_eq!(core_error_event(42, epipe), None);
    }
}
