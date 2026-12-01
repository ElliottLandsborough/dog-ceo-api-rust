pub const MAX_BREED_SEGMENT_LEN: usize = 64;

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
