use std::fs;

#[path = "src/breed_folder.rs"]
mod breed_folder;

/// Fails the Cargo build if manifest entries are not UTF-8 JPGs with valid breed folders.
fn main() {
    println!("cargo:rerun-if-changed=manifest.nul");

    let manifest = fs::read("manifest.nul")
        .unwrap_or_else(|error| panic!("failed to read manifest.nul: {error}"));

    for entry in manifest
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        std::str::from_utf8(entry).unwrap_or_else(|error| {
            panic!(
                "manifest path is not valid UTF-8 ({error}): {}",
                String::from_utf8_lossy(entry)
            )
        });

        if !entry.ends_with(b".jpg") {
            panic!(
                "manifest.nul entry is not a .jpg file: {}",
                String::from_utf8_lossy(entry)
            );
        }

        let relative_path = entry.strip_prefix(b"dog-api-images/").unwrap_or_else(|| {
            panic!(
                "manifest entry is missing the dog-api-images/ prefix: {}",
                String::from_utf8_lossy(entry)
            )
        });
        let Some(folder_end) = relative_path.iter().position(|byte| *byte == b'/') else {
            panic!(
                "manifest entry has no breed folder: {}",
                String::from_utf8_lossy(entry)
            );
        };
        let folder = std::str::from_utf8(&relative_path[..folder_end]).unwrap_or_else(|_| {
            panic!(
                "manifest breed folder is not valid UTF-8: {}",
                String::from_utf8_lossy(entry)
            )
        });
        breed_folder::parse_breed_folder(folder).unwrap_or_else(|error| {
            panic!(
                "invalid breed folder '{folder}' in manifest entry '{}': {error}",
                String::from_utf8_lossy(entry)
            )
        });
    }
}
