use std::fs;

// Shared with the server. build.rs only needs the checks, not the parsed fields.
#[allow(dead_code)]
#[path = "src/manifest.rs"]
mod manifest;

/// Fails the Cargo build if any manifest entry breaks the rules in
/// `manifest::parse_manifest_entry`, or if the entries are not in sorted order
/// (which fixes the order of every image list the API returns).
///
/// The server embeds this same file, so it can treat every entry as valid.
fn main() {
    println!("cargo:rerun-if-changed=manifest.nul");
    println!("cargo:rerun-if-changed=src/manifest.rs");

    let manifest = fs::read("manifest.nul")
        .unwrap_or_else(|error| panic!("failed to read manifest.nul: {error}"));

    let mut previous: Option<&[u8]> = None;
    for entry in manifest
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        if let Some(previous) = previous
            && previous >= entry
        {
            panic!(
                "manifest.nul is not sorted, or has a duplicate, at '{}' after '{}'. \
                 Regenerate it with `make refresh-manifest`, which sorts it bytewise.",
                String::from_utf8_lossy(entry),
                String::from_utf8_lossy(previous)
            );
        }
        previous = Some(entry);

        if let Err(error) = manifest::parse_manifest_entry(entry) {
            panic!(
                "invalid manifest.nul entry '{}': {error}",
                String::from_utf8_lossy(entry)
            );
        }
    }
}
