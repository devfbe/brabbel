//! A test participant: joins a channel and talks a tone in bursts.
//!
//! `cargo run -p brabbel-audio --example bot -- HOST PORT NAME CHANNEL_ID [MESSAGE]`
//! Accepts the server certificate without asking; for testing only.

use std::time::{Duration, Instant};

use brabbel_audio::{CapturePipeline, CaptureSettings, FRAME, SAMPLE_RATE};
use brabbel_session::{Command, ConnectConfig, Event, SessionError, TextTarget};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let host = args.first().cloned().unwrap_or_else(|| "127.0.0.1".into());
    let port = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(64738);
    let name = args.get(2).cloned().unwrap_or_else(|| "bot".into());
    let channel: u32 = args.get(3).and_then(|c| c.parse().ok()).unwrap_or(0);
    let message = args.get(4).cloned();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut config = ConnectConfig::new(host, port, name);
    // Wait for the server sync, accepting the certificate on first use.
    let session = loop {
        let mut session = brabbel_session::start(config.clone(), rt.handle());
        let connected = rt.block_on(async {
            loop {
                match session.events.recv().await {
                    Some(Event::Connected { .. }) => return Ok(()),
                    Some(Event::Disconnected(Err(SessionError::UntrustedCertificate {
                        fingerprint,
                        ..
                    }))) => return Err(fingerprint),
                    Some(Event::Disconnected(other)) => panic!("{other:?}"),
                    Some(_) => {}
                    None => panic!("session ended"),
                }
            }
        });
        match connected {
            Ok(()) => break session,
            Err(fingerprint) => config.pinned_fingerprint = Some(fingerprint),
        }
    };
    session.handle.send(Command::JoinChannel(channel));
    if let Some(text) = message {
        std::thread::sleep(Duration::from_millis(500));
        session.handle.send(Command::SendText {
            target: TextTarget::Channel(channel),
            html: brabbel_session::text_to_html(&text),
        });
    }

    let mut pipeline = CapturePipeline::new().unwrap();
    let settings = CaptureSettings {
        noise_suppression: false,
        ..Default::default()
    };
    let start = Instant::now();
    let mut sample = 0usize;
    let pitch = 180.0 + 40.0 * (channel as f32);
    loop {
        let elapsed = start.elapsed();
        // Two seconds of tone, three seconds of silence.
        let talking = elapsed.as_millis() % 5000 < 2000;
        let frame: [f32; FRAME] = std::array::from_fn(|i| {
            if !talking {
                return 0.0;
            }
            let t = (sample + i) as f32 / SAMPLE_RATE as f32;
            0.2 * (2.0 * std::f32::consts::PI * pitch * t).sin()
        });
        sample += FRAME;
        if let Some(packet) = pipeline.process(&frame, &settings).packet {
            session.handle.send_audio(packet);
        }
        let next = start + Duration::from_millis(10 * (sample / FRAME) as u64);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
