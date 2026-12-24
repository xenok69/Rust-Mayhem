//! Finds new versions in the releases on GitHub, and replaces the program with them.
//!
//! The version comes from the name of a release, such as "v1.0.0 - Public release". The
//! version of this program is in Cargo.toml.

use crate::web;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};
use ureq::Agent;

/// For people, with everything to download.
pub const RELEASES_PAGE: &str = "https://github.com/xenok69/Rust-Mayhem/releases";
/// The latest 30. Not `/releases/latest`, because that leaves out pre-releases.
const RELEASES: &str = "https://api.github.com/repos/xenok69/Rust-Mayhem/releases";
const DOWNLOADS: &str = "https://github.com/xenok69/Rust-Mayhem/releases/download/";
/// Far more than the program needs, so that a broken answer cannot fill the disk.
const LARGEST: u64 = 200_000_000;
/// How long the previous version may take to close after it started this one.
const CLOSING_TAKES: Duration = Duration::from_secs(10);

/// v MAJOR.MINOR.BUGFIX
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// The version of this program.
    pub fn current() -> Self {
        let number = |text: &str| text.parse().unwrap_or(0);
        Self(
            number(env!("CARGO_PKG_VERSION_MAJOR")),
            number(env!("CARGO_PKG_VERSION_MINOR")),
            number(env!("CARGO_PKG_VERSION_PATCH")),
        )
    }

    /// "v1.0.0 - Public release" -> v1.0.0. `None` for names that do not begin like that.
    fn parse(name: &str) -> Option<Self> {
        let name = name.trim_start().strip_prefix(['v', 'V'])?;
        let end = name.find(|c: char| !c.is_ascii_digit() && c != '.');
        let (numbers, rest) = name.split_at(end.unwrap_or(name.len()));
        // Something like "v1.0.0b" is not a version I know.
        if rest.starts_with(char::is_alphanumeric) {
            return None;
        }
        let mut parts = numbers.split('.').map(|part| part.parse().ok());
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "v{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// One release that has a program to download.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Release {
    pub version: Version,
    /// The full name, with the comment if there is one.
    pub name: String,
    pub notes: String,
    pub prerelease: bool,
    #[serde(skip)]
    program: Asset,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    /// "sha256:..."
    digest: Option<String>,
    browser_download_url: String,
}

/// How GitHub describes a release.
#[derive(Deserialize)]
struct Listed {
    name: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

impl Listed {
    /// `None` if this is not something to install, or not yet.
    fn release(self) -> Option<Release> {
        let name = self.name?.trim().to_string();
        let version = Version::parse(&name).filter(|_| !self.draft)?;
        let is_program = |asset: &Asset| asset.name.to_lowercase().ends_with(".exe");
        Some(Release {
            version,
            name,
            notes: self.body.unwrap_or_default().trim().to_string(),
            prerelease: self.prerelease,
            program: self.assets.into_iter().find(is_program)?,
        })
    }
}

/// What the releases mean for this program.
#[derive(Debug, Clone, PartialEq)]
pub enum News {
    /// This is the latest version, or there are no releases.
    Nothing,
    /// A full release comes before any pre-release, even if that one is newer.
    Newer(Release),
    /// This version was not released yet. Has the latest one that was.
    Unreleased(Version),
}

/// Asks GitHub.
pub fn check() -> Result<News> {
    let text = agent()
        .get(RELEASES)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("GitHub could not be reached")?
        .body_mut()
        .read_to_string()?;
    let listed: Vec<Listed> = serde_json::from_str(&text).context("GitHub sent nonsense")?;
    let releases = listed.into_iter().filter_map(Listed::release).collect();
    let news = news(releases, Version::current());
    // The number in Cargo.toml may have been forgotten. Do not offer the same file again.
    if let News::Newer(release) = &news
        && let Ok(file) = std::env::current_exe().and_then(fs::read)
        && release.program.digest == Some(digest(Sha256::digest(&file)))
    {
        return Ok(News::Nothing);
    }
    Ok(news)
}

fn news(releases: Vec<Release>, current: Version) -> News {
    let Some(latest) = releases.iter().map(|r| r.version).max() else {
        return News::Nothing;
    };
    let newer = releases.into_iter().filter(|r| r.version > current);
    match newer.max_by_key(|r| (!r.prerelease, r.version)) {
        Some(release) => News::Newer(release),
        None if latest < current => News::Unreleased(latest),
        None => News::Nothing,
    }
}

fn agent() -> Agent {
    let wait = Some(Duration::from_secs(30));
    Agent::config_builder()
        .tls_config(web::tls())
        .https_only(true)
        .user_agent(concat!("Rust-Mayhem/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(wait)
        .timeout_recv_response(wait)
        .timeout_per_read(wait)
        .build()
        .into()
}

fn digest(hash: impl AsRef<[u8]>) -> String {
    let hex: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// Where the new version goes until it is complete.
fn download_path(program: &Path) -> PathBuf {
    program.with_extension("download")
}

/// Where the previous version goes. Windows cannot delete a program while it runs, but it
/// can rename it.
fn old_path(program: &Path) -> PathBuf {
    program.with_extension("old")
}

/// Downloads a release and puts it in the place of `program`, which may be running. The new
/// version runs from the next start on. If anything fails, the program stays as it was.
/// Reports the progress in percent.
pub fn install(release: &Release, program: &Path, progress: impl FnMut(u8)) -> Result<()> {
    let asset = &release.program;
    ensure!(
        asset.browser_download_url.starts_with(DOWNLOADS),
        "the download is not where it should be"
    );
    ensure!(asset.size <= LARGEST, "the download is too large");
    let answer = agent()
        .get(&asset.browser_download_url)
        .call()
        .context("the download did not start")?;
    let download = download_path(program);
    let result = save(answer.into_body().into_reader(), asset, &download, progress)
        .and_then(|()| swap(program, &download));
    if result.is_err() {
        let _ = fs::remove_file(&download);
    }
    result
}

/// Writes the download to a file and makes sure that it is exactly what was released.
fn save(mut from: impl Read, asset: &Asset, to: &Path, mut progress: impl FnMut(u8)) -> Result<()> {
    let mut file = File::create(to).context("cannot write to the folder of the program")?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut done = 0;
    let mut told = None;
    loop {
        let read = from
            .read(&mut buffer)
            .context("the download was interrupted")?;
        if read == 0 {
            break;
        }
        done += read as u64;
        ensure!(done <= asset.size, "the download is larger than announced");
        hash.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .context("the download could not be saved")?;
        let percent = (done * 100 / asset.size) as u8;
        if told != Some(percent) {
            told = Some(percent);
            progress(percent);
        }
    }
    file.sync_all()?;
    if asset.digest != Some(digest(hash.finalize())) {
        bail!("the download is damaged");
    }
    Ok(())
}

fn swap(program: &Path, download: &Path) -> Result<()> {
    let old = old_path(program);
    if old.exists() {
        fs::remove_file(&old).context("an older version is still open")?;
    }
    fs::rename(program, &old).context("the program could not be replaced")?;
    if let Err(error) = fs::rename(download, program) {
        fs::rename(&old, program).with_context(|| {
            format!(
                "the program is now called {}, please rename it back",
                old.display()
            )
        })?;
        return Err(error).context("the program could not be replaced");
    }
    Ok(())
}

/// Deletes what an update left behind. Call this first, because right after an update it
/// also waits until the previous version has closed.
pub fn clean_up(program: &Path) {
    let _ = fs::remove_file(download_path(program));
    let old = old_path(program);
    let end = Instant::now() + CLOSING_TAKES;
    while old.exists() && fs::remove_file(&old).is_err() && Instant::now() < end {
        sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        let read = |name| Version::parse(name).map(|v| v.to_string());
        assert_eq!(read("v0.2.1").as_deref(), Some("v0.2.1"));
        let commented = read("v1.0.0 - Public release");
        assert_eq!(commented.as_deref(), Some("v1.0.0"));
        assert_eq!(read(" V1.20.3: Fixes").as_deref(), Some("v1.20.3"));
        for other in [
            "", "Beta", "1.0.0", "v1.0", "v1.0.0.0", "v1..0", "v1.0.0b", "vast",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
        assert!(Version(0, 10, 0) > Version(0, 9, 9));
        assert!(Version(1, 0, 0) > Version(0, 99, 99));
        let current = format!("v{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(Version::current().to_string(), current);
    }

    fn release(version: Version, prerelease: bool) -> Release {
        Release {
            version,
            name: version.to_string(),
            notes: String::new(),
            prerelease,
            program: Asset {
                name: "Rust.Mayhem.exe".into(),
                size: 3,
                digest: Some(digest(Sha256::digest(b"new"))),
                browser_download_url: DOWNLOADS.into(),
            },
        }
    }

    #[test]
    fn offers_the_right_release() {
        let full = |minor| release(Version(1, minor, 0), false);
        let pre = |minor| release(Version(1, minor, 0), true);
        let current = Version(1, 2, 0);
        for (releases, expected) in [
            (vec![], News::Nothing),
            (vec![full(2), full(1)], News::Nothing),
            (vec![full(1), full(4), full(3)], News::Newer(full(4))),
            (vec![pre(3), full(2)], News::Newer(pre(3))),
            (vec![pre(4), full(3)], News::Newer(full(3))),
            (vec![full(0), pre(1)], News::Unreleased(Version(1, 1, 0))),
        ] {
            assert_eq!(news(releases, current), expected);
        }
    }

    #[test]
    fn reads_what_github_sends() {
        let program = r#"{ "name": "Rust.Mayhem.exe", "size": 3, "digest": null,
                           "browser_download_url": "x", "state": "uploaded" }"#;
        let listed = |name: &str, draft: bool, assets: &str| {
            let text = format!(
                r#"{{ "name": {name}, "tag_name": "beta_01", "body": "Fixes\r\n",
                      "draft": {draft}, "prerelease": true, "assets": [{assets}] }}"#
            );
            serde_json::from_str::<Listed>(&text).unwrap().release()
        };
        let found = listed(r#""v1.0.0 - Public""#, false, program).unwrap();
        assert_eq!(
            (found.name.as_str(), found.notes.as_str()),
            ("v1.0.0 - Public", "Fixes")
        );
        assert!(found.prerelease);
        assert_eq!(listed(r#""v1.0.0""#, true, program), None, "a draft");
        assert_eq!(
            listed(r#""v1.0.0""#, false, ""),
            None,
            "nothing uploaded yet"
        );
        assert_eq!(listed("null", false, program), None);
    }

    /// A folder with a program in it, deleted at the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("rust-mayhem-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("Macro.exe"), "current").unwrap();
            Self(folder)
        }
        fn program(&self) -> PathBuf {
            self.0.join("Macro.exe")
        }
        fn files(&self) -> Vec<(String, String)> {
            let files = fs::read_dir(&self.0).unwrap().map(|file| {
                let path = file.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, fs::read_to_string(path).unwrap())
            });
            let mut files: Vec<_> = files.collect();
            files.sort();
            files
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn replaces_the_program() {
        let folder = Folder::new("swap");
        let program = folder.program();
        let download = download_path(&program);
        let asset = release(Version(1, 0, 0), false).program;
        let mut seen = Vec::new();
        save(&b"new"[..], &asset, &download, |percent| seen.push(percent)).unwrap();
        assert_eq!(seen, [100]);
        fs::write(old_path(&program), "from an earlier update").unwrap();
        swap(&program, &download).unwrap();
        let file = |name: &str, text: &str| (name.to_string(), text.to_string());
        let new = file("Macro.exe", "new");
        assert_eq!(folder.files(), [new.clone(), file("Macro.old", "current")]);
        clean_up(&program);
        assert_eq!(folder.files(), [new]);
    }

    #[test]
    fn keeps_the_program_if_something_fails() {
        let folder = Folder::new("keep");
        let program = folder.program();
        let download = download_path(&program);
        let mut asset = release(Version(1, 0, 0), false).program;
        for wrong in [&b"bad"[..], b"ne", b"newer"] {
            assert!(save(wrong, &asset, &download, |_| ()).is_err());
        }
        asset.digest = None;
        assert!(save(&b"new"[..], &asset, &download, |_| ()).is_err());
        clean_up(&program);
        // Without a download, the program gets its name back.
        assert!(swap(&program, &download).is_err());
        assert_eq!(folder.files(), [("Macro.exe".into(), "current".into())]);
    }

    /// cargo test --lib -- --ignored downloads_a_release
    #[test]
    #[ignore = "downloads the latest release from GitHub"]
    fn downloads_a_release() {
        let text = agent()
            .get(RELEASES)
            .call()
            .unwrap()
            .body_mut()
            .read_to_string();
        let listed: Vec<Listed> = serde_json::from_str(&text.unwrap()).unwrap();
        let releases = listed.into_iter().filter_map(Listed::release).collect();
        let News::Newer(release) = news(releases, Version(0, 0, 0)) else {
            panic!("no releases");
        };
        let folder = Folder::new("download");
        let mut last = 0;
        install(&release, &folder.program(), |percent| last = percent).unwrap();
        assert_eq!(last, 100);
        let size = fs::metadata(folder.program()).unwrap().len();
        assert_eq!(size, release.program.size);
        println!("{} with {size} bytes", release.name);
    }
}
