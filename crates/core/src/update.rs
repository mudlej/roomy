//! Updating a single-file roomy to its newest release.
//!
//! What the newest release is comes from GitHub and is kept in the cache folder, so that looking
//! every day costs one request a day. The release's file is downloaded next to the running one,
//! checked against the release's checksum list and renamed over it. Programs already running from
//! the old file, such as the supervisors of running VMs, keep the old file until they end.

use crate::env::{Env, cache_dir};
use crate::images::download::Download;
use crate::images::{Curl, Fetch, Image, checksum_for};
use crate::vm::try_lock;
use crate::{Result, err};
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// This program's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long an answer about the newest release is good for when nobody asked.
pub const DAY: Duration = Duration::from_secs(24 * 3600);

const NEWEST: &str = "https://api.github.com/repos/mudlej/roomy/releases/latest";
const DOWNLOADS: &str = "https://github.com/mudlej/roomy/releases/download";
const FILE: &str = "roomy-x86_64.AppImage";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    size: Option<u64>,
}

impl Release {
    pub fn is_newer(&self) -> bool {
        self.is_newer_than(VERSION)
    }

    fn is_newer_than(&self, version: &str) -> bool {
        numbers(&self.version) > numbers(version)
    }
}

/// `1.12.0` as numbers, so that it counts as newer than `1.9.3`.
fn numbers(version: &str) -> Option<Vec<u32>> {
    let plain = version.chars().all(|c| c.is_ascii_digit() || c == '.');
    plain.then(|| version.split('.').map(str::parse).collect::<std::result::Result<_, _>>().ok()).flatten()
}

/// The newest release. An answer younger than `good_for` is used again without asking GitHub.
pub fn newest(curl: &Curl, good_for: Duration) -> Result<Release> {
    let dir = cache_dir()?;
    fs::create_dir_all(&dir).map_err(|e| err!("cannot create {}: {e}", dir.display()))?;
    let file = dir.join("newest-release.json");
    let age = fs::metadata(&file).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
    if !age.is_some_and(|age| age < good_for) {
        curl.save(NEWEST, &file)?;
    }
    let text = fs::read_to_string(&file).map_err(|e| err!("cannot read {}: {e}", file.display()))?;
    release_in(&text)
}

fn release_in(json: &str) -> Result<Release> {
    let release: serde_json::Value =
        serde_json::from_str(json).map_err(|e| err!("GitHub's answer about the newest release cannot be read: {e}"))?;
    let tag = release["tag_name"].as_str().unwrap_or_default();
    let version = tag
        .strip_prefix('v')
        .filter(|version| numbers(version).is_some())
        .ok_or_else(|| err!("the newest release has an unexpected name ({tag})"))?;
    let assets = release["assets"].as_array();
    let size = assets.and_then(|all| all.iter().find(|a| a["name"] == FILE)).and_then(|a| a["size"].as_u64());
    Ok(Release { version: version.to_owned(), size })
}

/// An update under way. No other can start before this one is dropped.
pub struct Update {
    pub download: Download,
    file: PathBuf,
    _lock: File,
}

/// Starts downloading `release` next to `file`, the single file roomy runs from.
pub fn start(env: &Env, fetch: &dyn Fetch, release: &Release, file: &Path) -> Result<Update> {
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(err!("{} is not a file Roomy can replace", file.display()));
    };
    // SAFETY: a plain question about a path given as a C string.
    let writable = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())
        .is_ok_and(|dir| unsafe { libc::access(dir.as_ptr(), libc::W_OK) } == 0);
    if !writable {
        return Err(err!("this Roomy is in {}, which it may not write to", dir.display()));
    }
    // Named after the user: without a runtime folder of their own, users share the temporary one.
    // SAFETY: getuid has no preconditions and cannot fail.
    let lock = try_lock(&env.runtime_dir.join(format!("roomy-update-{}.lock", unsafe { libc::getuid() })))?
        .ok_or_else(|| err!("Roomy is already being updated in another window or terminal"))?;
    let folder = format!("{DOWNLOADS}/v{}", release.version);
    // Hidden, and named after the version so that what is left of another release is never carried on.
    let hidden = format!(".{}-", name.to_string_lossy());
    let file_name = format!("{hidden}{}", release.version);
    for left in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = left.file_name().to_string_lossy().into_owned();
        let version = name.strip_prefix(&hidden).map(|rest| rest.strip_suffix(".part").unwrap_or(rest));
        if version.is_some_and(|version| version != release.version && numbers(version).is_some()) {
            let _ = fs::remove_file(left.path());
        }
    }
    let image = Image {
        version: release.version.clone(),
        file_name,
        url: format!("{folder}/{FILE}"),
        size: release.size,
        checksum: checksum_for(fetch, &format!("{folder}/SHA256SUMS"), FILE)?,
    };
    Ok(Update { download: Download::start(env, &image, dir)?, file: file.to_owned(), _lock: lock })
}

impl Update {
    /// Puts the downloaded and checked release in place of the file roomy runs from.
    pub fn install(&self, downloaded: &Path) -> Result<()> {
        let mode = fs::metadata(&self.file).map(|m| m.permissions().mode()).unwrap_or(0o755);
        fs::set_permissions(downloaded, fs::Permissions::from_mode(mode | 0o100))
            .and_then(|()| fs::rename(downloaded, &self.file))
            .map_err(|e| err!("cannot replace {}: {e}", self.file.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::download::Progress;
    use crate::test_support::TempDir;
    use std::time::Instant;

    #[test]
    fn a_release_is_newer_by_its_numbers_not_its_letters() {
        let release = release_in(r#"{"tag_name":"v0.10.0","assets":[{"name":"roomy-x86_64.AppImage","size":7}]}"#);
        let release = release.unwrap();
        assert_eq!(release, Release { version: "0.10.0".into(), size: Some(7) });
        assert!(release.is_newer_than("0.9.3"));
        assert!(!release.is_newer_than("0.10.0"));
        assert!(!release.is_newer_than("1.0.0"));
    }

    #[test]
    fn a_release_with_an_unexpected_name_is_refused() {
        for tag in ["", "0.3.0", "v0.3.0-rc1", "v../../x", "v+1.2"] {
            assert!(release_in(&format!(r#"{{"tag_name":"{tag}"}}"#)).is_err(), "{tag}");
        }
        assert!(release_in("not json").is_err());
    }

    /// A host whose curl hands out a release's checksum list and file.
    fn host(dir: &Path, published: &str, sums: &str) -> Env {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let script = format!(
            "#!/bin/sh\nfor arg; do url=\"$arg\"; done\n\
             while [ $# -gt 0 ]; do [ \"$1\" = --output ] && out=\"$2\"; shift; done\n\
             case \"$url\" in\n\
             {DOWNLOADS}/v9.0.0/SHA256SUMS) printf '%s' '{sums}' > \"$out\" ;;\n\
             {DOWNLOADS}/v9.0.0/{FILE}) printf '%s' '{published}' > \"$out\" ;;\n\
             *) echo \"curl: unexpected $url\" >&2; exit 1 ;;\nesac\n"
        );
        fs::write(bin.join("curl"), script).unwrap();
        fs::set_permissions(bin.join("curl"), fs::Permissions::from_mode(0o755)).unwrap();
        Env::rooted("/", vec![bin, "/usr/bin".into(), "/bin".into()], dir)
    }

    fn finish(download: &Download) -> Progress {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let progress = download.progress();
            if progress.finished() || Instant::now() > deadline {
                return progress;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn sum_of(dir: &Path, content: &str) -> String {
        let file = dir.join("content");
        fs::write(&file, content).unwrap();
        let ran = crate::process::run_capture(
            Path::new("/usr/bin/sha256sum"),
            &[&file.to_string_lossy()],
            Duration::from_secs(10),
        );
        ran.unwrap().stdout.split_whitespace().next().unwrap().to_owned()
    }

    #[test]
    fn the_checked_release_takes_the_place_of_the_running_file() {
        let dir = TempDir::new("update-ok");
        let sums = format!("{}  {FILE}", sum_of(&dir, "new roomy"));
        let env = host(&dir, "new roomy", &sums);
        let file = dir.join("apps/roomy.AppImage");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "old roomy").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
        fs::write(file.with_file_name(".roomy.AppImage-8.0.0.part"), "half of an older release").unwrap();
        fs::write(file.with_file_name(".roomy.AppImage-backup"), "the user's own").unwrap();
        let release = Release { version: "9.0.0".into(), size: None };

        let update = start(&env, &Curl::new(&env).unwrap(), &release, &file).unwrap();
        let Progress::Done(downloaded) = finish(&update.download) else { panic!("{:?}", update.download.progress()) };
        assert_eq!(fs::read_to_string(&file).unwrap(), "old roomy");
        update.install(&downloaded).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new roomy");
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o750);
        let mut left: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, [".roomy.AppImage-backup", "roomy.AppImage"]);
    }

    #[test]
    fn a_file_that_is_not_the_release_leaves_the_running_one_alone() {
        let dir = TempDir::new("update-bad");
        let env = host(&dir, "something else", &format!("{}  {FILE}", "0".repeat(64)));
        let file = dir.join("roomy.AppImage");
        fs::write(&file, "old roomy").unwrap();
        let release = Release { version: "9.0.0".into(), size: None };

        let update = start(&env, &Curl::new(&env).unwrap(), &release, &file).unwrap();
        let outcome = finish(&update.download);
        assert!(matches!(&outcome, Progress::Failed(why) if why.contains("checksum")), "{outcome:?}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "old roomy");
    }

    #[test]
    fn only_one_update_runs_at_a_time() {
        let dir = TempDir::new("update-twice");
        let env = host(&dir, "new roomy", &format!("{}  {FILE}", sum_of(&dir, "new roomy")));
        let file = dir.join("roomy.AppImage");
        fs::write(&file, "old roomy").unwrap();
        let release = Release { version: "9.0.0".into(), size: None };
        let curl = Curl::new(&env).unwrap();

        let first = start(&env, &curl, &release, &file).unwrap();
        assert!(start(&env, &curl, &release, &file).is_err_and(|e| e.to_string().contains("already")));
        finish(&first.download);
        drop(first);
        assert!(start(&env, &curl, &release, &file).is_ok());
    }

    #[test]
    fn a_folder_roomy_may_not_write_to_is_named() {
        let dir = TempDir::new("update-locked");
        let env = host(&dir, "new roomy", "");
        let locked = dir.join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("roomy.AppImage"), "old roomy").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let release = Release { version: "9.0.0".into(), size: None };
        let refused = start(&env, &Curl::new(&env).unwrap(), &release, &locked.join("roomy.AppImage"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(refused.is_err_and(|e| e.to_string().contains("may not write")));
    }
}
