//! Compiles the three IEEE 1516.1-2025 Annex D protobuf files with `protox` (no system `protoc` needed).

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("../../proto");
    let files = ["datatypes.proto", "RTIambassador.proto", "FederateAmbassador.proto"];
    for f in &files {
        println!("cargo:rerun-if-changed={}", dir.join(f).display());
    }
    let fds = protox::compile(files.iter().map(|f| dir.join(f)), [&dir])?;
    let mut cfg = prost_build::Config::new();
    // `bytes` fields become `bytes::Bytes` so that fanning a value out to many federates is a cheap clone.
    cfg.bytes(["."]);
    // serde derives let the RTI snapshot queued messages for federation save/restore.
    cfg.type_attribute(".", "#[derive(serde::Serialize, serde::Deserialize)]");
    cfg.compile_fds(fds)?;
    Ok(())
}
