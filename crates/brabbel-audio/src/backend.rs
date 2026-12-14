//! PipeWire capture and playback streams (ADR 0005).
//!
//! The process callbacks only copy samples between PipeWire buffers and the
//! lock-free ring buffers; they never block, lock or allocate.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::spa::pod::Pod;
use rtrb::{Consumer, Producer};

use crate::SAMPLE_RATE;

const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();

/// Counters the backend shares with the audio worker.
#[derive(Debug, Default)]
pub(crate) struct BackendStats {
    /// Playback callbacks that found too few samples.
    pub underruns: AtomicU32,
    /// Capture samples dropped because the worker fell behind.
    pub overruns: AtomicU32,
}

pub(crate) struct BackendParts {
    pub capture: Producer<f32>,
    pub playback: Consumer<f32>,
    pub stats: Arc<BackendStats>,
    pub quit: pw::channel::Receiver<()>,
    pub ready: std::sync::mpsc::Sender<Result<(), String>>,
}

/// Runs the PipeWire main loop until a message arrives on `parts.quit`.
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
        quit,
        ready,
    } = parts;

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let _quit = quit.attach(mainloop.loop_(), {
        let mainloop = mainloop.clone();
        move |()| mainloop.quit()
    });

    let latency = format!("{}/{SAMPLE_RATE}", crate::FRAME);

    let capture_stream = pw::stream::StreamBox::new(
        &core,
        "brabbel-capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::APP_NAME => "brabbel",
            *pw::keys::NODE_NAME => "brabbel-capture",
            *pw::keys::NODE_DESCRIPTION => "brabbel microphone",
            *pw::keys::NODE_LATENCY => latency.as_str(),
        },
    )?;
    let capture_stats = stats.clone();
    let _capture_listener = capture_stream
        .add_local_listener_with_user_data(capture)
        .process(move |stream, producer| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let offset = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else { return };
            let end = (offset + size).min(bytes.len());
            let (samples, _) = bytes[offset.min(end)..end].as_chunks::<SAMPLE_BYTES>();
            let wanted = samples.len();
            let free = producer.slots().min(wanted);
            if free < wanted {
                capture_stats
                    .overruns
                    .fetch_add((wanted - free) as u32, Ordering::Relaxed);
            }
            if let Ok(chunk) = producer.write_chunk_uninit(free) {
                chunk.fill_from_iter(samples.iter().map(|s| f32::from_le_bytes(*s)));
            }
        })
        .register()?;

    let playback_stream = pw::stream::StreamBox::new(
        &core,
        "brabbel-playback",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Communication",
            *pw::keys::APP_NAME => "brabbel",
            *pw::keys::NODE_NAME => "brabbel-playback",
            *pw::keys::NODE_DESCRIPTION => "brabbel voice",
            *pw::keys::NODE_LATENCY => latency.as_str(),
        },
    )?;
    let playback_stats = stats;
    let _playback_listener = playback_stream
        .add_local_listener_with_user_data(playback)
        .process(move |stream, consumer| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let requested = buffer.requested() as usize;
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let Some(bytes) = data.data() else { return };
            let mut frames = bytes.len() / SAMPLE_BYTES;
            if requested > 0 {
                frames = frames.min(requested);
            }
            let available = consumer.slots().min(frames);
            if available < frames {
                playback_stats.underruns.fetch_add(1, Ordering::Relaxed);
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
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = SAMPLE_BYTES as i32;
            *chunk.size_mut() = (frames * SAMPLE_BYTES) as u32;
        })
        .register()?;

    let format = format_pod();
    let flags = pw::stream::StreamFlags::AUTOCONNECT
        | pw::stream::StreamFlags::MAP_BUFFERS
        | pw::stream::StreamFlags::RT_PROCESS;
    capture_stream.connect(
        spa::utils::Direction::Input,
        None,
        flags,
        &mut [Pod::from_bytes(&format).expect("valid format pod")],
    )?;
    playback_stream.connect(
        spa::utils::Direction::Output,
        None,
        flags,
        &mut [Pod::from_bytes(&format).expect("valid format pod")],
    )?;

    let _ = ready.send(Ok(()));
    mainloop.run();
    Ok(())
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
