//! A test participant: joins a channel and talks a tone in bursts.
//!
//! `cargo run -p brabbel-audio --example bot -- HOST PORT NAME CHANNEL_ID [HTML]`
//!
//! `HTML` is sent to the channel after joining. With `BOT_DM=USER:HTML`
//! the bot also sends a private message to `USER` once that user is online.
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
    let mut private = std::env::var("BOT_DM").ok().and_then(|dm| {
        let (user, html) = dm.split_once(':')?;
        Some((user.to_string(), html.to_string()))
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut config = ConnectConfig::new(host, port, name);
    // Wait for the server sync, accepting the certificate on first use.
    let (mut session, users) = loop {
        let mut session = brabbel_session::start(config.clone(), rt.handle());
        let connected = rt.block_on(async {
            let mut users = Vec::new();
            loop {
                match session.events.recv().await {
                    Some(Event::Connected { .. }) => return Ok(users),
                    Some(Event::UserUpdated(user)) => users.push(user),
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
            Ok(users) => break (session, users),
            Err(fingerprint) => config.pinned_fingerprint = Some(fingerprint),
        }
    };
    session.handle.send(Command::JoinChannel(channel));
    let mut send_private = |session: &brabbel_session::Session, user: &brabbel_session::User| {
        if private.as_ref().is_some_and(|(name, _)| *name == user.name)
            && let Some((_, html)) = private.take()
        {
            session.handle.send(Command::SendText {
                target: TextTarget::User(user.session),
                html,
            });
        }
    };
    for user in &users {
        send_private(&session, user);
    }
    if let Some(text) = message {
        std::thread::sleep(Duration::from_millis(500));
        session.handle.send(Command::SendText {
            target: TextTarget::Channel(channel),
            html: text,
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
        while let Ok(event) = session.events.try_recv() {
            if let Event::UserUpdated(user) = event {
                send_private(&session, &user);
            }
        }
        if let Some(packet) = pipeline.process(&frame, &settings).packet {
            session.handle.send_audio(packet);
        }
        let next = start + Duration::from_millis(10 * (sample / FRAME) as u64);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
