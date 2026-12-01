use std::fs;

/// Fails the Cargo build if the embedded image manifest contains a non-JPG entry.
fn main() {
    println!("cargo:rerun-if-changed=manifest.nul");

    let manifest = fs::read("manifest.nul")
        .unwrap_or_else(|error| panic!("failed to read manifest.nul: {error}"));

    for entry in manifest
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        if !entry.ends_with(b".jpg") {
            panic!(
                "manifest.nul entry is not a .jpg file: {}",
                String::from_utf8_lossy(entry)
            );
        }
    }
}
