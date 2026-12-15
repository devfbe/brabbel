//! Prints the audio devices brabbel offers, as reported by the device monitor.
//!
//! `cargo run -p brabbel-audio --example devices`
//! Only reads the PipeWire registry; creates no streams or links.

use std::time::Duration;

use brabbel_audio::devices::DeviceMonitor;

fn main() {
    let (tx, rx) = std::sync::mpsc::channel();
    let monitor = DeviceMonitor::start(move |list| {
        let _ = tx.send(list);
    })
    .unwrap_or_else(|err| {
        eprintln!("{err}");
        std::process::exit(1);
    });
    let Ok(list) = rx.recv_timeout(Duration::from_secs(2)) else {
        eprintln!("no device list within 2 s");
        std::process::exit(1);
    };
    drop(monitor);
    for d in list {
        println!(
            "{:?}\t{}\t{}\t{}",
            d.kind,
            d.node_name,
            d.device_name.as_deref().unwrap_or("-"),
            d.label
        );
    }
}
