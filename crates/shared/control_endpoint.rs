//! Publish a complete launch credential for the optional loopback control service.

use std::{io, path::Path};

pub(super) fn publish(directory: &Path, port: u16, token: &str) -> io::Result<()> {
    // NamedTempFile starts owner-only on Unix, including when upgrading an older endpoint.
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut file, &serde_json::json!({ "port": port, "token": token }))?;
    file.persist(directory.join("control.json"))?;
    Ok(())
}
