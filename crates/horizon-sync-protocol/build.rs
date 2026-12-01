#![forbid(unsafe_code)]

use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=proto/horizon_sync_v2.proto");
    let file_descriptors = protox::compile(["proto/horizon_sync_v2.proto"], ["proto"])?;
    let mut config = prost_build::Config::new();
    config.compile_fds(file_descriptors)?;
    Ok(())
}
