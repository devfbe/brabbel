//! Integration tests against a real `mumble-server` (skipped when it is not on PATH).

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use brabbel_protocol::{TARGET_NORMAL, TARGET_SERVER_LOOPBACK};
use brabbel_session::{
    Channel, Command, ConnectConfig, Event, Identity, OutgoingAudio, RejectType, Session,
    SessionError, TextTarget,
};
use bytes::Bytes;
use tokio::process::{Child, Command as Process};
use tokio::time::{sleep, timeout};

const WAIT: Duration = Duration::from_secs(15);

struct Server {
    child: Child,
    _dir: tempfile::TempDir,
    port: u16,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn start_server(password: Option<&str>) -> Option<Server> {
    start_server_with(password, None).await
}

/// Starts a server; `channel_description` is stored as the description of a
/// channel with id 1 (the harness cannot set one over the protocol).
async fn start_server_with(
    password: Option<&str>,
    channel_description: Option<&str>,
) -> Option<Server> {
    if std::process::Command::new("mumble-server")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_err()
    {
        eprintln!("mumble-server not found, skipping");
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    if let Some(description) = channel_description {
        // Let the server create its schema, then add the channel and restart.
        let (mut first, _) = launch(dir.path(), password).await;
        first.kill().await.unwrap();
        let sql = format!(
            "INSERT INTO channels (server_id, channel_id, parent_id, name, inheritacl) \
             VALUES (1, 1, 0, 'Described', 1); \
             INSERT INTO channel_info (server_id, channel_id, key, value) \
             VALUES (1, 1, 0, '{}');",
            description.replace('\'', "''")
        );
        let status = std::process::Command::new("sqlite3")
            .arg(dir.path().join("db.sqlite"))
            .arg(sql)
            .status()
            .expect("sqlite3 is needed to seed channel descriptions");
        assert!(status.success());
    }
    let (child, port) = launch(dir.path(), password).await;
    Some(Server {
        child,
        _dir: dir,
        port,
    })
}

/// Starts a server with its database in `dir` on a free port. Another
/// process can take the port between choosing and binding it, so a server
/// that could not bind is stopped and started again on another port.
async fn launch(dir: &Path, password: Option<&str>) -> (Child, u16) {
    for attempt in 0..5 {
        let port = free_port();
        let ini = dir.join("server.ini");
        let log = dir.join(format!("server-{attempt}.log"));
        std::fs::write(
            &ini,
            format!(
                "database={db}\nhost=127.0.0.1\nport={port}\nwelcometext=hello brabbel\nserverpassword={pw}\n",
                db = dir.join("db.sqlite").display(),
                pw = password.unwrap_or(""),
            ),
        )
        .unwrap();
        let mut child = spawn_server(&ini, &log);
        if wait_until_listening(&mut child, &log).await {
            return (child, port);
        }
        child.kill().await.unwrap();
    }
    panic!("mumble-server did not start");
}

/// Starts a server in the foreground, which logs to `log` instead of the
/// ini's log file.
fn spawn_server(ini: &Path, log: &Path) -> Child {
    let log = std::fs::File::create(log).unwrap();
    Process::new("mumble-server")
        .args(["-fg", "-ini"])
        .arg(ini)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

/// Waits for the server's own log to say that it listens, rather than for
/// any listener on the port; false if it could not bind or exited.
async fn wait_until_listening(child: &mut Child, log: &Path) -> bool {
    let failed = |log: &str| log.contains("TCP Listen on") || log.contains("Failed to bind UDP");
    for _ in 0..100 {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        if failed(&text) || child.try_wait().unwrap().is_some() {
            return false;
        }
        if text.contains("Server listening on") {
            // The UDP socket is bound right after the TCP listener.
            sleep(Duration::from_millis(200)).await;
            return !failed(&std::fs::read_to_string(log).unwrap_or_default());
        }
        sleep(Duration::from_millis(100)).await;
    }
    false
}

async fn next_event(session: &mut Session) -> Event {
    timeout(WAIT, session.events.recv())
        .await
        .expect("timed out waiting for an event")
        .expect("event channel closed")
}

/// Waits for the first event matching `f` and returns what it extracts.
async fn wait_for<T>(session: &mut Session, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    loop {
        let event = next_event(session).await;
        if let Some(value) = f(&event) {
            return value;
        }
        if let Event::Disconnected(result) = event {
            panic!("disconnected while waiting: {result:?}");
        }
    }
}

/// Connects, accepting the server certificate on first use. Returns the session
/// and the own session id.
async fn connect(server: &Server, name: &str) -> (Session, u32) {
    let (session, own, _) = connect_collecting(server, name).await;
    (session, own)
}

/// Like [`connect`], also returning the channels announced during the initial sync.
async fn connect_collecting(server: &Server, name: &str) -> (Session, u32, BTreeMap<u32, Channel>) {
    let mut config = ConnectConfig::new("127.0.0.1", server.port, name);
    config.identity = Some(Identity::generate(name).unwrap());
    let rt = tokio::runtime::Handle::current();

    let mut first = brabbel_session::start(config.clone(), &rt);
    let fingerprint = match next_event(&mut first).await {
        Event::Disconnected(Err(SessionError::UntrustedCertificate {
            fingerprint,
            pinned: None,
        })) => fingerprint,
        other => panic!("expected an untrusted certificate, got {other:?}"),
    };

    config.pinned_fingerprint = Some(fingerprint);
    let mut session = brabbel_session::start(config, &rt);
    let mut channels = BTreeMap::new();
    let own = wait_for(&mut session, |e| match e {
        Event::ChannelUpdated(c) => {
            channels.insert(c.id, c.clone());
            None
        }
        Event::Connected {
            own_session,
            welcome_text,
            server_version,
            ..
        } => {
            assert_eq!(welcome_text, "hello brabbel");
            assert!(server_version.starts_with("1."));
            Some(*own_session)
        }
        _ => None,
    })
    .await;
    (session, own, channels)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_chat_and_talk() {
    let Some(server) = start_server(None).await else {
        return;
    };
    let (mut alice, alice_id) = connect(&server, "alice").await;
    let (mut bob, bob_id) = connect(&server, "bob").await;
    assert_ne!(alice_id, bob_id);

    // Alice learns about Bob.
    wait_for(&mut alice, |e| match e {
        Event::UserUpdated(u) if u.session == bob_id && u.name == "bob" => Some(()),
        _ => None,
    })
    .await;

    // Text message to the root channel.
    alice.handle.send(Command::SendText {
        target: TextTarget::Channel(0),
        html: brabbel_session::text_to_html("hi <bob>"),
    });
    let (message, direct) = wait_for(&mut bob, |e| match e {
        Event::TextMessage {
            actor,
            message,
            direct,
            ..
        } if *actor == Some(alice_id) => Some((message.clone(), *direct)),
        _ => None,
    })
    .await;
    assert_eq!(message, "hi &lt;bob&gt;");
    assert!(!direct);

    // A private message reaches only Bob, marked as direct.
    alice.handle.send(Command::SendText {
        target: TextTarget::User(bob_id),
        html: "<b>psst</b>".into(),
    });
    let (message, direct) = wait_for(&mut bob, |e| match e {
        Event::TextMessage {
            actor,
            message,
            direct,
            ..
        } if *actor == Some(alice_id) => Some((message.clone(), *direct)),
        _ => None,
    })
    .await;
    assert_eq!(message, "<b>psst</b>");
    assert!(direct);

    // Self-mute is reflected back.
    alice.handle.send(Command::SetSelfMute(true));
    wait_for(&mut bob, |e| match e {
        Event::UserUpdated(u) if u.session == alice_id && u.self_mute => Some(()),
        _ => None,
    })
    .await;
    alice.handle.send(Command::SetSelfMute(false));

    // Audio from Alice reaches Bob, first via the TCP tunnel, then via UDP.
    let sender = alice.handle.clone();
    let talker = tokio::spawn(async move {
        for frame in 0..400u64 {
            sender.send_audio(OutgoingAudio {
                frame_number: frame * 2,
                opus: Bytes::from(vec![0xf8, 0xff, 0xfe, frame as u8]),
                terminator: false,
                target: TARGET_NORMAL,
            });
            sleep(Duration::from_millis(20)).await;
        }
    });
    let packet = timeout(WAIT, async {
        loop {
            match bob.audio.try_recv() {
                Ok(packet) => break packet,
                Err(_) => sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("no audio arrived");
    assert_eq!(packet.session, alice_id);
    assert_eq!(&packet.opus[..3], &[0xf8, 0xff, 0xfe]);

    wait_for(&mut alice, |e| match e {
        Event::Transport { udp: true } => Some(()),
        _ => None,
    })
    .await;
    talker.abort();

    alice.handle.send(Command::Disconnect);
    wait_for(&mut alice, |e| match e {
        Event::Disconnected(Ok(())) => Some(()),
        _ => None,
    })
    .await;
    wait_for(&mut bob, |e| match e {
        Event::UserRemoved { session, .. } if *session == alice_id => Some(()),
        _ => None,
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn server_loopback_echoes_audio() {
    let Some(server) = start_server(None).await else {
        return;
    };
    let (session, own) = connect(&server, "echo").await;
    for frame in 0..5u64 {
        session.handle.send_audio(OutgoingAudio {
            frame_number: frame * 2,
            opus: Bytes::from_static(&[0xf8, 0xff, 0xfe]),
            terminator: frame == 4,
            target: TARGET_SERVER_LOOPBACK,
        });
    }
    let packet = tokio::task::spawn_blocking(move || session.audio.recv_timeout(WAIT))
        .await
        .unwrap()
        .expect("no loopback audio");
    assert_eq!(packet.session, own);
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_server_password_is_rejected() {
    let Some(server) = start_server(Some("secret")).await else {
        return;
    };
    let rt = tokio::runtime::Handle::current();
    let mut config = ConnectConfig::new("127.0.0.1", server.port, "mallory");
    let mut probe = brabbel_session::start(config.clone(), &rt);
    let Event::Disconnected(Err(SessionError::UntrustedCertificate { fingerprint, .. })) =
        next_event(&mut probe).await
    else {
        panic!("expected untrusted certificate");
    };
    config.pinned_fingerprint = Some(fingerprint);
    config.password = Some("wrong".into());
    let mut session = brabbel_session::start(config, &rt);
    let err = wait_for(&mut session, |e| match e {
        Event::Disconnected(Err(err)) => Some(err.clone()),
        _ => None,
    })
    .await;
    assert!(
        matches!(
            err,
            SessionError::Rejected {
                kind: RejectType::WrongServerPw,
                ..
            }
        ),
        "{err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_certificate_is_reported() {
    let Some(server) = start_server(None).await else {
        return;
    };
    let mut config = ConnectConfig::new("127.0.0.1", server.port, "carol");
    config.pinned_fingerprint = Some([7; 32]);
    let mut session = brabbel_session::start(config, &tokio::runtime::Handle::current());
    match next_event(&mut session).await {
        Event::Disconnected(Err(SessionError::UntrustedCertificate {
            pinned: Some(pinned),
            fingerprint,
        })) => {
            assert_eq!(pinned, [7; 32]);
            assert_ne!(fingerprint, pinned);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn long_channel_description_is_fetched_on_request() {
    let description = "d".repeat(300);
    let Some(server) = start_server_with(None, Some(&description)).await else {
        return;
    };
    let (mut session, _, channels) = connect_collecting(&server, "reader").await;
    assert!(channels[&1].description_pending());
    session.handle.send(Command::RequestBlob {
        channels: vec![1],
        users: vec![],
    });
    let text = wait_for(&mut session, |e| match e {
        Event::ChannelUpdated(c) if c.id == 1 && !c.description.is_empty() => {
            Some(c.description.clone())
        }
        _ => None,
    })
    .await;
    assert_eq!(text, description);
}

#[tokio::test(flavor = "multi_thread")]
async fn registering_assigns_a_user_id() {
    let Some(server) = start_server(None).await else {
        return;
    };
    let (mut session, own) = connect(&server, "newcomer").await;
    session.handle.send(Command::Register);
    let user_id = wait_for(&mut session, |e| match e {
        Event::UserUpdated(u) if u.session == own => u.user_id,
        _ => None,
    })
    .await;
    assert!(user_id > 0);
}

/// Freezes the server, so that the connection stays open but nothing answers,
/// and expects the session to end with a timeout. `flood` fills the send
/// buffer first, so that sending blocks as well.
async fn expect_timeout_from_frozen_server(flood: bool) {
    let Some(server) = start_server(None).await else {
        return;
    };
    let (mut session, _) = connect(&server, "alice").await;
    let pid = server.child.id().unwrap().to_string();
    let status = std::process::Command::new("kill")
        .args(["-STOP", &pid])
        .status()
        .unwrap();
    assert!(status.success());
    if flood {
        for _ in 0..300 {
            session.handle.send(Command::SendText {
                target: TextTarget::Channel(0),
                html: "x".repeat(100_000),
            });
        }
    }

    // The session allows 30 s of silence.
    let result = timeout(Duration::from_secs(45), async {
        loop {
            match session.events.recv().await {
                Some(Event::Disconnected(result)) => return result,
                Some(_) => {}
                None => panic!("event channel closed"),
            }
        }
    })
    .await
    .expect("the silent server went unnoticed");
    assert!(matches!(result, Err(SessionError::Timeout)), "{result:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_server_times_out() {
    expect_timeout_from_frozen_server(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn silent_server_times_out_with_a_full_send_buffer() {
    expect_timeout_from_frozen_server(true).await;
}
