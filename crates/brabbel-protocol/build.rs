fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=proto");
    prost_build::Config::new()
        .bytes(["."])
        .compile_protos(&["proto/Mumble.proto", "proto/MumbleUDP.proto"], &["proto"])
}
