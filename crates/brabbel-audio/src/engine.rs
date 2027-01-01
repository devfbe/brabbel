//! Wires the capture pipeline and the mixer to PipeWire and a session.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use brabbel_session::{IncomingAudio, SessionHandle};
use pipewire as pw;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::backend::{self, BackendCommand, BackendParts, BackendStats, StreamTargets};
use crate::devices::DeviceKind;
use crate::{
    CapturePipeline, CaptureSettings, Cue, FRAME, Mixer, SAMPLE_RATE, TalkingChange, TransmitMode,
};

const CAPTURE_CAPACITY: usize = SAMPLE_RATE as usize; // 1 s
const PLAYBACK_CAPACITY: usize = SAMPLE_RATE as usize / 2; // 0.5 s
/// Initial playback buffer fill; grows on underruns.
const INITIAL_PLAYBACK_FILL: usize = 3 * FRAME;
const MAX_PLAYBACK_FILL: usize = 12 * FRAME;
const WORKER_PERIOD: Duration = Duration::from_millis(2);

const CUE_NONE: u8 = 0;
const CUE_JOINED: u8 = 1;
const CUE_LEFT: u8 = 2;

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("PipeWire is not available: {0}")]
    PipeWire(String),
    #[error("Opus: {0}")]
    Opus(#[from] opus::Error),
    #[error("could not start audio thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// Settings the UI changes while audio runs. All reads are lock-free.
#[derive(Debug)]
pub struct AudioControls {
    muted: AtomicBool,
    deafened: AtomicBool,
    noise_suppression: AtomicBool,
    loopback: AtomicBool,
    threshold_db: AtomicU32,
    push_to_talk: AtomicBool,
    talk_pressed: AtomicBool,
    agc: AtomicBool,
    agc_max_gain_db: AtomicU32,
    user_gains: Mutex<HashMap<u32, f32>>,
    gains_generation: AtomicU64,
    /// The cue to play next, see `CUE_*`.
    cue: AtomicU8,
}

impl Default for AudioControls {
    fn default() -> Self {
        let defaults = CaptureSettings::default();
        Self {
            muted: AtomicBool::new(defaults.muted),
            deafened: AtomicBool::new(false),
            noise_suppression: AtomicBool::new(defaults.noise_suppression),
            loopback: AtomicBool::new(defaults.loopback),
            threshold_db: AtomicU32::new(defaults.threshold_db.to_bits()),
            push_to_talk: AtomicBool::new(defaults.mode == TransmitMode::PushToTalk),
            talk_pressed: AtomicBool::new(false),
            agc: AtomicBool::new(defaults.agc),
            agc_max_gain_db: AtomicU32::new(defaults.agc_max_gain_db.to_bits()),
            user_gains: Mutex::new(HashMap::new()),
            gains_generation: AtomicU64::new(0),
            cue: AtomicU8::new(CUE_NONE),
        }
    }
}

impl AudioControls {
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }
    pub fn set_deafened(&self, deafened: bool) {
        self.deafened.store(deafened, Ordering::Relaxed);
    }
    pub fn set_noise_suppression(&self, on: bool) {
        self.noise_suppression.store(on, Ordering::Relaxed);
    }
    pub fn set_loopback(&self, on: bool) {
        self.loopback.store(on, Ordering::Relaxed);
    }
    pub fn set_threshold_db(&self, db: f32) {
        self.threshold_db.store(db.to_bits(), Ordering::Relaxed);
    }
    pub fn threshold_db(&self) -> f32 {
        f32::from_bits(self.threshold_db.load(Ordering::Relaxed))
    }
    pub fn set_agc(&self, on: bool) {
        self.agc.store(on, Ordering::Relaxed);
    }
    /// Sets the upper limit of the AGC gain, clamped to 0..=30 dB.
    pub fn set_agc_max_gain_db(&self, db: f32) {
        let db = if db.is_nan() {
            CaptureSettings::default().agc_max_gain_db
        } else {
            db.clamp(0.0, 30.0)
        };
        self.agc_max_gain_db.store(db.to_bits(), Ordering::Relaxed);
    }
    pub fn set_transmit_mode(&self, mode: TransmitMode) {
        self.push_to_talk
            .store(mode == TransmitMode::PushToTalk, Ordering::Relaxed);
    }
    /// Whether the push-to-talk key or button is held.
    pub fn set_talk_pressed(&self, pressed: bool) {
        self.talk_pressed.store(pressed, Ordering::Relaxed);
    }

    /// Sets the local volume for a user (0.0 mutes, 1.0 is unchanged).
    pub fn set_user_gain(&self, session: u32, gain: f32) {
        let gain = if gain.is_nan() {
            1.0
        } else {
            gain.clamp(0.0, 2.0)
        };
        self.user_gains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session, gain);
        self.gains_generation.fetch_add(1, Ordering::Release);
    }

    /// Forgets all local volumes, e.g. on disconnect.
    pub fn clear_user_gains(&self) {
        self.user_gains
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.gains_generation.fetch_add(1, Ordering::Release);
    }

    /// Plays `cue` on the output device; silent while deafened or without a
    /// running engine.
    pub fn play_cue(&self, cue: Cue) {
        let cue = match cue {
            Cue::Joined => CUE_JOINED,
            Cue::Left => CUE_LEFT,
        };
        self.cue.store(cue, Ordering::Relaxed);
    }

    /// The cue requested since the last call.
    fn take_cue(&self) -> Option<Cue> {
        match self.cue.swap(CUE_NONE, Ordering::Relaxed) {
            CUE_JOINED => Some(Cue::Joined),
            CUE_LEFT => Some(Cue::Left),
            _ => None,
        }
    }

    fn capture_settings(&self) -> CaptureSettings {
        CaptureSettings {
            muted: self.muted.load(Ordering::Relaxed) || self.deafened.load(Ordering::Relaxed),
            noise_suppression: self.noise_suppression.load(Ordering::Relaxed),
            threshold_db: self.threshold_db(),
            loopback: self.loopback.load(Ordering::Relaxed),
            mode: if self.push_to_talk.load(Ordering::Relaxed) {
                TransmitMode::PushToTalk
            } else {
                TransmitMode::VoiceActivation
            },
            talk_pressed: self.talk_pressed.load(Ordering::Relaxed),
            agc: self.agc.load(Ordering::Relaxed),
            agc_max_gain_db: f32::from_bits(self.agc_max_gain_db.load(Ordering::Relaxed)),
        }
    }
}

/// Values the UI polls for the level meter.
#[derive(Debug)]
pub struct AudioMeter {
    level_db: AtomicU32,
    transmitting: AtomicBool,
}

impl Default for AudioMeter {
    fn default() -> Self {
        Self {
            level_db: AtomicU32::new((-96.0f32).to_bits()),
            transmitting: AtomicBool::new(false),
        }
    }
}

impl AudioMeter {
    /// Input level after noise suppression, in dBFS.
    pub fn level_db(&self) -> f32 {
        f32::from_bits(self.level_db.load(Ordering::Relaxed))
    }
    pub fn transmitting(&self) -> bool {
        self.transmitting.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioEvent {
    Talking(TalkingChange),
    Transmitting(bool),
    /// A stream could not connect to its chosen device and uses the
    /// default device instead.
    TargetFailed(DeviceKind),
    /// A stream could not be connected at all and is silent until the next
    /// `AudioEngine::set_target`.
    StreamFailed(DeviceKind),
    /// The connection to PipeWire is gone, e.g. because the daemon was
    /// restarted. The engine stays silent; start a new one.
    Disconnected,
}

/// Running audio for one session. Dropping it stops all audio threads.
pub struct AudioEngine {
    pub controls: Arc<AudioControls>,
    pub meter: Arc<AudioMeter>,
    pub events: crossbeam_channel::Receiver<AudioEvent>,
    stop: Arc<AtomicBool>,
    pipewire_commands: pw::channel::Sender<BackendCommand>,
    worker: Option<JoinHandle<()>>,
    pipewire: Option<JoinHandle<()>>,
}

impl AudioEngine {
    pub fn start(
        session: SessionHandle,
        incoming: crossbeam_channel::Receiver<IncomingAudio>,
        controls: Arc<AudioControls>,
        targets: StreamTargets,
    ) -> Result<Self, AudioError> {
        let (capture_tx, capture_rx) = RingBuffer::new(CAPTURE_CAPACITY);
        let (playback_tx, playback_rx) = RingBuffer::new(PLAYBACK_CAPACITY);
        let stats = Arc::new(BackendStats::default());
        let (command_tx, command_rx) = pw::channel::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();

        let pipewire = std::thread::Builder::new()
            .name("brabbel-pipewire".into())
            .spawn({
                let stats = stats.clone();
                let events = event_tx.clone();
                move || {
                    backend::run(BackendParts {
                        capture: capture_tx,
                        playback: playback_rx,
                        stats,
                        targets,
                        commands: command_rx,
                        events,
                        ready: ready_tx,
                    })
                }
            })?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(AudioError::PipeWire(err)),
            Err(_) => {
                // The thread may still get to connect its streams; the
                // queued quit ends it as soon as its loop runs.
                let _ = command_tx.send(BackendCommand::Quit);
                return Err(AudioError::PipeWire("no response from PipeWire".into()));
            }
        }

        // Requested while no engine ran, so it is out of date.
        controls.take_cue();
        let pipeline = CapturePipeline::new()?;
        let meter = Arc::new(AudioMeter::default());
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Worker {
            pipeline,
            mixer: Mixer::new(),
            capture: capture_rx,
            playback: playback_tx,
            incoming,
            session,
            controls: controls.clone(),
            meter: meter.clone(),
            events: event_tx,
            stats,
            stop: stop.clone(),
            playback_fill: INITIAL_PLAYBACK_FILL,
            seen_underruns: 0,
            transmitting: false,
            deafened: false,
            seen_gains_generation: 0,
        };
        let worker = std::thread::Builder::new()
            .name("brabbel-audio".into())
            .spawn(move || worker.run())?;

        Ok(Self {
            controls,
            meter,
            events: event_rx,
            stop,
            pipewire_commands: command_tx,
            worker: Some(worker),
            pipewire: Some(pipewire),
        })
    }

    /// Reconnects the stream of `kind` to the node with this `node.name`, or
    /// to the default device for `None`. The other stream keeps running.
    pub fn set_target(&self, kind: DeviceKind, node: Option<String>) {
        if self
            .pipewire_commands
            .send(BackendCommand::Retarget(kind, node))
            .is_err()
        {
            tracing::warn!("could not ask PipeWire to reconnect the {kind:?} stream");
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.pipewire_commands.send(BackendCommand::Quit);
        for handle in [self.worker.take(), self.pipewire.take()]
            .into_iter()
            .flatten()
        {
            let _ = handle.join();
        }
    }
}

struct Worker {
    pipeline: CapturePipeline,
    mixer: Mixer,
    capture: Consumer<f32>,
    playback: Producer<f32>,
    incoming: crossbeam_channel::Receiver<IncomingAudio>,
    session: SessionHandle,
    controls: Arc<AudioControls>,
    meter: Arc<AudioMeter>,
    events: crossbeam_channel::Sender<AudioEvent>,
    stats: Arc<BackendStats>,
    stop: Arc<AtomicBool>,
    playback_fill: usize,
    seen_underruns: u32,
    transmitting: bool,
    deafened: bool,
    seen_gains_generation: u64,
}

impl Worker {
    fn run(mut self) {
        let mut frame = [0.0f32; FRAME];
        let mut out = [0.0f32; FRAME];
        let mut changes = Vec::new();
        while !self.stop.load(Ordering::Relaxed) {
            self.process_capture(&mut frame);
            self.process_playback(&mut out, &mut changes);
            for change in changes.drain(..) {
                let _ = self.events.send(AudioEvent::Talking(change));
            }
            std::thread::sleep(WORKER_PERIOD);
        }
        if self.transmitting {
            let _ = self.events.send(AudioEvent::Transmitting(false));
        }
    }

    fn process_capture(&mut self, frame: &mut [f32; FRAME]) {
        while self.capture.slots() >= FRAME {
            let Ok(chunk) = self.capture.read_chunk(FRAME) else {
                break;
            };
            let (a, b) = chunk.as_slices();
            frame[..a.len()].copy_from_slice(a);
            frame[a.len()..].copy_from_slice(b);
            chunk.commit_all();

            let result = self
                .pipeline
                .process(frame, &self.controls.capture_settings());
            self.meter
                .level_db
                .store(result.level_db.to_bits(), Ordering::Relaxed);
            self.meter
                .transmitting
                .store(result.transmitting, Ordering::Relaxed);
            if result.transmitting != self.transmitting {
                self.transmitting = result.transmitting;
                let _ = self
                    .events
                    .send(AudioEvent::Transmitting(result.transmitting));
            }
            if let Some(packet) = result.packet {
                self.session.send_audio(packet);
            }
        }
    }

    fn process_playback(&mut self, out: &mut [f32; FRAME], changes: &mut Vec<TalkingChange>) {
        let deafened = self.controls.deafened.load(Ordering::Relaxed);
        if deafened != self.deafened {
            self.deafened = deafened;
            if deafened {
                self.mixer.clear(changes);
            }
        }
        if let Some(cue) = self.controls.take_cue()
            && !deafened
        {
            self.mixer.play_cue(cue);
        }
        let generation = self.controls.gains_generation.load(Ordering::Acquire);
        if generation != self.seen_gains_generation {
            // A busy lock is retried next frame.
            if let Ok(gains) = self.controls.user_gains.try_lock() {
                self.mixer.replace_gains(&gains);
                self.seen_gains_generation = generation;
            }
        }
        while let Ok(packet) = self.incoming.try_recv() {
            if !self.deafened {
                self.mixer.push(packet);
            }
        }

        let underruns = self.stats.underruns.load(Ordering::Relaxed);
        if underruns != self.seen_underruns {
            self.seen_underruns = underruns;
            if self.playback_fill < MAX_PLAYBACK_FILL {
                self.playback_fill += FRAME;
                tracing::debug!(
                    "playback underrun, buffering {} samples",
                    self.playback_fill
                );
            }
        }

        while PLAYBACK_CAPACITY - self.playback.slots() < self.playback_fill {
            self.mixer.mix(out, changes);
            match self.playback.write_chunk_uninit(FRAME) {
                Ok(chunk) => {
                    chunk.fill_from_iter(out.iter().copied());
                }
                Err(_) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cue_is_taken_once() {
        let controls = AudioControls::default();
        assert_eq!(controls.take_cue(), None);
        controls.play_cue(Cue::Joined);
        controls.play_cue(Cue::Left);
        assert_eq!(controls.take_cue(), Some(Cue::Left));
        assert_eq!(controls.take_cue(), None);
    }

    #[test]
    fn agc_max_gain_is_clamped() {
        let controls = AudioControls::default();
        let read = |db: f32| {
            controls.set_agc_max_gain_db(db);
            controls.capture_settings().agc_max_gain_db
        };
        assert_eq!(read(-5.0), 0.0);
        assert_eq!(read(45.0), 30.0);
        assert_eq!(read(12.5), 12.5);
        assert_eq!(read(f32::NAN), 20.0);
        assert_eq!(read(f32::INFINITY), 30.0);
        assert_eq!(read(f32::NEG_INFINITY), 0.0);
    }
}
