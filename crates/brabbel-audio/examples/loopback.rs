//! Talks to a server's loopback target so you hear yourself.
//!
//! `cargo run -p brabbel-audio --example loopback -- HOST PORT [SECONDS] [THRESHOLD_DB]`
//! Accepts the server certificate without asking; for testing only.

use std::sync::Arc;
use std::time::{Duration, Instant};

use brabbel_audio::{AudioControls, AudioEngine, StreamTargets};
use brabbel_session::{ConnectConfig, Event, SessionError};

fn main() {
    let mut args = std::env::args().skip(1);
    let host = args.next().unwrap_or_else(|| "127.0.0.1".into());
    let port = args.next().and_then(|p| p.parse().ok()).unwrap_or(64738);
    let seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut config = ConnectConfig::new(host, port, "brabbel-loopback");
    let mut session = loop {
        let mut session = brabbel_session::start(config.clone(), rt.handle());
        match rt.block_on(session.events.recv()) {
            Some(Event::Disconnected(Err(SessionError::UntrustedCertificate {
                fingerprint,
                ..
            }))) => config.pinned_fingerprint = Some(fingerprint),
            Some(Event::Disconnected(other)) => panic!("{other:?}"),
            Some(_) => break session,
            None => panic!("session ended"),
        }
    };

    let controls = Arc::new(AudioControls::default());
    controls.set_loopback(true);
    if let Some(db) = args.next().and_then(|d| d.parse().ok()) {
        // Lets a silent room trigger transmission, for testing the full path.
        controls.set_threshold_db(db);
        controls.set_noise_suppression(false);
    }
    let engine = AudioEngine::start(
        session.handle.clone(),
        session.audio.clone(),
        controls,
        StreamTargets::default(),
    )
    .expect("audio engine");
    println!("talk now, you should hear yourself");

    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        while let Ok(event) = session.events.try_recv() {
            if let Event::Transport { udp } = event {
                println!("transport: {}", if udp { "UDP" } else { "TCP" });
            }
        }
        let talking: Vec<_> = engine.events.try_iter().collect();
        println!(
            "level {:6.1} dBFS  transmitting {}  events {:?}",
            engine.meter.level_db(),
            engine.meter.transmitting(),
            talking
        );
    }
}
