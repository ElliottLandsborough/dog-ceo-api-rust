//! The rules for `manifest.nul` entries, in one place.
//!
//! build.rs runs `parse_manifest_entry` over every entry and fails the build on any
//! error. The server embeds that same file, so at startup it can treat every entry
//! as valid instead of keeping a second, separately written set of checks.

pub const MAX_BREED_SEGMENT_LEN: usize = 64;
const PATH_PREFIX: &str = "dog-api-images/";

/// A manifest entry that passed every check.
#[derive(Debug, PartialEq, Eq)]
pub struct ManifestEntry<'a> {
    /// The path below `dog-api-images/`, e.g. `hound-afghan/n02088094_1003.jpg`.
    pub path: &'a str,
    pub breed: &'a str,
    pub sub_breed: Option<&'a str>,
}

/// Parses one entry, which must be `dog-api-images/<breed folder>/<name>.jpg`: valid
/// UTF-8, a breed folder that passes `parse_breed_folder`, and a file name ending in
/// `.jpg` with something before it.
pub fn parse_manifest_entry(entry: &[u8]) -> Result<ManifestEntry<'_>, &'static str> {
    let entry = std::str::from_utf8(entry).map_err(|_| "path is not valid UTF-8")?;
    let path = entry
        .strip_prefix(PATH_PREFIX)
        .ok_or("path does not start with dog-api-images/")?;
    let (folder, file) = path.split_once('/').ok_or("path has no breed folder")?;
    let file_name = file.rsplit_once('/').map_or(file, |(_, name)| name);
    match file_name.strip_suffix(".jpg") {
        None => return Err("file is not a .jpg"),
        Some("") => return Err("file name is only .jpg"),
        Some(_) => {}
    }
    let (breed, sub_breed) = parse_breed_folder(folder)?;

    Ok(ManifestEntry {
        path,
        breed,
        sub_breed,
    })
}

/// Parses a folder as a main breed or a main-breed/sub-breed pair.
///
/// Both segments must match route normalization rules and avoid static route names.
pub fn parse_breed_folder(folder: &str) -> Result<(&str, Option<&str>), &'static str> {
    let mut parts = folder.split('-');
    let breed = parts.next().ok_or("folder name is empty")?;
    let sub_breed = parts.next();

    if parts.next().is_some() {
        return Err("folder name contains more than one hyphen");
    }

    for segment in std::iter::once(breed).chain(sub_breed) {
        if segment.is_empty() {
            return Err("breed name segment is empty");
        }
        if segment.len() > MAX_BREED_SEGMENT_LEN {
            return Err("breed name segment exceeds the maximum length");
        }
        if !segment.bytes().all(|byte| byte.is_ascii_lowercase()) {
            return Err("breed name segments must contain lowercase ASCII letters");
        }
        if matches!(segment, "list" | "images") {
            return Err("breed name segment conflicts with a reserved route name");
        }
    }

    Ok((breed, sub_breed))
}
