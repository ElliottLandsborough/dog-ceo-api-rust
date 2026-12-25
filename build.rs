use std::env;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

// Shared with the server. build.rs only needs the checks, not the parsed fields.
#[allow(dead_code)]
#[path = "src/manifest.rs"]
mod manifest;

/// Checks the manifest, then records which commit the binary is built from.
fn main() {
    check_manifest();
    record_build_info();
}

/// Fails the Cargo build if any manifest entry breaks the rules in
/// `manifest::parse_manifest_entry`, or if the entries are not in sorted order
/// (which fixes the order of every image list the API returns).
///
/// The server embeds this same file, so it can treat every entry as valid.
fn check_manifest() {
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

/// Sets two compile-time variables that `/stats` shows under `build`:
///
/// - `DOG_CEO_GIT_COMMIT`: the commit the binary is built from. The Docker
///   build has no `.git` folder, so `make build-runtime-image` passes the
///   commit in as the `DOG_CEO_GIT_COMMIT` environment variable (through the
///   `GIT_COMMIT` build argument). Anywhere else it is read from git, which
///   gives the commit `HEAD` points at; uncommitted changes in a local build
///   are not reflected, but a deploy always builds a clean, pushed commit
///   (`make require-clean-and-pushed`). If neither is available: `unknown`.
/// - `DOG_CEO_BUILT_AT_UNIX`: when this build script ran, in Unix seconds.
///   Every Docker build runs it; a local build reruns it only when an input
///   (the manifest, the commit) changes.
fn record_build_info() {
    println!("cargo:rerun-if-env-changed=DOG_CEO_GIT_COMMIT");

    let commit = env::var("DOG_CEO_GIT_COMMIT")
        .ok()
        .filter(|commit| !commit.is_empty())
        .or_else(commit_from_git)
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=DOG_CEO_GIT_COMMIT={commit}");

    let built_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    println!("cargo:rustc-env=DOG_CEO_BUILT_AT_UNIX={built_at}");
}

/// The commit `HEAD` points at, from git. Also asks Cargo to rerun this script
/// when `HEAD` moves to another commit, so the recorded commit stays current.
fn commit_from_git() -> Option<String> {
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|text| text.trim().to_string())
    };

    let commit = git(&["rev-parse", "HEAD"])?;

    // HEAD names the branch; the branch's ref file (or packed-refs) names the
    // commit. Watch whichever of them exist: Cargo treats a missing file as
    // always changed, which would rebuild on every run.
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        let mut watched = vec![
            Path::new(&git_dir).join("HEAD"),
            Path::new(&git_dir).join("packed-refs"),
        ];
        if let Some(branch_ref) = git(&["symbolic-ref", "-q", "HEAD"]) {
            watched.push(Path::new(&git_dir).join(branch_ref));
        }
        for path in watched.into_iter().filter(|path| path.exists()) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }

    Some(commit)
}
