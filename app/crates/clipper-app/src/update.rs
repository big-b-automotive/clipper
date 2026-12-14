//! Looking for a newer Clipper and installing it. Only the window goes online; the recorder
//! never does. Nothing here sends anything about the user: one GET with the user agent
//! "Clipper".
//!
//! Trust: the release JSON comes from api.github.com over TLS; the installer is accepted only
//! if its size and SHA-256 match what that JSON says for the asset we expect by name. URLs we
//! open or download from are built from the validated version, never copied from the reply.

use crate::commands::AppState;
use clipper_core::paths;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const REPO: &str = "big-b-automotive/clipper";
/// About once a day, unless the user asks.
const CHECK_EVERY_S: u64 = 86_400;
const MAX_API_BYTES: u64 = 1 << 20;
const MAX_SETUP_BYTES: u64 = 300 << 20;
const MAX_REDIRECTS: usize = 5;
const SETUP_ARGS: [&str; 4] = ["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE=1"];

/// `x.y.z` for a release, the short commit hash for any other build.
pub const CURRENT: &str = env!("CLIPPER_VERSION");

// ---- versions

/// Strict `x.y.z`: digits only, no signs, no leading zeros, no suffix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.split('.');
        let mut part = || {
            let p = it.next()?;
            let ok = !p.is_empty()
                && p.len() <= 9
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p == "0" || !p.starts_with('0'));
            ok.then(|| p.parse::<u32>().ok()).flatten()
        };
        let v = Self(part()?, part()?, part()?);
        it.next().is_none().then_some(v)
    }

    /// `v1.2.3`, the tag form.
    pub fn parse_tag(tag: &str) -> Option<Self> {
        Self::parse(tag.strip_prefix('v')?)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

fn current() -> Version {
    // A build that is not a release is never offered an update: it may well be newer.
    Version::parse(CURRENT).unwrap_or(if cfg!(test) {
        Version(0, 1, 0)
    } else {
        Version(u32::MAX, 0, 0)
    })
}

// ---- where to ask

/// Where requests go. Fixed in release builds; tests and debug builds may point it at a
/// local server through `CLIPPER_UPDATE_BASE` (plain http, one host for everything).
#[derive(Clone, Debug)]
pub struct Base {
    api: String,
    web: String,
    /// Plain http to one local origin. Only the cfg'd constructor below can set it.
    local: bool,
}

impl Base {
    pub fn github() -> Self {
        Self {
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
            local: false,
        }
    }

    #[cfg(any(test, debug_assertions))]
    pub fn local(origin: &str) -> Self {
        Self {
            api: origin.into(),
            web: origin.into(),
            local: true,
        }
    }

    /// The real one, or in debug builds the override.
    pub fn from_env() -> Self {
        #[cfg(any(test, debug_assertions))]
        if let Some(o) = std::env::var("CLIPPER_UPDATE_BASE")
            .ok()
            .filter(|o| o.starts_with("http://127.0.0.1:") || o.starts_with("http://localhost:"))
        {
            return Self::local(&o);
        }
        Self::github()
    }

    fn is_local(&self) -> bool {
        self.local
    }

    fn latest_url(&self) -> String {
        format!("{}/repos/{REPO}/releases/latest", self.api)
    }

    pub fn page_url(&self, v: Version) -> String {
        format!("{}/{REPO}/releases/tag/v{v}", self.web)
    }

    fn setup_url(&self, v: Version) -> String {
        format!(
            "{}/{REPO}/releases/download/v{v}/{}",
            self.web,
            setup_name(v)
        )
    }

    /// May a request (or a redirect) go to `url`? https to GitHub's own hosts only.
    fn allows(&self, url: &str) -> bool {
        if self.is_local() {
            return url
                .strip_prefix(&self.api)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        }
        let Some(rest) = url.strip_prefix("https://") else {
            return false;
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let host = &rest[..end];
        // No user info and no odd ports: the host must be exactly what we judge.
        let plain = !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
        plain
            && (host == "github.com"
                || host == "api.github.com"
                || host
                    .strip_suffix(".githubusercontent.com")
                    .is_some_and(|sub| !sub.is_empty() && !sub.starts_with('.')))
    }
}

fn setup_name(v: Version) -> String {
    format!("Clipper-{v}-setup.exe")
}

// ---- the release reply

#[derive(Debug, PartialEq)]
pub struct Release {
    pub version: Version,
    /// The installer asset, only if the reply gives its size and a SHA-256 for it.
    pub setup: Option<Setup>,
}

#[derive(Debug, PartialEq)]
pub struct Setup {
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    size: u64,
    digest: Option<String>,
}

pub fn parse_release(json: &[u8]) -> Result<Release, String> {
    let raw: RawRelease = serde_json::from_slice(json)
        .map_err(|_| "GitHub's answer was not what Clipper expected.".to_string())?;
    let version = Version::parse_tag(&raw.tag_name)
        .ok_or_else(|| "The latest release has a version Clipper cannot read.".to_string())?;
    let want = setup_name(version);
    let setup = raw.assets.iter().find(|a| a.name == want).and_then(|a| {
        let hex = a.digest.as_deref()?.strip_prefix("sha256:")?;
        let ok = hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        (ok && a.size > 0 && a.size <= MAX_SETUP_BYTES).then(|| Setup {
            size: a.size,
            sha256: hex.to_ascii_lowercase(),
        })
    });
    Ok(Release { version, setup })
}

// ---- HTTP

fn agent(base: &Base) -> Result<ureq::Agent, String> {
    let tls = ureq::native_tls::TlsConnector::builder()
        .min_protocol_version(Some(ureq::native_tls::Protocol::Tlsv12))
        .build()
        .map_err(|e| format!("Windows could not set up a secure connection: {e}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(tls))
        .user_agent("Clipper")
        .https_only(!base.is_local())
        // Redirects are followed by hand so each hop can be checked.
        .redirects(0)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(20))
        .build())
}

fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, _) => format!("GitHub answered with an error ({code})."),
        ureq::Error::Transport(t) => {
            format!(
                "Could not reach GitHub: {}",
                t.message().unwrap_or("no answer")
            )
        }
    }
}

/// `None` for a 404, which for the release lookup means none has been published yet.
fn get(base: &Base, url: &str, accept: &str) -> Result<Option<ureq::Response>, String> {
    let agent = agent(base)?;
    let mut url = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        if !base.allows(&url) {
            return Err(
                "Clipper only talks to GitHub and refused to follow a link elsewhere.".into(),
            );
        }
        let resp = match agent
            .get(&url)
            .set("Accept", accept)
            .set("X-GitHub-Api-Version", "2022-11-28")
            .call()
        {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => return Err(describe(e)),
        };
        if (300..400).contains(&resp.status()) {
            let loc = resp
                .header("location")
                .ok_or("GitHub sent a redirect without a place to go.")?;
            url = match loc.strip_prefix('/') {
                // Same origin, path only.
                Some(_) if !loc.starts_with("//") => format!("{}{loc}", origin_of(&url)),
                _ => loc.to_string(),
            };
            continue;
        }
        return Ok(Some(resp));
    }
    Err("GitHub redirected too many times.".into())
}

fn origin_of(url: &str) -> &str {
    let after = url.find("://").map_or(0, |i| i + 3);
    let end = url[after..].find('/').map_or(url.len(), |i| after + i);
    &url[..end]
}

fn read_capped(resp: ureq::Response, max: u64) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    resp.into_reader()
        .take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("The download was interrupted: {e}"))?;
    if out.len() as u64 > max {
        return Err("GitHub's answer was unexpectedly large.".into());
    }
    Ok(out)
}

/// The latest published release, or `None` when there is none yet.
pub fn fetch_latest(base: &Base) -> Result<Option<Release>, String> {
    match get(base, &base.latest_url(), "application/vnd.github+json")? {
        None => Ok(None),
        Some(r) => parse_release(&read_capped(r, MAX_API_BYTES)?).map(Some),
    }
}

// ---- the daily check and its cache

#[derive(Serialize, Deserialize, Debug, Default, PartialEq)]
#[serde(default)]
struct Cache {
    checked_unix: u64,
    /// The newest version seen at the last successful check.
    latest: Option<String>,
}

fn cache_file() -> PathBuf {
    paths::data_dir().join("update.json")
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A clock set back counts as due, or the check would stay silent for years.
fn due(c: Option<&Cache>, now: u64) -> bool {
    c.is_none_or(|c| c.checked_unix > now || now - c.checked_unix >= CHECK_EVERY_S)
}

/// What one check learned, remembering the earlier answer when this one failed.
fn updated_cache(old: Option<Cache>, result: &Result<Option<Release>, String>, now: u64) -> Cache {
    let kept = old.and_then(|c| c.latest);
    Cache {
        checked_unix: now,
        latest: match result {
            Ok(r) => r.as_ref().map(|r| r.version.to_string()),
            // A failed try still counts as today's try, but the last answer stays.
            Err(_) => kept,
        },
    }
}

/// Set by "Check now": its answer is shown even with the daily check switched off.
static MANUAL_SEEN: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Debug, PartialEq)]
pub struct UpdateInfo {
    pub current: String,
    /// Set only when it is newer than this copy.
    pub latest: Option<String>,
    /// Installed with the setup program, so it can update itself.
    pub installed: bool,
}

pub fn is_installed() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("unins000.exe")))
        .is_some_and(|p| p.is_file())
}

fn info_from(cache: Option<&Cache>, show: bool, installed: bool) -> UpdateInfo {
    let latest = cache
        .and_then(|c| c.latest.as_deref())
        .and_then(Version::parse)
        .filter(|v| show && *v > current())
        .map(|v| v.to_string());
    UpdateInfo {
        current: CURRENT.into(),
        latest,
        installed,
    }
}

/// From the cache only; never goes online.
pub fn info(check_updates: bool) -> UpdateInfo {
    let cache: Option<Cache> = paths::read_json(&cache_file());
    info_from(
        cache.as_ref(),
        check_updates || MANUAL_SEEN.load(Ordering::SeqCst),
        is_installed(),
    )
}

/// Asks GitHub and records the answer. Blocks: call off the UI thread.
pub fn check(base: &Base, manual: bool) -> Result<UpdateInfo, String> {
    let result = fetch_latest(base);
    let old = paths::read_json(&cache_file());
    let cache = updated_cache(old, &result, now_unix());
    if let Err(e) = paths::write_json(&cache_file(), &cache) {
        tracing::warn!("could not save the update check: {e:#}");
    }
    if manual {
        MANUAL_SEEN.store(true, Ordering::SeqCst);
    }
    match result {
        Err(e) if manual => Err(e),
        Err(e) => {
            // Silent for the user: a quiet network is not their problem.
            tracing::info!("update check failed: {e}");
            Ok(info(true))
        }
        Ok(_) => Ok(info_from(Some(&cache), true, is_installed())),
    }
}

/// The once-a-day check, if it is due and allowed. True when something was asked.
pub fn check_if_due(base: &Base, enabled: bool) -> bool {
    let cache: Option<Cache> = paths::read_json(&cache_file());
    if !enabled || !due(cache.as_ref(), now_unix()) {
        return false;
    }
    let _ = check(base, false);
    true
}

// ---- installing

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Progress {
    /// `downloading`, `verifying` or `installing`.
    pub state: &'static str,
    pub done: u64,
    pub total: u64,
}

static UPDATING: AtomicBool = AtomicBool::new(false);

/// Why an update must wait, in words for the user. Recording is deliberately not a reason:
/// the installer asks the recorder to quit, which saves what is pending, and interrupting
/// clipping is what anyone expects of an update.
pub fn busy_reason(state: &AppState) -> Option<&'static str> {
    let jobs = state.jobs.lock().unwrap_or_else(|e| e.into_inner()).len();
    let trims = state
        .trims
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .any_busy();
    (jobs > 0 || trims).then_some("A trim or export is still running. Update when it finishes.")
}

pub fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Streams `url` into `dest`, which only ever holds exactly what matched `want`.
fn download(
    base: &Base,
    url: &str,
    want: &Setup,
    dest: &Path,
    progress: &dyn Fn(Progress),
) -> Result<(), String> {
    let resp = match get(base, url, "application/octet-stream")? {
        Some(r) => r,
        None => return Err("The installer is missing from this release.".into()),
    };
    if let Some(len) = resp
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        && len != want.size
    {
        return Err("The installer is not the size GitHub listed, so it was not used.".into());
    }
    let part = dest.with_extension("exe.part");
    let result = (|| {
        let mut file = std::fs::File::create(&part)
            .map_err(|e| format!("Could not save the installer: {e}"))?;
        let mut hash = Sha256::new();
        let mut reader = resp.into_reader().take(want.size + 1);
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        let mut last = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("The download was interrupted: {e}"))?;
            if n == 0 {
                break;
            }
            done += n as u64;
            if done > want.size {
                return Err(
                    "The installer is larger than GitHub listed, so it was not used.".into(),
                );
            }
            hash.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|e| format!("Could not save the installer: {e}"))?;
            if done - last >= 256 * 1024 || done == want.size {
                last = done;
                progress(Progress {
                    state: "downloading",
                    done,
                    total: want.size,
                });
            }
        }
        file.flush()
            .map_err(|e| format!("Could not save the installer: {e}"))?;
        drop(file);
        progress(Progress {
            state: "verifying",
            done,
            total: want.size,
        });
        if done != want.size {
            return Err("The download ended early. Try again.".into());
        }
        if hex(&hash.finalize()) != want.sha256 {
            return Err("The installer did not match its checksum, so it was not run.".into());
        }
        std::fs::rename(&part, dest).map_err(|e| format!("Could not save the installer: {e}"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Everything the install needs from the outside, so it can be tested.
pub struct Install<'a> {
    pub base: &'a Base,
    pub dir: &'a Path,
    /// Re-asked before the installer starts, after a possibly long download.
    pub busy: &'a dyn Fn() -> Option<&'static str>,
    pub progress: &'a dyn Fn(Progress),
    pub launch: &'a dyn Fn(&Path) -> std::io::Result<()>,
}

/// Downloads, verifies and starts the installer for `version`. On success the installer is
/// running and will close this program.
pub fn install(version: Version, ctx: &Install) -> Result<(), String> {
    if version <= current() {
        return Err("This copy is already up to date.".into());
    }
    if let Some(why) = (ctx.busy)() {
        return Err(why.into());
    }
    let release = fetch_latest(ctx.base)?.ok_or("There is no release to install.")?;
    if release.version != version {
        return Err("A different version came out meanwhile. Check for updates again.".into());
    }
    let want = release
        .setup
        .ok_or("This release has no installer Clipper can check, so it was not used.")?;
    let _ = std::fs::remove_dir_all(ctx.dir);
    std::fs::create_dir_all(ctx.dir)
        .map_err(|e| format!("Could not prepare a download folder: {e}"))?;
    let dest = ctx.dir.join(setup_name(version));
    download(
        ctx.base,
        &ctx.base.setup_url(version),
        &want,
        &dest,
        ctx.progress,
    )?;
    if let Some(why) = (ctx.busy)() {
        let _ = std::fs::remove_file(&dest);
        return Err(why.into());
    }
    (ctx.launch)(&dest).map_err(|e| format!("Could not start the installer: {e}"))?;
    (ctx.progress)(Progress {
        state: "installing",
        done: 0,
        total: 0,
    });
    Ok(())
}

pub fn launch_setup(path: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // DETACHED_PROCESS: the installer outlives us, since it closes us.
    std::process::Command::new(path)
        .args(SETUP_ARGS)
        .creation_flags(0x0000_0008)
        .spawn()
        .map(drop)
}

/// Only one update at a time. Held until the program exits once the installer runs.
pub struct Claim;

impl Claim {
    pub fn take() -> Option<Self> {
        UPDATING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then_some(Self)
    }

    /// The installer is running: stay claimed so no second one starts.
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        UPDATING.store(false, Ordering::SeqCst);
    }
}

pub fn download_dir() -> PathBuf {
    paths::spill_dir().join("update")
}

/// Opens the release page in the browser. Takes only a validated version.
pub fn open_release_page(base: &Base, version: &str) -> Result<(), String> {
    let v = Version::parse(version).ok_or("That is not a version number.")?;
    open_url(&base.page_url(v))
}

fn open_url(url: &str) -> Result<(), String> {
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{HSTRING, w},
    };
    // SAFETY: plain strings; the call has no out parameters.
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean success.
    if r.0 as usize > 32 {
        Ok(())
    } else {
        Err("Could not open your browser.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{Arc, Mutex, atomic::AtomicUsize},
    };

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn the_build_version_is_a_release_or_a_commit() {
        let hash = CURRENT.len() == 7 && CURRENT.bytes().all(|b| b.is_ascii_hexdigit());
        assert!(
            Version::parse(CURRENT).is_some() || hash || CURRENT == "dev",
            "{CURRENT}"
        );
    }

    #[test]
    fn versions_are_strict_and_ordered() {
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1.2.3-rc1",
            "1.2.3+b",
            " 1.2.3",
            "01.2.3",
            "1.02.3",
            "-1.2.3",
            "+1.2.3",
            "1..3",
            "1.2.",
            "v1.2.3",
            "1.2.3 ",
            "99999999999.0.0",
            "１.2.3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Version::parse("0.0.0"), Some(Version(0, 0, 0)));
        assert!(v("1.10.0") > v("1.9.9"), "numbers, not text");
        assert!(v("2.0.0") > v("1.99.99"));
        assert!(v("0.1.1") > v("0.1.0"));
        assert_eq!(Version::parse_tag("v1.2.3"), Some(v("1.2.3")));
        assert_eq!(Version::parse_tag("1.2.3"), None);
        assert_eq!(Version::parse_tag("vv1.2.3"), None);
        assert_eq!(v("12.3.4").to_string(), "12.3.4");
    }

    const HEX: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

    fn release_json(tag: &str, asset: &str, size: u64, digest: &str) -> String {
        serde_json::json!({
            "tag_name": tag,
            "assets": [
                {"name": "Clipper-9.9.9.zip", "size": 5, "digest": "sha256:00"},
                {"name": asset, "size": size, "digest": digest},
            ]
        })
        .to_string()
    }

    #[test]
    fn release_reply_needs_the_exact_asset_and_a_digest() {
        let ok = parse_release(
            release_json(
                "v1.2.3",
                "Clipper-1.2.3-setup.exe",
                10,
                &format!("sha256:{HEX}"),
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(ok.version, v("1.2.3"));
        assert_eq!(
            ok.setup,
            Some(Setup {
                size: 10,
                sha256: HEX.into()
            })
        );
        let no_setup = |asset: &str, size, digest: &str| {
            parse_release(release_json("v1.2.3", asset, size, digest).as_bytes())
                .unwrap()
                .setup
        };
        // Wrong name, other version's installer, bad or missing digest, no size, absurd size.
        assert_eq!(
            no_setup("Clipper-1.2.4-setup.exe", 10, &format!("sha256:{HEX}")),
            None
        );
        assert_eq!(no_setup("evil.exe", 10, &format!("sha256:{HEX}")), None);
        assert_eq!(no_setup("Clipper-1.2.3-setup.exe", 10, "sha256:abcd"), None);
        assert_eq!(
            no_setup("Clipper-1.2.3-setup.exe", 10, &format!("md5:{HEX}")),
            None
        );
        assert_eq!(no_setup("Clipper-1.2.3-setup.exe", 10, ""), None);
        assert_eq!(
            no_setup("Clipper-1.2.3-setup.exe", 0, &format!("sha256:{HEX}")),
            None
        );
        assert_eq!(
            no_setup(
                "Clipper-1.2.3-setup.exe",
                MAX_SETUP_BYTES + 1,
                &format!("sha256:{HEX}")
            ),
            None
        );
        let missing =
            br#"{"tag_name":"v1.2.3","assets":[{"name":"Clipper-1.2.3-setup.exe","size":3}]}"#;
        assert_eq!(parse_release(missing).unwrap().setup, None);
        // Uppercase digits are accepted and compared lowercase.
        let up = parse_release(
            release_json(
                "v1.2.3",
                "Clipper-1.2.3-setup.exe",
                10,
                &format!("sha256:{}", HEX.to_uppercase()),
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(up.setup.unwrap().sha256, HEX);
        for bad in [
            &b"not json"[..],
            b"{}",
            br#"{"tag_name":"1.2.3"}"#,
            br#"{"tag_name":"v1.2"}"#,
            br#"{"tag_name":"v1.2.3-rc1"}"#,
        ] {
            assert!(
                parse_release(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn only_github_over_https_is_allowed() {
        let b = Base::github();
        for ok in [
            "https://api.github.com/repos/big-b-automotive/clipper/releases/latest",
            "https://github.com/big-b-automotive/clipper/releases/download/v1.0.0/x.exe",
            "https://objects.githubusercontent.com/abc?x=1",
            "https://release-assets.githubusercontent.com/a/b",
        ] {
            assert!(b.allows(ok), "{ok}");
        }
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.com/x",
            "https://evilgithub.com/x",
            "https://evil.com/github.com",
            "https://github.com@evil.com/x",
            "https://github.com:8443/x",
            "https://githubusercontent.com/x",
            "https://.githubusercontent.com/x",
            "https://x.githubusercontent.com.evil.com/x",
            "https://GITHUB.com/x",
            "https://x_y.githubusercontent.com/x",
            "ftp://github.com/x",
            "file:///c:/x",
            "//github.com/x",
            "",
        ] {
            assert!(!b.allows(bad), "{bad}");
        }
        let local = Base::local("http://127.0.0.1:9");
        assert!(local.allows("http://127.0.0.1:9/x"));
        assert!(!local.allows("http://127.0.0.1:99/x"));
        assert!(!local.allows("https://github.com/x"));
    }

    #[test]
    fn urls_come_from_the_version() {
        let b = Base::github();
        assert_eq!(
            b.page_url(v("1.2.3")),
            "https://github.com/big-b-automotive/clipper/releases/tag/v1.2.3"
        );
        assert_eq!(
            b.setup_url(v("1.2.3")),
            "https://github.com/big-b-automotive/clipper/releases/download/v1.2.3/Clipper-1.2.3-setup.exe"
        );
        assert!(open_release_page(&b, "1.2.3/../../evil").is_err());
        assert!(open_release_page(&b, "").is_err());
    }

    #[test]
    fn check_is_due_once_a_day() {
        let c = |t| Cache {
            checked_unix: t,
            latest: None,
        };
        assert!(due(None, 1_000_000));
        assert!(!due(Some(&c(1_000_000)), 1_000_000 + CHECK_EVERY_S - 1));
        assert!(due(Some(&c(1_000_000)), 1_000_000 + CHECK_EVERY_S));
        assert!(due(Some(&c(2_000_000)), 1_000_000), "clock set back");
    }

    #[test]
    fn a_failed_check_keeps_the_last_answer() {
        let old = || {
            Some(Cache {
                checked_unix: 1,
                latest: Some("1.5.0".into()),
            })
        };
        let rel = |s: &str| Release {
            version: v(s),
            setup: None,
        };
        let fail: Result<Option<Release>, String> = Err("offline".into());
        assert_eq!(
            updated_cache(old(), &fail, 9).latest.as_deref(),
            Some("1.5.0")
        );
        assert_eq!(updated_cache(old(), &fail, 9).checked_unix, 9);
        assert_eq!(
            updated_cache(old(), &Ok(Some(rel("1.6.0"))), 9)
                .latest
                .as_deref(),
            Some("1.6.0")
        );
        assert_eq!(
            updated_cache(old(), &Ok(None), 9).latest,
            None,
            "no release: up to date"
        );
    }

    #[test]
    fn info_shows_only_newer_versions_and_respects_the_switch() {
        let mk = |s: &str| Cache {
            checked_unix: 1,
            latest: Some(s.into()),
        };
        let newer = format!("{}.0.0", current().0 + 1);
        assert_eq!(
            info_from(Some(&mk(&newer)), true, true).latest.as_deref(),
            Some(newer.as_str())
        );
        assert_eq!(info_from(Some(&mk(&newer)), false, true).latest, None);
        assert_eq!(
            info_from(Some(&mk(CURRENT)), true, true).latest,
            None,
            "same version"
        );
        assert_eq!(
            info_from(Some(&mk("0.0.1")), true, true).latest,
            None,
            "older"
        );
        assert_eq!(info_from(Some(&mk("junk")), true, true).latest, None);
        assert_eq!(info_from(None, true, false).latest, None);
        assert!(!info_from(None, true, false).installed);
    }

    // ---- a tiny local server to test the real HTTP path (plain http, never TLS)

    type Handler = Box<dyn Fn(&str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync>;

    struct Server {
        origin: String,
        hits: Arc<AtomicUsize>,
    }

    fn serve(handler: Handler) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let hits = Arc::new(AtomicUsize::new(0));
        let h2 = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { return };
                let mut line = String::new();
                let mut r = BufReader::new(s.try_clone().unwrap());
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                // Skip the headers.
                loop {
                    let mut l = String::new();
                    if r.read_line(&mut l).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                h2.fetch_add(1, Ordering::SeqCst);
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (code, headers, body) = handler(&path);
                let mut head = format!(
                    "HTTP/1.1 {code} X\r\nConnection: close\r\nContent-Length: {}\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                head.push_str("\r\n");
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });
        Server { origin, hits }
    }

    fn ok(body: impl Into<Vec<u8>>) -> (u16, Vec<(String, String)>, Vec<u8>) {
        (200, vec![], body.into())
    }

    const LATEST: &str = "/repos/big-b-automotive/clipper/releases/latest";

    #[test]
    fn fetch_latest_reads_the_release_and_treats_404_as_none() {
        let body = release_json(
            "v1.2.3",
            "Clipper-1.2.3-setup.exe",
            10,
            &format!("sha256:{HEX}"),
        );
        let s = serve(Box::new(move |p| {
            if p == LATEST {
                ok(body.clone())
            } else {
                (404, vec![], vec![])
            }
        }));
        let got = fetch_latest(&Base::local(&s.origin)).unwrap().unwrap();
        assert_eq!(got.version, v("1.2.3"));
        let none = serve(Box::new(|_| (404, vec![], b"{}".to_vec())));
        assert_eq!(fetch_latest(&Base::local(&none.origin)).unwrap(), None);
        let broken = serve(Box::new(|_| (500, vec![], vec![])));
        assert!(
            fetch_latest(&Base::local(&broken.origin))
                .unwrap_err()
                .contains("500")
        );
        let junk = serve(Box::new(|_| ok("<html>")));
        assert!(fetch_latest(&Base::local(&junk.origin)).is_err());
        // Nothing listening.
        assert!(fetch_latest(&Base::local("http://127.0.0.1:1")).is_err());
    }

    #[test]
    fn an_oversized_reply_is_refused() {
        let s = serve(Box::new(|_| ok(vec![b' '; (MAX_API_BYTES + 10) as usize])));
        assert!(
            fetch_latest(&Base::local(&s.origin))
                .unwrap_err()
                .contains("large")
        );
    }

    #[test]
    fn redirects_are_followed_only_within_the_base() {
        let s = serve(Box::new(|p| match p {
            "/a" => (302, vec![("Location".into(), "/b".into())], vec![]),
            "/b" => ok("fine"),
            "/away" => (
                302,
                vec![("Location".into(), "https://evil.example/x".into())],
                vec![],
            ),
            "/loop" => (302, vec![("Location".into(), "/loop".into())], vec![]),
            _ => (404, vec![], vec![]),
        }));
        let base = Base::local(&s.origin);
        let url = |p: &str| format!("{}{p}", s.origin);
        let body = |f: Option<ureq::Response>| match f {
            Some(r) => read_capped(r, 100).unwrap(),
            None => b"404".to_vec(),
        };
        assert_eq!(body(get(&base, &url("/a"), "*/*").unwrap()), b"fine");
        assert!(
            get(&base, &url("/away"), "*/*")
                .unwrap_err()
                .contains("only talks to GitHub")
        );
        assert!(
            get(&base, &url("/loop"), "*/*")
                .unwrap_err()
                .contains("too many")
        );
    }

    fn install_env(
        s: &Server,
        busy: &Mutex<Option<&'static str>>,
        launched: &Mutex<Vec<PathBuf>>,
        steps: &Mutex<Vec<&'static str>>,
        dir: &Path,
        version: Version,
    ) -> Result<(), String> {
        let base = Base::local(&s.origin);
        install(
            version,
            &Install {
                base: &base,
                dir,
                busy: &|| *busy.lock().unwrap(),
                progress: &|p| {
                    let mut st = steps.lock().unwrap();
                    if st.last() != Some(&p.state) {
                        st.push(p.state);
                    }
                },
                launch: &|p| {
                    launched.lock().unwrap().push(p.to_path_buf());
                    Ok(())
                },
            },
        )
    }

    fn newer_version() -> Version {
        Version(current().0 + 1, 0, 0)
    }

    fn setup_server(payload: Vec<u8>, digest_of: Vec<u8>, size: u64) -> Server {
        let nv = newer_version();
        let digest = hex(&Sha256::digest(&digest_of));
        let json = release_json(
            &format!("v{nv}"),
            &setup_name(nv),
            size,
            &format!("sha256:{digest}"),
        );
        let dl = format!("/{REPO}/releases/download/v{nv}/{}", setup_name(nv));
        serve(Box::new(move |p| {
            if p == LATEST {
                ok(json.clone())
            } else if p == dl {
                // Through a redirect, as GitHub does.
                (302, vec![("Location".into(), "/blob".into())], vec![])
            } else if p == "/blob" {
                ok(payload.clone())
            } else {
                (404, vec![], vec![])
            }
        }))
    }

    #[test]
    fn install_downloads_verifies_then_launches() {
        let payload = vec![7u8; 700_000];
        let s = setup_server(payload.clone(), payload.clone(), payload.len() as u64);
        let (d, busy, launched, steps) = (
            tempfile::tempdir().unwrap(),
            Mutex::new(None),
            Mutex::new(vec![]),
            Mutex::new(vec![]),
        );
        install_env(
            &s,
            &busy,
            &launched,
            &steps,
            &d.path().join("u"),
            newer_version(),
        )
        .unwrap();
        let l = launched.lock().unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(std::fs::read(&l[0]).unwrap(), payload);
        assert_eq!(
            l[0].file_name().unwrap().to_string_lossy(),
            setup_name(newer_version())
        );
        assert_eq!(
            *steps.lock().unwrap(),
            ["downloading", "verifying", "installing"]
        );
        assert!(!l[0].with_extension("exe.part").exists());
    }

    #[test]
    fn a_wrong_hash_or_size_is_refused_and_leaves_nothing() {
        let payload = vec![7u8; 1000];
        let cases = [
            // Digest of something else.
            setup_server(payload.clone(), vec![8u8; 1000], 1000),
            // Listed smaller than served.
            setup_server(payload.clone(), payload.clone(), 999),
            // Listed larger than served.
            setup_server(payload.clone(), payload.clone(), 1001),
        ];
        for s in cases {
            let (d, busy, launched, steps) = (
                tempfile::tempdir().unwrap(),
                Mutex::new(None),
                Mutex::new(vec![]),
                Mutex::new(vec![]),
            );
            let dir = d.path().join("u");
            let r = install_env(&s, &busy, &launched, &steps, &dir, newer_version());
            assert!(r.is_err(), "{r:?}");
            assert!(launched.lock().unwrap().is_empty());
            assert_eq!(
                std::fs::read_dir(&dir).unwrap().count(),
                0,
                "no installer left behind"
            );
        }
    }

    #[test]
    fn a_missing_digest_or_other_version_is_refused() {
        let nv = newer_version();
        let no_digest = serve(Box::new(move |_| {
            ok(serde_json::json!({"tag_name": format!("v{nv}"), "assets": [{"name": setup_name(nv), "size": 5}]}).to_string())
        }));
        let (d, busy, launched, steps) = (
            tempfile::tempdir().unwrap(),
            Mutex::new(None),
            Mutex::new(vec![]),
            Mutex::new(vec![]),
        );
        let r = install_env(&no_digest, &busy, &launched, &steps, d.path(), nv);
        assert!(r.unwrap_err().contains("no installer Clipper can check"));
        let s = setup_server(vec![1; 10], vec![1; 10], 10);
        let other = Version(nv.0 + 1, 0, 0);
        assert!(
            install_env(&s, &busy, &launched, &steps, d.path(), other)
                .unwrap_err()
                .contains("different version")
        );
        assert!(install_env(&s, &busy, &launched, &steps, d.path(), current()).is_err());
        assert!(launched.lock().unwrap().is_empty());
    }

    #[test]
    fn busy_blocks_before_and_after_the_download() {
        let payload = vec![3u8; 100];
        let s = setup_server(payload.clone(), payload, 100);
        let (d, launched, steps) = (
            tempfile::tempdir().unwrap(),
            Mutex::new(vec![]),
            Mutex::new(vec![]),
        );
        let busy = Mutex::new(Some("an export"));
        let before = s.hits.load(Ordering::SeqCst);
        assert_eq!(
            install_env(&s, &busy, &launched, &steps, d.path(), newer_version()),
            Err("an export".into())
        );
        assert_eq!(
            s.hits.load(Ordering::SeqCst),
            before,
            "no request while busy"
        );
        // Busy only once the download is done: the file is dropped, nothing runs.
        let late = Mutex::new(None);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let base = Base::local(&s.origin);
        let r = install(
            newer_version(),
            &Install {
                base: &base,
                dir: &d.path().join("late"),
                busy: &|| (calls.fetch_add(1, Ordering::SeqCst) >= 1).then_some("a trim"),
                progress: &|_| {},
                launch: &|p| {
                    late.lock().unwrap().replace(p.to_path_buf());
                    Ok(())
                },
            },
        );
        assert_eq!(r, Err("a trim".into()));
        assert!(late.lock().unwrap().is_none());
        assert_eq!(std::fs::read_dir(d.path().join("late")).unwrap().count(), 0);
    }

    #[test]
    fn claims_are_exclusive() {
        let a = Claim::take().unwrap();
        assert!(Claim::take().is_none());
        drop(a);
        assert!(Claim::take().is_some());
    }
}
