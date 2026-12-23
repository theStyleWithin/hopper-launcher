mod classify;
mod walls;
mod device;

use classify::{builds_for, is_handoff, Asset, Build};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
#[cfg_attr(target_os = "android", allow(unused_imports))]
use std::process::{Command, Stdio};

const BUNDLED_MANIFEST: &str = include_str!("../../apps.json");

#[derive(Deserialize, Serialize, Clone)]
struct AppEntry {
    id: String,
    name: String,
    tagline: String,
    /// GitHub "owner/name"
    repo: String,
    #[serde(default)]
    accent: Option<String>,
    /// Operating systems this app's builds are not yet tested on.
    #[serde(default)]
    untested_on: Vec<String>,
    /// The Internet Archive item that holds this app's files, kept as a backup.
    #[serde(default)]
    archive: Option<String>,
    /// Follow one specific release (by its tag) instead of the repository's latest. For an experiment that
    /// lives beside the main app, such as a beta published as a pre-release.
    #[serde(default)]
    release_tag: Option<String>,
    /// Which tab shows this entry: "games" (Hopper Games) or "tools" (Hopper Tools, the default).
    #[serde(default)]
    tab: Option<String>,
    /// Which page of that tab shows this entry (1, 2, 3 ...; 1 when missing). Keeps a long line-up in tidy sets.
    #[serde(default)]
    page: Option<u32>,
    /// Follow the newest release even when it is marked as a pre-release (GitHub's "latest" skips those). For an
    /// app whose releases are all still pre-releases.
    #[serde(default)]
    prerelease: Option<bool>,
}

#[derive(Deserialize)]
struct Manifest {
    apps: Vec<AppEntry>,
}

#[derive(Deserialize, Serialize, Clone)]
struct InstalledApp {
    tag: String,
    /// The file the launcher starts.
    path: PathBuf,
    /// True when the app was unpacked into its own folder (portable zip builds).
    #[serde(default)]
    folder: bool,
    /// True when this is the user's own copy, found or chosen in place. The
    /// launcher runs it where it is and never moves, changes or deletes it.
    #[serde(default)]
    adopted: bool,
    /// Android only: the installed app's package name, read from its APK.
    #[serde(default)]
    package: Option<String>,
    /// A release the user chose to skip. The update prompt stays away until a newer one appears.
    #[serde(default)]
    ignored_version: Option<String>,
    /// The release file this was installed from, so updates stay on the same kind of build.
    #[serde(default)]
    build: Option<String>,
}

type State = HashMap<String, InstalledApp>;

#[derive(Serialize)]
struct AppInfo {
    #[serde(flatten)]
    entry: AppEntry,
    installed: bool,
    version: Option<String>,
    /// Installed as a whole folder, which may hold the app's own settings.
    folder: bool,
    /// The user's own copy, used in place.
    adopted: bool,
    path: Option<String>,
    /// The release the user skipped, if any.
    ignored_version: Option<String>,
    /// The release file the installed copy came from (e.g. which AppImage), when known.
    build: Option<String>,
}

/// What we know about where an app can be fetched from right now.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Source {
    /// Working, or simply nothing to report.
    Ok,
    /// The repository exists but has no release yet.
    NoRelease,
    /// The user's own internet looks down. Says nothing about GitHub.
    Offline,
    /// GitHub (or this one repository) is failing, but not for long enough to give up on it.
    Trouble,
    /// Gone for long enough, or confirmed twice: this app can no longer be delivered.
    Gone,
}

#[derive(Serialize)]
struct ReleaseInfo {
    id: String,
    tag: Option<String>,
    builds: Vec<Build>,
    error: Option<String>,
    source: Source,
    /// Total downloads of this app's programs, across every version and system.
    downloads: Option<u64>,
    /// When that number was read (Unix seconds). Older than now when it comes from the saved copy.
    downloads_at: Option<u64>,
}

#[derive(Serialize, Debug)]
struct InstallResult {
    tag: String,
    /// True when a published checksum matched the download.
    verified: bool,
    /// True when the file was handed to the system's own installer.
    handed_off: bool,
}

#[derive(Deserialize, Clone, Debug)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

// ---------- locations and manifest ----------

fn api_base() -> String {
    std::env::var("HOPPER_API_BASE").unwrap_or_else(|_| "https://api.github.com".into())
}

fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("hopper-launcher")
}

fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("HOPPER_DATA_DIR") {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "android")]
    if let Some(app) = APP.get() {
        use tauri::Manager;
        if let Ok(dir) = app.path().app_data_dir() {
            return dir.join("hopper-launcher");
        }
    }
    dirs::data_dir().unwrap_or_default().join("hopper-launcher")
}

// ---------- Android bridge ----------

#[cfg(target_os = "android")]
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

/// Calls a command of the native Android plugin (installing, launching, checking packages).
#[cfg(target_os = "android")]
fn android_call(command: &str, payload: serde_json::Value) -> Result<serde_json::Value, String> {
    let app = APP.get().ok_or("The launcher is still starting")?;
    tauri_plugin_hopper_android::call(app, command, payload)
}

/// Is an installed copy of this app actually there? On Android that means "is its package on the phone".
#[cfg(target_os = "android")]
fn is_present(s: &InstalledApp) -> bool {
    let Some(pkg) = s.package.as_deref() else { return false };
    android_call("isInstalled", serde_json::json!({ "packageName": pkg }))
        .map(|v| v["installed"].as_bool().unwrap_or(false))
        .unwrap_or(false)
}

#[cfg(not(target_os = "android"))]
fn is_present(s: &InstalledApp) -> bool {
    s.path.is_file()
}

fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

/// A user-edited manifest in the config folder overrides the bundled one.
fn load_manifest() -> Result<Vec<AppEntry>, String> {
    let text = fs::read_to_string(config_dir().join("apps.json")).unwrap_or_else(|_| BUNDLED_MANIFEST.to_string());
    serde_json::from_str::<Manifest>(&text)
        .map(|m| m.apps)
        .map_err(|e| format!("apps.json is invalid: {e}"))
}

fn find_app(id: &str) -> Result<AppEntry, String> {
    load_manifest()?
        .into_iter()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("unknown app: {id}"))
}

fn load_state() -> State {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(state: &State) -> Result<(), String> {
    fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(state_path(), text).map_err(|e| e.to_string())
}

// ---------- GitHub ----------

/// The last answer GitHub gave for each repo, with its ETag. Asking again with
/// "only if changed" costs GitHub almost nothing and does not use up the rate limit.
static RELEASE_CACHE: std::sync::Mutex<Option<HashMap<String, (String, Release)>>> = std::sync::Mutex::new(None);

fn cached_release(repo: &str) -> Option<(String, Release)> {
    RELEASE_CACHE.lock().ok()?.as_ref()?.get(repo).cloned()
}

/// The web client. Without timeouts a network that connects but goes nowhere could leave a check hanging
/// for minutes, so it gives up on connecting after 10 seconds (the numbers can be changed for tests).
fn http() -> ureq::Agent {
    let secs = |name: &str, default: u64| std::time::Duration::from_secs(std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default));
    ureq::AgentBuilder::new()
        .timeout_connect(secs("HOPPER_CONNECT_TIMEOUT_SECS", 10))
        .timeout_read(secs("HOPPER_READ_TIMEOUT_SECS", 60))
        .timeout_write(secs("HOPPER_WRITE_TIMEOUT_SECS", 30))
        .build()
}

/// Why a repository's releases could not be read.
#[derive(Debug, Clone, PartialEq)]
enum SourceError {
    /// The repository exists but has no release yet.
    NoRelease,
    /// GitHub says the repository does not exist, or is blocked (404 or 451 for the repo itself).
    Gone,
    /// GitHub is up but asked us to slow down.
    RateLimited,
    /// Could not get an answer: no network, DNS or connection trouble, a timeout, or a GitHub server error.
    Unreachable(String),
    Other(String),
}

impl SourceError {
    fn message(&self) -> String {
        match self {
            SourceError::NoRelease => "No release published yet".into(),
            SourceError::Gone => "No longer available".into(),
            SourceError::RateLimited => "Rate limit reached".into(),
            SourceError::Unreachable(_) => "Can't reach GitHub right now".into(),
            SourceError::Other(m) => m.clone(),
        }
    }
}

/// GitHub marks a real rate limit with headers. Any other "403" (a gateway, a captive portal, a block)
/// just means we could not get through.
// ---------- GitHub's rate limit ----------
//
// Without signing in GitHub allows only a limited number of questions per hour. When it says "enough", it
// also says when the limit resets. That moment is remembered so the launcher can show a countdown, stop
// asking until then (every extra question would be wasted), and try again by itself afterwards.

static RATE_RESET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Used when GitHub refuses without saying when to come back.
const RATE_FALLBACK_SECS: u64 = 15 * 60;
/// Never believe a wait longer than this.
const RATE_MAX_SECS: u64 = 2 * 60 * 60;

fn note_rate_limit(resp: &ureq::Response) -> SourceError {
    let now = unix_now();
    let reset = resp
        .header("x-ratelimit-reset")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|r| *r > now)
        .or_else(|| resp.header("retry-after").and_then(|v| v.trim().parse::<u64>().ok()).map(|secs| now + secs.max(1)))
        .unwrap_or(now + RATE_FALLBACK_SECS);
    RATE_RESET.store(reset.min(now + RATE_MAX_SECS), std::sync::atomic::Ordering::SeqCst);
    SourceError::RateLimited
}

/// When the limit lifts (Unix seconds), if GitHub has told us to wait and that time has not come yet.
fn rate_limited_until() -> Option<u64> {
    let reset = RATE_RESET.load(std::sync::atomic::Ordering::SeqCst);
    if reset > unix_now() {
        Some(reset)
    } else {
        if reset != 0 {
            RATE_RESET.store(0, std::sync::atomic::Ordering::SeqCst);
        }
        None
    }
}

#[derive(Serialize, Debug)]
struct RateStatus {
    /// When GitHub will answer again, or None when nothing is limited.
    reset_at: Option<u64>,
    /// The computer's clock, so the screen's countdown does not depend on the screen's own clock being right.
    now: u64,
}

#[tauri::command]
fn rate_limit_status() -> RateStatus {
    RateStatus { reset_at: rate_limited_until(), now: unix_now() }
}

fn forbidden(resp: &ureq::Response) -> SourceError {
    if resp.header("x-ratelimit-remaining") == Some("0") || resp.header("retry-after").is_some() {
        note_rate_limit(resp)
    } else {
        SourceError::Unreachable("access denied (HTTP 403)".into())
    }
}

/// Does the repository itself still exist? Ok(false) means GitHub says it is gone or blocked.
fn repo_exists(repo: &str) -> Result<bool, SourceError> {
    let url = format!("{}/repos/{repo}", api_base());
    match http().get(&url).set("User-Agent", "hopper-launcher").set("Accept", "application/vnd.github+json").call() {
        Ok(_) => Ok(true),
        Err(ureq::Error::Status(404 | 451, _)) => Ok(false),
        Err(ureq::Error::Status(429, r)) => Err(note_rate_limit(&r)),
        Err(ureq::Error::Status(403, r)) => Err(forbidden(&r)),
        Err(ureq::Error::Status(code, _)) => Err(SourceError::Unreachable(format!("HTTP {code}"))),
        Err(other) => Err(SourceError::Unreachable(other.to_string())),
    }
}

fn latest_release(repo: &str) -> Result<Release, String> {
    latest_release_typed(repo).map_err(|e| e.message())
}

fn latest_release_typed(repo: &str) -> Result<Release, SourceError> {
    release_typed(repo, None)
}

/// The release an app follows: the latest one, or the one tag its entry names.
fn app_release_typed(app: &AppEntry) -> Result<Release, SourceError> {
    if app.release_tag.is_none() && app.prerelease == Some(true) {
        return newest_release_typed(&app.repo);
    }
    release_typed(&app.repo, app.release_tag.as_deref())
}

/// The newest published release, pre-releases included (the "latest" address of GitHub skips them).
fn newest_release_typed(repo: &str) -> Result<Release, SourceError> {
    let key = format!("{repo}#newest");
    let url = format!("{}/repos/{repo}/releases?per_page=10", api_base());
    let cached = cached_release(&key);
    if rate_limited_until().is_some() {
        return cached.map(|(_, r)| r).ok_or(SourceError::RateLimited);
    }
    let mut req = http().get(&url).set("User-Agent", "hopper-launcher").set("Accept", "application/vnd.github+json");
    if let Some((etag, _)) = &cached {
        req = req.set("If-None-Match", etag);
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return Err(if repo_exists(repo)? { SourceError::NoRelease } else { SourceError::Gone }),
        Err(ureq::Error::Status(451, _)) => return Err(SourceError::Gone),
        Err(ureq::Error::Status(429, r)) => return Err(note_rate_limit(&r)),
        Err(ureq::Error::Status(403, r)) => return Err(forbidden(&r)),
        Err(ureq::Error::Status(code, _)) => return Err(SourceError::Unreachable(format!("GitHub error (HTTP {code})"))),
        Err(other) => return Err(SourceError::Unreachable(other.to_string())),
    };
    if resp.status() == 304 {
        return cached.map(|(_, r)| r).ok_or_else(|| SourceError::Other("GitHub said nothing changed, but there is nothing saved".into()));
    }
    let etag = resp.header("etag").map(str::to_string);
    let list: Vec<serde_json::Value> = resp.into_json().map_err(|e| SourceError::Other(e.to_string()))?;
    let newest = list
        .into_iter()
        .find(|r| r["draft"].as_bool() != Some(true))
        .ok_or(SourceError::NoRelease)?;
    let release: Release = serde_json::from_value(newest).map_err(|e| SourceError::Other(e.to_string()))?;
    if let (Some(etag), Ok(mut cache)) = (etag, RELEASE_CACHE.lock()) {
        cache.get_or_insert_with(HashMap::new).insert(key, (etag, release.clone()));
    }
    Ok(release)
}

fn release_typed(repo: &str, tag: Option<&str>) -> Result<Release, SourceError> {
    if let Some(t) = tag {
        if !valid_tag(t) {
            return Err(SourceError::Other("That is not a valid version name.".into()));
        }
    }
    let key = match tag {
        Some(t) => format!("{repo}@{t}"),
        None => repo.to_string(),
    };
    let url = match tag {
        Some(t) => format!("{}/repos/{repo}/releases/tags/{t}", api_base()),
        None => format!("{}/repos/{repo}/releases/latest", api_base()),
    };
    let cached = cached_release(&key);
    if rate_limited_until().is_some() {
        // GitHub said wait: use what was already known, and ask nothing until the limit lifts.
        return cached.map(|(_, r)| r).ok_or(SourceError::RateLimited);
    }
    let mut req = http().get(&url)
        .set("User-Agent", "hopper-launcher")
        .set("Accept", "application/vnd.github+json");
    if let Some((etag, _)) = &cached {
        req = req.set("If-None-Match", etag);
    }
    let resp = match req.call() {
        Ok(r) => r,
        // "not found" is either "no release yet" or "no such repository": ask which
        Err(ureq::Error::Status(404, _)) => {
            return Err(if repo_exists(repo)? { SourceError::NoRelease } else { SourceError::Gone });
        }
        Err(ureq::Error::Status(451, _)) => return Err(SourceError::Gone),
        Err(ureq::Error::Status(429, r)) => return Err(note_rate_limit(&r)),
        Err(ureq::Error::Status(403, r)) => return Err(forbidden(&r)),
        Err(ureq::Error::Status(code, _)) => return Err(SourceError::Unreachable(format!("GitHub error (HTTP {code})"))),
        Err(other) => return Err(SourceError::Unreachable(other.to_string())),
    };
    if resp.status() == 304 {
        return cached
            .map(|(_, r)| r)
            .ok_or_else(|| SourceError::Other("GitHub said nothing changed, but there is nothing saved".into()));
    }
    let etag = resp.header("etag").map(str::to_string);
    let release: Release = resp.into_json().map_err(|e| SourceError::Other(e.to_string()))?;
    if let (Some(etag), Ok(mut cache)) = (etag, RELEASE_CACHE.lock()) {
        cache.get_or_insert_with(HashMap::new).insert(key.clone(), (etag, release.clone()));
    }
    Ok(release)
}

/// Writes through to a file while hashing everything that passes.
struct HashingWriter<W: Write> {
    inner: W,
    hasher: Sha256,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn download(url: &str, dest: &Path) -> Result<String, String> {
    let resp = http().get(url)
        .set("User-Agent", "hopper-launcher")
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;
    let file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut w = HashingWriter { inner: file, hasher: Sha256::new() };
    io::copy(&mut resp.into_reader(), &mut w).map_err(|e| format!("Download failed: {e}"))?;
    w.flush().map_err(|e| e.to_string())?;
    Ok(to_hex(&w.hasher.finalize()))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Finds the expected SHA-256 for `file` in the text of a checksum file.
fn expected_hash(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        let name = name.rsplit('/').next().unwrap_or(name);
        (name.eq_ignore_ascii_case(file) && hash.len() == 64).then(|| hash.to_lowercase())
    })
}

/// Some(true) = matched, Some(false) = a published checksum did not match, None = none published.
fn verify(release: &Release, file: &str, actual: &str) -> Option<bool> {
    for a in release.assets.iter().filter(|a| a.name.to_lowercase().contains("sha256")) {
        let Ok(resp) = http().get(&a.browser_download_url).set("User-Agent", "hopper-launcher").call() else { continue };
        let mut text = String::new();
        if resp.into_reader().take(1 << 20).read_to_string(&mut text).is_err() {
            continue;
        }
        if let Some(want) = expected_hash(&text, file) {
            return Some(want == actual);
        }
    }
    None
}

// ---------- GitHub's own status page ----------

/// GitHub's public status page. Its feed says in one word whether GitHub is working.
const GITHUB_STATUS_PAGE: &str = "https://www.githubstatus.com";

fn status_api_url() -> String {
    std::env::var("HOPPER_STATUS_URL").unwrap_or_else(|_| format!("{GITHUB_STATUS_PAGE}/api/v2/status.json"))
}

#[derive(Serialize, Clone, Debug, PartialEq)]
struct GithubStatus {
    /// "none" (all working), "minor", "major", "critical", "maintenance", or "unknown" (could not be read).
    indicator: String,
    description: String,
}

fn fetch_github_status() -> GithubStatus {
    let unknown = |why: &str| GithubStatus { indicator: "unknown".into(), description: why.into() };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(4))
        .timeout_read(std::time::Duration::from_secs(6))
        .build();
    let resp = match agent.get(&status_api_url()).set("User-Agent", "hopper-launcher").call() {
        Ok(r) => r,
        Err(_) => return unknown("Can't reach githubstatus.com"),
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else { return unknown("Unreadable answer from githubstatus.com") };
    let indicator = match v["status"]["indicator"].as_str() {
        Some(i @ ("none" | "minor" | "major" | "critical" | "maintenance")) => i,
        _ => "unknown",
    };
    GithubStatus { indicator: indicator.into(), description: v["status"]["description"].as_str().unwrap_or("").to_string() }
}

/// What the corner indicator shows: is the user online, and is GitHub working?
#[derive(Serialize, Clone, Debug, PartialEq)]
struct NetworkStatus {
    /// "online", "offline", or "off" (hidden in Settings).
    internet: String,
    github: GithubStatus,
    /// The Internet Archive: "off" (backup switched off, nothing is contacted), "operational", "trouble" or "unknown".
    archive: GithubStatus,
}

/// Is the Internet Archive answering? Only asked while the backup is switched on, so nothing is contacted otherwise.
fn fetch_archive_status() -> GithubStatus {
    let state = |i: &str, d: &str| GithubStatus { indicator: i.into(), description: d.into() };
    if !load_settings().archive_enabled {
        return state("off", "The Internet Archive backup is switched off");
    }
    match http().get(&format!("{}/", archive_base())).set("User-Agent", "hopper-launcher").timeout(std::time::Duration::from_secs(8)).call() {
        Ok(_) => state("none", "The Internet Archive is answering"),
        Err(ureq::Error::Status(code, _)) if code >= 500 => state("major", "The Internet Archive is having trouble"),
        Err(ureq::Error::Status(_, _)) => state("none", "The Internet Archive is answering"),
        Err(_) => state("major", "The Internet Archive did not answer"),
    }
}

/// A bare connection to a public DNS server, with no data sent. Says whether the user's internet works.
fn tcp_probe() -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    let list = std::env::var("HOPPER_PROBE_ADDRS").unwrap_or_else(|_| "1.1.1.1:443,8.8.8.8:53".into());
    list.split(',').filter_map(|a| a.trim().to_socket_addrs().ok().and_then(|mut i| i.next())).any(|addr| {
        TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(3)).is_ok()
    })
}

/// GitHub's status page is hosted apart from GitHub, so if it answers, the user is online. If it does not,
/// a bare connection check tells "you are offline" from "you are online but that page is unreachable".
fn check_network() -> NetworkStatus {
    let github = fetch_github_status();
    if github.indicator != "unknown" || tcp_probe() {
        return NetworkStatus { internet: "online".into(), github, archive: fetch_archive_status() };
    }
    NetworkStatus {
        internet: "offline".into(),
        github: GithubStatus { indicator: "unknown".into(), description: "No internet connection".into() },
        archive: GithubStatus { indicator: if load_settings().archive_enabled { "unknown" } else { "off" }.into(), description: "No internet connection".into() },
    }
}

/// Reads the internet and GitHub status, unless the user turned the indicator off. Nothing else
/// in the launcher waits for this, and nothing needs the internet to work.
#[tauri::command]
async fn network_status() -> Result<NetworkStatus, String> {
    if !load_settings().show_status {
        return Ok(NetworkStatus { internet: "off".into(), github: GithubStatus { indicator: "off".into(), description: "Hidden in Settings".into() }, archive: GithubStatus { indicator: "off".into(), description: "Hidden in Settings".into() } });
    }
    tauri::async_runtime::spawn_blocking(check_network).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn set_show_downloads(enabled: bool) -> Result<SettingsView, String> {
    let mut settings = load_settings();
    settings.show_downloads = enabled;
    save_settings(&settings)?;
    Ok(settings_view())
}

#[tauri::command]
fn set_show_walls(enabled: bool) -> Result<SettingsView, String> {
    let mut settings = load_settings();
    settings.show_walls = enabled;
    save_settings(&settings)?;
    Ok(settings_view())
}

#[tauri::command]
fn set_show_status(enabled: bool) -> Result<SettingsView, String> {
    let mut settings = load_settings();
    settings.show_status = enabled;
    save_settings(&settings)?;
    Ok(settings_view())
}

#[tauri::command]
fn open_github_status_page() -> Result<(), String> {
    open_with_system(GITHUB_STATUS_PAGE)
}

// ---------- background picture ----------
//
// The user may choose their own picture. It is checked by what is really inside the file (a PNG, JPEG or
// WebP, not an SVG or anything else), kept to a sensible size, and copied into the launcher's own folder so
// it keeps working if the original moves. Only still pictures. Nothing is sent anywhere.

const MAX_BACKGROUND_BYTES: u64 = 12 * 1024 * 1024;
const BACKGROUND_NAMES: [(&str, &str); 4] = [("background.png", "image/png"), ("background.gif", "image/gif"), ("background.jpg", "image/jpeg"), ("background.webp", "image/webp")];

fn background_dir() -> PathBuf {
    profile_dir(&active_profile_id()).join("background")
}

fn background_mime(name: &str) -> Option<&'static str> {
    BACKGROUND_NAMES.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
}

/// What a picture really is, judged by its first bytes. Returns the file name to keep it under.
fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("background.png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("background.jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("background.gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("background.webp")
    } else {
        None
    }
}

fn set_background_from(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read that file: {e}"))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    if meta.len() > MAX_BACKGROUND_BYTES {
        return Err(format!("That picture is {} MB. Please choose one under 12 MB.", meta.len() / (1024 * 1024)));
    }
    let bytes = fs::read(path).map_err(|e| format!("Could not read that file: {e}"))?;
    let name = image_kind(&bytes).ok_or_else(|| "That does not look like a PNG, JPEG, GIF or WebP picture.".to_string())?;
    let dir = background_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (old, _) in BACKGROUND_NAMES {
        let _ = fs::remove_file(dir.join(old)); // only one picture is ever kept
    }
    fs::write(dir.join(name), &bytes).map_err(|e| e.to_string())?;
    let mut look = load_look();
    look.bg_file = Some(name.to_string());
    save_look(&look)
}

fn clear_background_files() -> Result<(), String> {
    let dir = background_dir();
    for (old, _) in BACKGROUND_NAMES {
        let _ = fs::remove_file(dir.join(old));
    }
    let mut look = load_look();
    look.bg_file = None;
    save_look(&look)
}

/// The kept picture's bytes. The name comes from settings.json, so it is checked against the three allowed
/// names before it is ever used as a path.
fn read_background_bytes() -> Result<Vec<u8>, String> {
    let name = load_look().bg_file.ok_or_else(|| "No background picture is set.".to_string())?;
    if background_mime(&name).is_none() {
        return Err("The saved background name is not valid.".into());
    }
    fs::read(background_dir().join(name)).map_err(|e| format!("Could not read the background picture: {e}"))
}

#[tauri::command]
fn set_background(path: String) -> Result<SettingsView, String> {
    set_background_from(Path::new(&path))?;
    Ok(settings_view())
}

#[tauri::command]
fn clear_background() -> Result<SettingsView, String> {
    clear_background_files()?;
    Ok(settings_view())
}

#[tauri::command]
fn set_background_look(dim: u8, blur: u8) -> Result<SettingsView, String> {
    let mut look = load_look();
    look.bg_dim = dim.min(90);
    look.bg_blur = blur.min(20);
    save_look(&look)?;
    Ok(settings_view())
}

/// The picture itself, as raw bytes (no text encoding, so a large picture stays fast).
#[tauri::command]
fn read_background() -> Result<tauri::ipc::Response, String> {
    read_background_bytes().map(tauri::ipc::Response::new)
}

// ---------- download totals ----------
//
// GitHub counts, publicly, how many times each file of a release was downloaded. The total for an app
// adds up every program file (AppImage, installer, zip, APK ... on any system) of every version, so
// all systems contribute to one number. Checksum, debug, source and packaging files are not counted:
// the launcher fetches the checksum file on every install, which would inflate the figure.
// Nothing is sent anywhere and nobody is identified; these are GitHub's own numbers.

#[derive(Deserialize, Clone, Debug)]
struct CountedAsset {
    name: String,
    #[serde(default)]
    download_count: u64,
}

#[derive(Deserialize, Clone, Debug)]
struct CountedRelease {
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<CountedAsset>,
}

/// Does a downloaded file count as "someone got the software"?
fn counts_as_download(name: &str) -> bool {
    describe_archive_file(name).map_or(false, |c| c.group == "program" && !c.debug)
}

fn sum_downloads(releases: &[CountedRelease]) -> u64 {
    releases
        .iter()
        .filter(|r| !r.draft)
        .flat_map(|r| &r.assets)
        .filter(|a| counts_as_download(&a.name))
        .map(|a| a.download_count)
        .sum()
}

/// One page of a repository's releases, asking GitHub "only if changed" like the other requests.
static PAGE_CACHE: std::sync::Mutex<Option<HashMap<String, (String, Vec<CountedRelease>)>>> = std::sync::Mutex::new(None);

fn fetch_release_page(url: &str) -> Result<Vec<CountedRelease>, SourceError> {
    if rate_limited_until().is_some() {
        return Err(SourceError::RateLimited);
    }
    let cached = PAGE_CACHE.lock().ok().and_then(|c| c.as_ref().and_then(|m| m.get(url).cloned()));
    let mut req = http().get(url).set("User-Agent", "hopper-launcher").set("Accept", "application/vnd.github+json");
    if let Some((etag, _)) = &cached {
        req = req.set("If-None-Match", etag);
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(429, r)) => return Err(note_rate_limit(&r)),
        Err(ureq::Error::Status(403, r)) => return Err(forbidden(&r)),
        Err(ureq::Error::Status(404 | 451, _)) => return Err(SourceError::Gone),
        Err(ureq::Error::Status(code, _)) => return Err(SourceError::Unreachable(format!("GitHub error (HTTP {code})"))),
        Err(other) => return Err(SourceError::Unreachable(other.to_string())),
    };
    if resp.status() == 304 {
        return cached.map(|(_, r)| r).ok_or_else(|| SourceError::Other("nothing saved for an unchanged page".into()));
    }
    let etag = resp.header("etag").map(str::to_string);
    let page: Vec<CountedRelease> = resp.into_json().map_err(|e| SourceError::Other(e.to_string()))?;
    if let (Some(etag), Ok(mut cache)) = (etag, PAGE_CACHE.lock()) {
        cache.get_or_insert_with(HashMap::new).insert(url.to_string(), (etag, page.clone()));
    }
    Ok(page)
}

/// The total for one repository, following GitHub's pages so that a long history is counted in full.
fn fetch_download_total(repo: &str) -> Result<u64, SourceError> {
    let mut total = 0;
    for page in 1..=50 {
        let url = format!("{}/repos/{repo}/releases?per_page=100&page={page}", api_base());
        let releases = fetch_release_page(&url)?;
        total += sum_downloads(&releases);
        if releases.len() < 100 {
            return Ok(total);
        }
    }
    Ok(total)
}

/// An app that follows one release (a beta beside the main app) counts only that release's downloads, so it
/// never repeats the main app's total.
fn fetch_app_download_total(app: &AppEntry) -> Result<u64, SourceError> {
    let Some(tag) = app.release_tag.as_deref() else { return fetch_download_total(&app.repo) };
    if !valid_tag(tag) {
        return Err(SourceError::Other("That is not a valid version name.".into()));
    }
    if rate_limited_until().is_some() {
        return Err(SourceError::RateLimited);
    }
    let url = format!("{}/repos/{}/releases/tags/{tag}", api_base(), app.repo);
    let resp = match http().get(&url).set("User-Agent", "hopper-launcher").set("Accept", "application/vnd.github+json").call() {
        Ok(r) => r,
        Err(ureq::Error::Status(429, r)) => return Err(note_rate_limit(&r)),
        Err(ureq::Error::Status(403, r)) => return Err(forbidden(&r)),
        Err(ureq::Error::Status(404 | 451, _)) => return Err(SourceError::Gone),
        Err(ureq::Error::Status(code, _)) => return Err(SourceError::Unreachable(format!("GitHub error (HTTP {code})"))),
        Err(other) => return Err(SourceError::Unreachable(other.to_string())),
    };
    let release: CountedRelease = resp.into_json().map_err(|e| SourceError::Other(e.to_string()))?;
    Ok(sum_downloads(&[release]))
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
struct SavedCount {
    downloads: u64,
    at: u64,
}

fn counts_path() -> PathBuf {
    data_dir().join("counts.json")
}

fn load_counts() -> HashMap<String, SavedCount> {
    fs::read_to_string(counts_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_counts(c: &HashMap<String, SavedCount>) {
    if fs::create_dir_all(data_dir()).is_ok() {
        if let Ok(text) = serde_json::to_string_pretty(c) {
            let _ = fs::write(counts_path(), text);
        }
    }
}

// ---------- is an app's source still there? ----------
//
// An app only counts as gone after repeated, patient evidence: GitHub unreachable for a full week while
// other connections work, or the repository reported missing twice at least a day apart. A flaky network,
// a short outage or a missing internet connection never remove anything.

const TROUBLE_BEFORE_GONE_SECS: u64 = 7 * 24 * 3600;
const MISSING_CONFIRM_SECS: u64 = 24 * 3600;

#[derive(Deserialize, Serialize, Clone, Default, Debug, PartialEq)]
struct Health {
    /// When GitHub first failed to answer (while the internet worked).
    #[serde(default)]
    unreachable_since: Option<u64>,
    /// When the repository was first reported missing.
    #[serde(default)]
    missing_since: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Outcome {
    Fine,
    NoRelease,
    Gone,
    RateLimited,
    Unreachable,
}

fn outcome_of(r: &Result<Release, SourceError>) -> Outcome {
    match r {
        Ok(_) => Outcome::Fine,
        Err(SourceError::NoRelease) => Outcome::NoRelease,
        Err(SourceError::Gone) => Outcome::Gone,
        Err(SourceError::RateLimited) => Outcome::RateLimited,
        Err(SourceError::Unreachable(_)) | Err(SourceError::Other(_)) => Outcome::Unreachable,
    }
}

/// Decides what a check means, given what was seen before. `internet` says whether the user's own
/// connection works (only asked for when GitHub did not answer).
fn assess(prev: &Health, outcome: Outcome, internet: bool, now: u64) -> (Source, Health) {
    match outcome {
        Outcome::Fine => (Source::Ok, Health::default()),
        Outcome::NoRelease => (Source::NoRelease, Health::default()),
        // GitHub is answering, just not with data: change nothing
        Outcome::RateLimited => (Source::Ok, prev.clone()),
        Outcome::Unreachable if !internet => (Source::Offline, prev.clone()),
        Outcome::Unreachable => {
            let since = prev.unreachable_since.unwrap_or(now);
            let state = if now.saturating_sub(since) >= TROUBLE_BEFORE_GONE_SECS { Source::Gone } else { Source::Trouble };
            (state, Health { unreachable_since: Some(since), missing_since: prev.missing_since })
        }
        Outcome::Gone => {
            let since = prev.missing_since.unwrap_or(now);
            let confirmed = prev.missing_since.is_some() && now.saturating_sub(since) >= MISSING_CONFIRM_SECS;
            (if confirmed { Source::Gone } else { Source::Trouble }, Health { unreachable_since: prev.unreachable_since, missing_since: Some(since) })
        }
    }
}

fn health_path() -> PathBuf {
    data_dir().join("health.json")
}

fn load_health() -> HashMap<String, Health> {
    fs::read_to_string(health_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_health(h: &HashMap<String, Health>) {
    if fs::create_dir_all(data_dir()).is_ok() {
        if let Ok(text) = serde_json::to_string_pretty(h) {
            let _ = fs::write(health_path(), text);
        }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Is the user's own internet working? Used only when GitHub did not answer, to tell "you are offline"
/// from "GitHub is down". Asks GitHub's status page first (skipped when the indicator is turned off, so
/// nothing extra is contacted), then falls back to a bare connection check.
fn internet_works() -> bool {
    if load_settings().show_status && fetch_github_status().indicator != "unknown" {
        return true;
    }
    tcp_probe()
}

/// Reads every app's latest release, then works out what each result means.
fn check_all(apps: &[AppEntry], dev: &device::Device, now: u64) -> Vec<ReleaseInfo> {
    let results: Vec<(String, Result<Release, SourceError>)> = std::thread::scope(|s| {
        let handles: Vec<_> = apps.iter().map(|app| s.spawn(move || (app.id.clone(), app_release_typed(app)))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let internet = if results.iter().any(|(_, r)| outcome_of(r) == Outcome::Unreachable) { internet_works() } else { true };
    let mut health = load_health();
    let infos = results
        .into_iter()
        .map(|(id, result)| {
            let (source, new_health) = assess(&health.get(&id).cloned().unwrap_or_default(), outcome_of(&result), internet, now);
            health.insert(id.clone(), new_health);
            match result {
                Ok(r) => ReleaseInfo { id, builds: builds_for(&r.assets, &dev.os, &dev.arch), tag: Some(r.tag_name), error: None, source, downloads: None, downloads_at: None },
                Err(e) => ReleaseInfo { id, tag: None, builds: vec![], error: Some(e.message()), source, downloads: None, downloads_at: None },
            }
        })
        .collect();
    save_health(&health);
    attach_download_totals(apps, infos, now)
}

/// Adds each app's download total. Fresh when GitHub answers; otherwise the last saved number, so being
/// offline never blanks it. Nothing is requested at all when the user has turned counters off.
fn attach_download_totals(apps: &[AppEntry], mut infos: Vec<ReleaseInfo>, now: u64) -> Vec<ReleaseInfo> {
    if !load_settings().show_downloads {
        return infos;
    }
    // Only ask about repositories that answered; a repository that is down would just cost a timeout.
    let live: Vec<(usize, &AppEntry)> = infos
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i.source, Source::Ok | Source::NoRelease))
        .filter_map(|(n, i)| apps.iter().find(|a| a.id == i.id).map(|a| (n, a)))
        .collect();
    let fresh: Vec<(usize, Result<u64, SourceError>)> = std::thread::scope(|s| {
        let handles: Vec<_> = live.iter().map(|&(n, app)| s.spawn(move || (n, fetch_app_download_total(app)))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut saved = load_counts();
    for (n, result) in fresh {
        if let Ok(total) = result {
            saved.insert(infos[n].id.clone(), SavedCount { downloads: total, at: now });
        }
    }
    for info in infos.iter_mut() {
        if let Some(c) = saved.get(&info.id) {
            info.downloads = Some(c.downloads);
            info.downloads_at = Some(c.at);
        }
    }
    save_counts(&saved);
    infos
}

// ---------- installing ----------

fn unzip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip_path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        // enclosed_name rejects paths that would escape the destination folder.
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = fs::File::create(&out).map_err(|e| e.to_string())?;
            io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The shallowest .exe under `dir`.
fn find_exe(dir: &Path) -> Option<PathBuf> {
    let mut level = vec![dir.to_path_buf()];
    while !level.is_empty() {
        let mut next = Vec::new();
        let mut found: Vec<PathBuf> = Vec::new();
        for d in &level {
            let Ok(rd) = fs::read_dir(d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    next.push(p);
                } else if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("exe")) {
                    found.push(p);
                }
            }
        }
        if let Some(first) = found.into_iter().min() {
            return Some(first);
        }
        level = next;
    }
    None
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// When the launcher runs as an AppImage, its start-up script points many environment
/// variables (PYTHONHOME, LD_LIBRARY_PATH, GTK_PATH, PATH ...) at the launcher's own
/// bundled files. An app started from here must not inherit those, or it looks for its
/// libraries in the wrong place and fails to start. This removes exactly what points
/// into the launcher's own AppImage and keeps everything that came from the system.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn scrub_appimage_env(cmd: &mut Command) {
    let Some(appdir) = std::env::var("APPDIR").ok().map(|d| d.trim_end_matches('/').to_string()).filter(|d| !d.is_empty()) else {
        return; // not running as an AppImage: nothing was added
    };
    let inside = |p: &str| p == appdir || p.starts_with(&format!("{appdir}/"));
    for (key, value) in std::env::vars_os() {
        let Some(value) = value.to_str() else { continue };
        if !value.split(':').any(|p| inside(p)) {
            continue;
        }
        let kept: Vec<&str> = value.split(':').filter(|p| !p.is_empty() && !inside(p)).collect();
        if kept.is_empty() {
            cmd.env_remove(&key);
        } else {
            cmd.env(&key, kept.join(":"));
        }
    }
    // Set by the AppImage runtime itself, only meaningful for the launcher.
    for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        cmd.env_remove(key);
    }
    // The GTK helper in the AppImage forces this when nothing else did.
    if std::env::var("GTK_THEME").map_or(false, |t| t == "Adwaita:light") {
        cmd.env_remove("GTK_THEME");
    }
}

fn open_with_system(target: &str) -> Result<(), String> {
    #[cfg(target_os = "android")]
    return android_call("openUrl", serde_json::json!({ "url": target })).map(|_| ());

    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows", target_os = "android")))]
    return Err(format!("Opening {target} is not supported on this system"));

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        scrub_appimage_env(&mut cmd);
        cmd.arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open {target}: {e}"))
    }
}

/// Deletes release files (old versions of the program) directly inside `dir`, nothing else.
fn remove_old_builds(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let is_build = e.file_name().to_str().map_or(false, |n| classify::classify(n).is_some());
        if p.is_file() && is_build {
            let _ = fs::remove_file(&p);
        }
    }
}

/// Tags are used inside a web address, so only ordinary version-tag characters are allowed.
fn valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 100 && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// One specific published release, by its tag (used to go back to an older version).
fn release_by_tag(repo: &str, tag: &str) -> Result<Release, String> {
    if !valid_tag(tag) {
        return Err("That is not a valid version name.".into());
    }
    if rate_limited_until().is_some() {
        return Err(SourceError::RateLimited.message());
    }
    let url = format!("{}/repos/{repo}/releases/tags/{tag}", api_base());
    let resp = http().get(&url)
        .set("User-Agent", "hopper-launcher")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(429, r) => note_rate_limit(&r).message(),
            ureq::Error::Status(403, r) => forbidden(&r).message(),
            ureq::Error::Status(404, _) => format!("Version {tag} is no longer published."),
            ureq::Error::Status(code, _) => format!("GitHub error (HTTP {code})"),
            other => format!("Can't reach GitHub right now ({other})"),
        })?;
    resp.into_json().map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct ListedRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Serialize, Debug)]
struct VersionInfo {
    tag: String,
    /// Publish date, "YYYY-MM-DD".
    date: Option<String>,
    prerelease: bool,
    /// Builds of this version that suit this device, best first.
    builds: Vec<Build>,
}

/// Every published version that has a build for this device, newest first.
fn list_versions_blocking(app: &AppEntry) -> Result<Vec<VersionInfo>, String> {
    list_versions_for(&app.repo)
}

fn list_versions_for(repo: &str) -> Result<Vec<VersionInfo>, String> {
    if rate_limited_until().is_some() {
        return Err(SourceError::RateLimited.message());
    }
    let dev = device::detect();
    let url = format!("{}/repos/{repo}/releases?per_page=30", api_base());
    let resp = http().get(&url)
        .set("User-Agent", "hopper-launcher")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(429, r) => note_rate_limit(&r).message(),
            ureq::Error::Status(403, r) => forbidden(&r).message(),
            ureq::Error::Status(code, _) => format!("GitHub error (HTTP {code})"),
            other => format!("Can't reach GitHub right now ({other})"),
        })?;
    let listed: Vec<ListedRelease> = resp.into_json().map_err(|e| e.to_string())?;
    Ok(listed
        .into_iter()
        .filter(|r| !r.draft && valid_tag(&r.tag_name))
        .filter_map(|r| {
            let builds = builds_for(&r.assets, &dev.os, &dev.arch);
            (!builds.is_empty()).then(|| VersionInfo {
                tag: r.tag_name,
                date: r.published_at.map(|d| d.chars().take(10).collect()),
                prerelease: r.prerelease,
                builds,
            })
        })
        .collect())
}

/// `tag` None installs the latest release; Some(tag) installs that older (or any published) version.
fn install_blocking(app: &AppEntry, file: &str, tag: Option<&str>) -> Result<InstallResult, String> {
    let dev = device::detect();
    let release = match tag {
        Some(t) => release_by_tag(&app.repo, t)?,
        None => app_release_typed(app).map_err(|e| e.message())?,
    };
    // Going back to an older version: stop the launcher nagging to "update" straight away. It asks again
    // when something newer than the latest release appears.
    let before = load_state().get(&app.id).filter(|s| !s.adopted).cloned();
    let ignored: Option<String> = match tag {
        // Only switching to another build of the version already installed: nothing about updates changes.
        Some(_) if before.as_ref().map_or(false, |b| b.tag == release.tag_name) => before.as_ref().and_then(|b| b.ignored_version.clone()),
        Some(_) => latest_release(&app.repo).ok().map(|l| l.tag_name).filter(|l| *l != release.tag_name),
        None => None,
    };
    let old_path = before.as_ref().map(|b| b.path.clone());
    // Only files that really are builds for this device can be installed.
    let build = builds_for(&release.assets, &dev.os, &dev.arch)
        .into_iter()
        .find(|b| b.file == file)
        .ok_or_else(|| format!("{file} is not a build for this device"))?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == file)
        .ok_or_else(|| format!("{file} is missing from the release"))?;

    let app_dir = data_dir().join("apps").join(&app.id);
    let part_dir = app_dir.join(".part");
    let _ = fs::remove_dir_all(&part_dir);
    fs::create_dir_all(&part_dir).map_err(|e| e.to_string())?;
    let part_file = part_dir.join(file);

    let fail = |msg: String| -> String {
        let _ = fs::remove_dir_all(&part_dir);
        msg
    };

    let actual = download(&asset.browser_download_url, &part_file).map_err(&fail)?;
    let verified = match verify(&release, file, &actual) {
        Some(true) => true,
        Some(false) => return Err(fail("The download did not match its published checksum, so it was discarded.".into())),
        None => false,
    };

    finish_install(app, &release.tag_name, file, &build.kind, &part_dir, &part_file, old_path, ignored, verified)
}

/// The new file is in hand and checked: put it in place, remember it, and (for system installers) hand it over.
/// Only the old program files are replaced: anything else in the app's folder (an AppImage's .home/.config
/// folders, settings a portable build keeps beside itself) belongs to the app and is kept, or moved along
/// when the program's file name changes.
#[allow(clippy::too_many_arguments)]
fn finish_install(app: &AppEntry, tag: &str, file: &str, kind: &str, part_dir: &Path, part_file: &Path, old_path: Option<PathBuf>, ignored: Option<String>, verified: bool) -> Result<InstallResult, String> {
    let app_dir = data_dir().join("apps").join(&app.id);
    let fail = |msg: String| -> String {
        let _ = fs::remove_dir_all(part_dir);
        msg
    };
    remove_old_builds(&app_dir);

    let handed_off = is_handoff(kind);
    let launch_path = if kind == "zip" {
        let target = app_dir.join("app");
        fs::create_dir_all(&target).map_err(|e| fail(e.to_string()))?;
        unzip(part_file, &target).map_err(&fail)?;
        find_exe(&target).ok_or_else(|| fail("The zip does not contain a program (.exe)".into()))?
    } else {
        let dest = app_dir.join(file);
        fs::rename(part_file, &dest).map_err(|e| fail(e.to_string()))?;
        make_executable(&dest).map_err(&fail)?;
        // Switching to a different file (say an AMD build): an AppImage keeps its own settings in folders named
        // after the file, so they move to the new name and the app picks up where it left off.
        if let Some(old) = old_path.filter(|o| o.parent() == Some(app_dir.as_path()) && *o != dest) {
            if let (Some(old_name), Some(new_name)) = (old.file_name().and_then(|n| n.to_str()), dest.file_name().and_then(|n| n.to_str())) {
                for suffix in [".home", ".config"] {
                    let (from, to) = (app_dir.join(format!("{old_name}{suffix}")), app_dir.join(format!("{new_name}{suffix}")));
                    if from.is_dir() && !to.exists() {
                        let _ = fs::rename(&from, &to);
                    }
                }
            }
        }
        dest
    };
    let _ = fs::remove_dir_all(part_dir);

    let mut state = load_state();
    #[cfg(target_os = "android")]
    if handed_off {
        // Read the package name from the APK, remember it, then open Android's installer.
        // Whether the app is installed is checked live afterwards, so a cancelled install is fine.
        let path_text = launch_path.to_string_lossy().into_owned();
        let pkg = android_call("apkPackageName", serde_json::json!({ "path": path_text }))?["packageName"]
            .as_str()
            .map(str::to_string)
            .ok_or("Could not read the app's package name")?;
        state.insert(
            app.id.clone(),
            InstalledApp { tag: tag.to_string(), path: launch_path.clone(), folder: false, adopted: false, package: Some(pkg), ignored_version: ignored.clone(), build: Some(file.to_string()) },
        );
        save_state(&state)?;
        android_call("installApk", serde_json::json!({ "path": path_text }))?;
        return Ok(InstallResult { tag: tag.to_string(), verified, handed_off: true });
    }
    if handed_off {
        // The system's installer owns this app from here on.
        state.remove(&app.id);
        save_state(&state)?;
        open_with_system(&launch_path.to_string_lossy())?;
    } else {
        state.insert(
            app.id.clone(),
            InstalledApp { tag: tag.to_string(), path: launch_path, folder: kind == "zip", adopted: false, package: None, ignored_version: ignored.clone(), build: Some(file.to_string()) },
        );
        save_state(&state)?;
    }
    Ok(InstallResult { tag: tag.to_string(), verified, handed_off })
}

// ---------- local profiles ----------
//
// Purely for the user's own enjoyment: a name and a picture, each with its own theme, accent, icon look and
// background. Nothing here is an account in any online sense, nothing is sent anywhere, and it restricts
// nothing: the installed apps and their settings are shared by every profile.

const MAX_PROFILES: usize = 12;
const MAX_AVATAR_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Profile {
    id: String,
    name: String,
    /// File name of the profile picture inside its folder, if any.
    #[serde(default)]
    avatar: Option<String>,
    /// A private note for the owner to see: a quote, a lyric, how they feel. Never leaves the computer.
    #[serde(default)]
    note: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Profiles {
    active: String,
    list: Vec<Profile>,
}

/// One profile's background settings.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Look {
    #[serde(default)]
    bg_file: Option<String>,
    #[serde(default = "default_dim")]
    bg_dim: u8,
    #[serde(default)]
    bg_blur: u8,
}

impl Default for Look {
    fn default() -> Self {
        Look { bg_file: None, bg_dim: default_dim(), bg_blur: 0 }
    }
}

fn valid_profile_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 12 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

fn profiles_path() -> PathBuf {
    data_dir().join("profiles.json")
}

/// A profile's own folder. An id that is not one we would have made falls back to the first profile's.
fn profile_dir(id: &str) -> PathBuf {
    data_dir().join("profiles").join(if valid_profile_id(id) { id } else { "default" })
}

fn save_profiles(p: &Profiles) -> Result<(), String> {
    fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    fs::write(profiles_path(), text).map_err(|e| e.to_string())
}

/// The saved profiles. The first time (or if the file is damaged) one profile, "Player", is made, and a
/// background chosen in an older version is moved into it so nothing is lost.
fn load_profiles() -> Profiles {
    if let Some(p) = fs::read_to_string(profiles_path()).ok().and_then(|t| serde_json::from_str::<Profiles>(&t).ok()) {
        if !p.list.is_empty() && p.list.iter().all(|x| valid_profile_id(&x.id)) && p.list.iter().any(|x| x.id == p.active) {
            return p;
        }
    }
    let first = Profile { id: "default".into(), name: "Player".into(), avatar: None, note: String::new() };
    let p = Profiles { active: first.id.clone(), list: vec![first] };
    let dir = profile_dir("default");
    let _ = fs::create_dir_all(&dir);
    let old = load_settings();
    let old_dir = data_dir().join("background");
    if old_dir.is_dir() && !dir.join("background").exists() {
        let _ = fs::rename(&old_dir, dir.join("background"));
    }
    let look = Look { bg_file: old.bg_file.clone(), bg_dim: old.bg_dim, bg_blur: old.bg_blur };
    let _ = fs::write(dir.join("look.json"), serde_json::to_string_pretty(&look).unwrap_or_default());
    let _ = save_profiles(&p);
    p
}

fn active_profile_id() -> String {
    load_profiles().active
}

fn load_look() -> Look {
    fs::read_to_string(profile_dir(&active_profile_id()).join("look.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_look(look: &Look) -> Result<(), String> {
    let dir = profile_dir(&active_profile_id());
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join("look.json"), serde_json::to_string_pretty(look).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

#[derive(Serialize, Debug)]
struct ProfileView {
    id: String,
    name: String,
    avatar_mime: Option<String>,
    note: String,
}

#[derive(Serialize, Debug)]
struct ProfilesView {
    active: String,
    profiles: Vec<ProfileView>,
}

fn avatar_mime(name: &str) -> Option<&'static str> {
    match name {
        "avatar.png" => Some("image/png"),
        "avatar.jpg" => Some("image/jpeg"),
        "avatar.gif" => Some("image/gif"),
        "avatar.webp" => Some("image/webp"),
        _ => None,
    }
}

fn profiles_view() -> ProfilesView {
    let p = load_profiles();
    ProfilesView {
        active: p.active.clone(),
        profiles: p.list.iter().map(|x| ProfileView { id: x.id.clone(), name: x.name.clone(), avatar_mime: x.avatar.as_deref().and_then(avatar_mime).map(str::to_string), note: x.note.clone() }).collect(),
    }
}

/// A profile name: 1 to 24 visible characters.
fn clean_name(name: &str) -> Result<String, String> {
    let n: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if n.is_empty() {
        return Err("Please give the profile a name.".into());
    }
    if n.chars().count() > 24 || n.chars().any(|c| c.is_control()) {
        return Err("A profile name can be up to 24 characters.".into());
    }
    Ok(n)
}

const MAX_NOTE_CHARS: usize = 300;

/// The note as kept: at most 300 characters, line breaks allowed, other control characters dropped.
fn clean_note(text: &str) -> String {
    text.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_NOTE_CHARS).collect()
}

fn set_note_of(id: &str, text: &str) -> Result<(), String> {
    let mut p = load_profiles();
    find_profile(&mut p, id)?.note = clean_note(text);
    save_profiles(&p)
}

fn new_profile_id(p: &Profiles) -> String {
    (2..)
        .map(|n| format!("p{n}"))
        .find(|id| !p.list.iter().any(|x| &x.id == id) && !profile_dir(id).exists())
        .unwrap_or_else(|| "p99".into())
}

fn create_profile_named(name: &str) -> Result<(), String> {
    let name = clean_name(name)?;
    let mut p = load_profiles();
    if p.list.len() >= MAX_PROFILES {
        return Err(format!("That's plenty: up to {MAX_PROFILES} profiles."));
    }
    let id = new_profile_id(&p);
    fs::create_dir_all(profile_dir(&id)).map_err(|e| e.to_string())?;
    p.list.push(Profile { id, name, avatar: None, note: String::new() });
    save_profiles(&p)
}

fn find_profile<'a>(p: &'a mut Profiles, id: &str) -> Result<&'a mut Profile, String> {
    p.list.iter_mut().find(|x| x.id == id).ok_or_else(|| "That profile no longer exists.".to_string())
}

fn delete_profile_by_id(id: &str) -> Result<(), String> {
    let mut p = load_profiles();
    if p.list.len() <= 1 {
        return Err("The last profile can't be deleted.".into());
    }
    find_profile(&mut p, id)?;
    p.list.retain(|x| x.id != id);
    if p.active == id {
        p.active = p.list[0].id.clone();
    }
    save_profiles(&p)?;
    let _ = fs::remove_dir_all(profile_dir(id));
    Ok(())
}

fn set_avatar_from(id: &str, path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Could not read that file: {e}"))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    if meta.len() > MAX_AVATAR_BYTES {
        return Err("That picture is over 4 MB. Please choose a smaller one.".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("Could not read that file: {e}"))?;
    let name = match image_kind(&bytes) {
        Some(n) => n.replace("background.", "avatar."),
        None => return Err("That does not look like a PNG, JPEG, GIF or WebP picture.".into()),
    };
    let mut p = load_profiles();
    let prof = find_profile(&mut p, id)?;
    let dir = profile_dir(id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for old in ["avatar.png", "avatar.jpg", "avatar.gif", "avatar.webp"] {
        let _ = fs::remove_file(dir.join(old));
    }
    fs::write(dir.join(&name), &bytes).map_err(|e| e.to_string())?;
    prof.avatar = Some(name);
    save_profiles(&p)
}

fn clear_avatar_of(id: &str) -> Result<(), String> {
    let mut p = load_profiles();
    let prof = find_profile(&mut p, id)?;
    prof.avatar = None;
    for old in ["avatar.png", "avatar.jpg", "avatar.gif", "avatar.webp"] {
        let _ = fs::remove_file(profile_dir(id).join(old));
    }
    save_profiles(&p)
}

fn read_avatar_bytes(id: &str) -> Result<Vec<u8>, String> {
    let p = load_profiles();
    let name = p.list.iter().find(|x| x.id == id).and_then(|x| x.avatar.clone()).ok_or("No picture.")?;
    if avatar_mime(&name).is_none() {
        return Err("The saved picture name is not valid.".into());
    }
    fs::read(profile_dir(id).join(name)).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_profiles() -> ProfilesView {
    profiles_view()
}

#[tauri::command]
fn create_profile(name: String) -> Result<ProfilesView, String> {
    create_profile_named(&name)?;
    Ok(profiles_view())
}

#[tauri::command]
fn rename_profile(id: String, name: String) -> Result<ProfilesView, String> {
    let name = clean_name(&name)?;
    let mut p = load_profiles();
    find_profile(&mut p, &id)?.name = name;
    save_profiles(&p)?;
    Ok(profiles_view())
}

#[tauri::command]
fn set_profile_note(id: String, text: String) -> Result<(), String> {
    set_note_of(&id, &text)
}

#[tauri::command]
fn switch_profile(id: String) -> Result<ProfilesView, String> {
    let mut p = load_profiles();
    find_profile(&mut p, &id)?;
    p.active = id;
    save_profiles(&p)?;
    Ok(profiles_view())
}

#[tauri::command]
fn delete_profile(id: String) -> Result<ProfilesView, String> {
    delete_profile_by_id(&id)?;
    Ok(profiles_view())
}

#[tauri::command]
fn set_profile_avatar(id: String, path: String) -> Result<ProfilesView, String> {
    set_avatar_from(&id, Path::new(&path))?;
    Ok(profiles_view())
}

#[tauri::command]
fn clear_profile_avatar(id: String) -> Result<ProfilesView, String> {
    clear_avatar_of(&id)?;
    Ok(profiles_view())
}

#[tauri::command]
fn read_profile_avatar(id: String) -> Result<tauri::ipc::Response, String> {
    read_avatar_bytes(&id).map(tauri::ipc::Response::new)
}

// ---------- settings ----------

fn default_mode() -> String {
    "auto".into()
}

fn default_true() -> bool {
    true
}

fn default_dim() -> u8 {
    55
}

/// How the launcher treats apps the user installed before the launcher existed.
///   "auto"     search the usual folders and ask before using each find
///   "manual"   never search; the user points at each app in Settings
///   "in_place" use existing apps where they are and never download a copy of them
#[derive(Deserialize, Serialize)]
struct Settings {
    #[serde(default = "default_mode")]
    existing_mode: String,
    /// Only used by "in_place": also search the usual folders.
    #[serde(default = "default_true")]
    search_folders: bool,
    /// Extra folders the user wants searched for existing installs.
    #[serde(default)]
    extra_folders: Vec<PathBuf>,
    #[serde(default)]
    first_run_done: bool,
    /// The order the user dragged the apps into. Empty means alphabetical.
    #[serde(default)]
    app_order: Vec<String>,
    /// Show the Internet Archive backup. Off until the user turns it on.
    #[serde(default)]
    archive_enabled: bool,
    /// Show the internet and GitHub status in the corner (reads githubstatus.com). On unless the user turns it off.
    #[serde(default = "default_true")]
    show_status: bool,
    /// Show each app's download total on its tile. On unless the user turns it off.
    #[serde(default = "default_true")]
    show_downloads: bool,
    /// Show the issues and discussions walls beside the apps on wide windows. On unless the user turns it off.
    #[serde(default = "default_true")]
    show_walls: bool,
    /// Older versions kept the background here. It now belongs to a profile; these are only read once,
    /// to move an existing background into the first profile, and are no longer written.
    #[serde(default, skip_serializing)]
    bg_file: Option<String>,
    #[serde(default = "default_dim", skip_serializing)]
    bg_dim: u8,
    #[serde(default, skip_serializing)]
    bg_blur: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { existing_mode: default_mode(), search_folders: true, extra_folders: vec![], first_run_done: false, app_order: vec![], archive_enabled: false, show_status: true, show_downloads: true, show_walls: true, bg_file: None, bg_dim: default_dim(), bg_blur: 0 }
    }
}

fn scanning_enabled(s: &Settings) -> bool {
    if cfg!(target_os = "android") {
        return false; // phones have no folders of loose app files to search
    }
    match s.existing_mode.as_str() {
        "auto" => true,
        "in_place" => s.search_folders,
        _ => false,
    }
}

/// In "in_place" mode the launcher never replaces a copy the user brought with its own download.
fn check_update_allowed(id: &str) -> Result<(), String> {
    let adopted = load_state().get(id).map_or(false, |s| s.adopted);
    if adopted && load_settings().existing_mode == "in_place" {
        return Err("Your setting keeps this app where it is. Update it yourself, or change the setting.".into());
    }
    Ok(())
}

fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

fn load_settings() -> Settings {
    fs::read_to_string(settings_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_settings(settings: &Settings) -> Result<(), String> {
    fs::create_dir_all(data_dir()).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(settings_path(), text).map_err(|e| e.to_string())
}

/// The usual places people keep downloaded apps.
fn default_scan_folders() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        // Downloads and Desktop are listed explicitly because the system's own lookup
        // returns nothing on setups without an XDG user-dirs file.
        for sub in ["Applications", "AppImages", "bin", ".local/bin", "Downloads", "Desktop"] {
            v.push(home.join(sub));
        }
    }
    // The system's own locations too, for translated or moved folders.
    v.extend(dirs::download_dir());
    v.extend(dirs::desktop_dir());
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| seen.insert(p.clone()));
    v
}

// ---------- Internet Archive backup ----------
//
// A safety net, not a second store: when it is switched on the user can browse what has been
// preserved on the Internet Archive and download a file by hand. Nothing here runs unless the
// user turned it on, and nothing is ever chosen or replaced automatically.

fn archive_base() -> String {
    std::env::var("HOPPER_ARCHIVE_BASE").unwrap_or_else(|_| "https://archive.org".into())
}

/// Item names come from apps.json; refuse anything that could change the address.
fn valid_item(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[derive(Serialize, Clone, Debug, PartialEq)]
struct ArchiveFile {
    name: String,
    size: u64,
    /// When the file was last changed, as Unix seconds.
    mtime: Option<i64>,
    version: Option<String>,
    /// "linux", "windows", "android", "console" or "any".
    os: String,
    arch: String,
    /// What it is, for showing: "AppImage", "Installer", "Source code" ...
    kind: String,
    /// "program", "source", "packaging" or "other".
    group: String,
    debug: bool,
}

#[derive(Serialize, Debug)]
struct ArchiveItem {
    app_id: String,
    app_name: String,
    item: Option<String>,
    files: Vec<ArchiveFile>,
    error: Option<String>,
}

#[derive(Serialize, Debug)]
struct ArchiveDownload {
    path: String,
    size: u64,
    /// Which checks passed, for example "Internet Archive checksum".
    verified: Vec<String>,
    /// True when the file was handed to the system's installer (Android APKs).
    handed_off: bool,
}

struct ArchiveClass {
    os: &'static str,
    arch: &'static str,
    kind: String,
    group: &'static str,
    debug: bool,
}

/// Says what a file in an archive item is. None means "not something to list": the archive's own
/// housekeeping files, checksum files and update helpers.
fn describe_archive_file(name: &str) -> Option<ArchiveClass> {
    let f = name.to_lowercase();
    let housekeeping = ["_files.xml", "_meta.xml", "_meta.sqlite", "__ia_thumb.jpg", ".torrent"];
    if housekeeping.iter().any(|h| f.ends_with(h)) || f.contains("sha256") || [".sig", ".asc", ".zsync"].iter().any(|e| f.ends_with(e)) {
        return None;
    }
    let debug = f.contains("debug");
    let arch = if f.contains("aarch64") || f.contains("arm64") {
        "aarch64"
    } else if ["x86_64", "x64", "amd64", "win64"].iter().any(|t| f.contains(t)) {
        "x86_64"
    } else {
        "any"
    };
    let program = |os: &'static str, kind: &str| ArchiveClass { os, arch, kind: kind.into(), group: "program", debug };
    let other = |group: &'static str, kind: &str| ArchiveClass { os: "any", arch: "any", kind: kind.into(), group, debug };
    Some(if f.ends_with(".appimage") {
        program("linux", "AppImage")
    } else if f.ends_with(".deb") {
        program("linux", ".deb")
    } else if f.ends_with(".rpm") {
        program("linux", ".rpm")
    } else if f.ends_with(".flatpak") {
        program("linux", "Flatpak")
    } else if f.ends_with(".pkg.tar.zst") {
        program("linux", "Arch package")
    } else if f.ends_with(".run") {
        program("linux", "Installer (.run)")
    } else if f.ends_with(".apk") {
        program("android", "APK")
    } else if f.ends_with(".msi") {
        program("windows", "MSI")
    } else if f.ends_with(".exe") {
        if f.contains("setup") || f.contains("install") {
            program("windows", "Installer")
        } else if f.contains("portable") {
            program("windows", "Portable")
        } else {
            program("windows", "Program (.exe)")
        }
    } else if f.ends_with(".zip") && f.contains("win") {
        program("windows", "Zip")
    } else if f.ends_with(".3dsx") || f.ends_with(".cia") {
        program("console", "3DS")
    } else if f.ends_with(".nro") {
        program("console", "Switch")
    } else if f.ends_with(".rpx") || f.ends_with(".wuhb") {
        program("console", "Wii U")
    } else if [".tar.gz", ".tar.xz", ".tar.zst", ".zip"].iter().any(|e| f.ends_with(e)) {
        if ["aur", "flathub", "fdroid", "flatpak", "kit", "handoff"].iter().any(|t| f.contains(t)) {
            other("packaging", "Packaging files")
        } else {
            other("source", "Source code")
        }
    } else {
        other("other", "Other file")
    })
}

/// Sort key for versions like "0.1.15.0": compared number by number, newest first once reversed.
fn version_key(v: &Option<String>) -> Vec<u64> {
    v.as_deref().map(|s| s.split('.').filter_map(|p| p.parse().ok()).collect()).unwrap_or_default()
}

fn json_number(v: &serde_json::Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn archive_files_from(meta: &serde_json::Value) -> Vec<ArchiveFile> {
    let Some(files) = meta.get("files").and_then(|f| f.as_array()) else { return vec![] };
    let mut out: Vec<ArchiveFile> = files
        .iter()
        .filter_map(|f| {
            let name = f.get("name")?.as_str()?;
            let base = name.rsplit('/').next().unwrap_or(name);
            let class = describe_archive_file(base)?;
            Some(ArchiveFile {
                name: name.to_string(),
                size: f.get("size").and_then(json_number).unwrap_or(0).max(0) as u64,
                mtime: f.get("mtime").and_then(json_number),
                version: version_from_name(name),
                os: class.os.into(),
                arch: class.arch.into(),
                kind: class.kind,
                group: class.group.into(),
                debug: class.debug,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        version_key(&b.version).cmp(&version_key(&a.version)).then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn fetch_archive_metadata(item: &str) -> Result<serde_json::Value, String> {
    if !valid_item(item) {
        return Err("That item name is not valid".into());
    }
    let url = format!("{}/metadata/{item}", archive_base());
    let resp = http().get(&url).set("User-Agent", "hopper-launcher").call().map_err(|e| match e {
        ureq::Error::Status(404, _) => "Not found on the Internet Archive".to_string(),
        ureq::Error::Status(403 | 429, _) => "The Internet Archive asked us to slow down. Try again later.".to_string(),
        other => format!("Could not reach the Internet Archive: {other}"),
    })?;
    let meta: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    if meta.get("files").is_none() {
        return Err("This item does not exist yet, or is empty".into()); // a missing item answers with {}
    }
    Ok(meta)
}

/// Every app's archived files. Only runs when the backup is switched on.
fn archive_overview() -> Result<Vec<ArchiveItem>, String> {
    if !load_settings().archive_enabled {
        return Err("The Internet Archive backup is switched off.".into());
    }
    let mut apps = load_manifest()?;
    apps.retain(|a| a.release_tag.is_none()); // a beta beside the main app has no archive of its own
    apps.sort_by_key(|a| a.name.to_lowercase());
    Ok(std::thread::scope(|s| {
        let handles: Vec<_> = apps
            .iter()
            .map(|app| {
                s.spawn(move || {
                    let mut item = ArchiveItem {
                        app_id: app.id.clone(),
                        app_name: app.name.clone(),
                        item: app.archive.clone(),
                        files: vec![],
                        error: None,
                    };
                    match &app.archive {
                        None => item.error = Some("Not set up yet".into()),
                        Some(id) => match fetch_archive_metadata(id) {
                            Ok(meta) => item.files = archive_files_from(&meta),
                            Err(e) => item.error = Some(e),
                        },
                    }
                    item
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    }))
}

/// Where hand-downloaded files go: the user's Downloads folder.
fn save_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("HOPPER_DOWNLOAD_DIR") {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "android")]
    return data_dir().join("downloads");
    #[cfg(not(target_os = "android"))]
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|| data_dir().join("downloads"))
}

/// "name.ext" that does not exist yet: adds " (1)", " (2)" ... before the extension when needed.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("an unused name exists")
}

/// Writes through to a file while hashing with both algorithms and reporting progress.
struct ArchiveWriter<W: Write, F: FnMut(u64)> {
    inner: W,
    sha256: Sha256,
    sha1: sha1::Sha1,
    done: u64,
    report: F,
}

impl<W: Write, F: FnMut(u64)> Write for ArchiveWriter<W, F> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.sha256.update(&buf[..n]);
        self.sha1.update(&buf[..n]);
        self.done += n as u64;
        (self.report)(self.done);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Downloads one file of an item by hand, checks it, and saves it in the Downloads folder.
/// Downloads one file of an app's Internet Archive item into `dir` and checks it against the archive's
/// checksum (and the developer's SHA256SUMS when it lists the file). Returns where it landed and what matched.
fn archive_fetch(app: &AppEntry, file: &str, dir: &Path, mut progress: impl FnMut(u64, u64)) -> Result<(PathBuf, Vec<String>), String> {
    let item = app.archive.as_deref().ok_or_else(|| format!("{} has no Internet Archive item yet", app.name))?;
    let meta = fetch_archive_metadata(item)?;
    let entries = meta["files"].as_array().cloned().unwrap_or_default();
    // Only a file the item really lists, and only a real file (not the archive's housekeeping).
    let entry = entries
        .iter()
        .find(|f| f["name"].as_str() == Some(file))
        .ok_or_else(|| format!("{file} is not in the item"))?;
    let base = file.rsplit('/').next().unwrap_or(file).to_string();
    describe_archive_file(&base).ok_or_else(|| "That file cannot be downloaded from here".to_string())?;
    let total = entry.get("size").and_then(json_number).unwrap_or(0).max(0) as u64;
    let want_sha1 = entry["sha1"].as_str().map(str::to_lowercase);

    fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let dest = unique_path(dir, &base);
    let part = dest.with_file_name(format!("{}.part", dest.file_name().and_then(|n| n.to_str()).unwrap_or("download")));

    let url = format!("{}/download/{item}/{}", archive_base(), percent_encode(file));
    let resp = http().get(&url).set("User-Agent", "hopper-launcher").call().map_err(|e| format!("Download failed: {e}"))?;
    let (sha256, sha1) = {
        let mut w = ArchiveWriter {
            inner: fs::File::create(&part).map_err(|e| e.to_string())?,
            sha256: Sha256::new(),
            sha1: <sha1::Sha1 as Digest>::new(),
            done: 0,
            report: |done| progress(done, total.max(done)),
        };
        let copied = io::copy(&mut resp.into_reader(), &mut w);
        let flushed = w.flush();
        if let Err(e) = copied.and(flushed) {
            let _ = fs::remove_file(&part);
            return Err(format!("Download failed: {e}"));
        }
        (to_hex(&w.sha256.finalize()), to_hex(&w.sha1.finalize()))
    };

    let discard = |why: &str| -> String {
        let _ = fs::remove_file(&part);
        why.to_string()
    };
    let mut verified: Vec<String> = Vec::new();
    if let Some(want) = want_sha1 {
        if want != sha1 {
            return Err(discard("The download did not match the Internet Archive's checksum, so it was discarded."));
        }
        verified.push("Internet Archive checksum".into());
    }
    // A checksum file the developer uploaded alongside, when it lists this file.
    for e in entries.iter().filter(|f| f["name"].as_str().map_or(false, |n| n.to_lowercase().contains("sha256")) && f.get("size").and_then(json_number).unwrap_or(0) < (1 << 20)) {
        let Some(sums_name) = e["name"].as_str() else { continue };
        let sums_url = format!("{}/download/{item}/{}", archive_base(), percent_encode(sums_name));
        let Ok(r) = http().get(&sums_url).set("User-Agent", "hopper-launcher").call() else { continue };
        let mut text = String::new();
        if r.into_reader().take(1 << 20).read_to_string(&mut text).is_err() {
            continue;
        }
        if let Some(want) = expected_hash(&text, &base) {
            if want != sha256 {
                return Err(discard("The download did not match the published SHA256SUMS, so it was discarded."));
            }
            verified.push("SHA256SUMS".into());
            break;
        }
    }

    fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok((dest, verified))
}

fn archive_download_blocking(app: &AppEntry, file: &str, progress: impl FnMut(u64, u64)) -> Result<ArchiveDownload, String> {
    let base = file.rsplit('/').next().unwrap_or(file).to_string();
    let (dest, verified) = archive_fetch(app, file, &save_dir(), progress)?;
    if base.to_lowercase().ends_with(".appimage") {
        make_executable(&dest)?;
    }
    #[allow(unused_mut)]
    let mut handed_off = false;
    #[cfg(target_os = "android")]
    if base.to_lowercase().ends_with(".apk") {
        android_call("installApk", serde_json::json!({ "path": dest.to_string_lossy() }))?;
        handed_off = true;
    }
    let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    Ok(ArchiveDownload { path: dest.to_string_lossy().into_owned(), size, verified, handed_off })
}

// ---------- existing installs ----------

#[derive(Serialize, Debug, PartialEq)]
struct Candidate {
    app_id: String,
    app_name: String,
    path: String,
    version: Option<String>,
}

/// Lowercase letters and digits only, so "Hop-Tunes_1.0" and "hoptunes" compare equal.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// The first dotted version number in a file name, like "0.1.14".
fn version_from_name(name: &str) -> Option<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || !chars[i - 1].is_ascii_digit()) {
            let mut j = i;
            let mut dots = 0;
            loop {
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j + 1 < chars.len() && chars[j] == '.' && chars[j + 1].is_ascii_digit() {
                    dots += 1;
                    j += 1;
                } else {
                    break;
                }
            }
            if dots > 0 {
                return Some(chars[i..j].iter().collect());
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

fn is_program_file(name: &str) -> bool {
    let n = name.to_lowercase();
    if n.contains("debug") {
        return false;
    }
    if cfg!(windows) {
        n.ends_with(".exe") && !["setup", "install", "unins"].iter().any(|w| n.contains(w))
    } else {
        n.ends_with(".appimage")
    }
}

/// Looks one level deep in each folder for program files named after one of the apps.
fn scan_folders(apps: &[AppEntry], folders: &[PathBuf], skip: &Path) -> Vec<Candidate> {
    let mut out = Vec::new();
    for folder in folders {
        let Ok(rd) = fs::read_dir(folder) else { continue };
        for e in rd.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            if !path.is_file() || path.starts_with(skip) || !is_program_file(&name) {
                continue;
            }
            let stem = squash(&name);
            for app in apps {
                if stem.contains(&squash(&app.id)) || stem.contains(&squash(&app.name)) {
                    out.push(Candidate {
                        app_id: app.id.clone(),
                        app_name: app.name.clone(),
                        path: path.to_string_lossy().into_owned(),
                        version: version_from_name(&name),
                    });
                    break;
                }
            }
        }
    }
    out.sort_by(|a, b| a.app_name.to_lowercase().cmp(&b.app_name.to_lowercase()).then(a.path.cmp(&b.path)));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// Starts using a copy the user already has, exactly where it is.
fn adopt_entry(app: &AppEntry, path: &Path) -> Result<(), String> {
    if cfg!(target_os = "android") {
        return Err("Android manages installed apps itself, so this is not needed there.".into());
    }
    let mut state = load_state();
    if let Some(existing) = state.get(&app.id) {
        if !existing.adopted && is_present(existing) {
            return Err(format!("{} is already installed by the launcher. Uninstall that copy first to use your own.", app.name));
        }
    }
    let meta = fs::metadata(path).map_err(|e| format!("Could not read that file: {e}"))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err("That file is not marked as runnable. Allow it to run as a program in its Properties, then try again.".into());
        }
    }
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    state.insert(
        app.id.clone(),
        InstalledApp {
            tag: version_from_name(file).unwrap_or_default(),
            path: path.to_path_buf(),
            folder: false,
            adopted: true,
            package: None,
            ignored_version: None,
            build: None,
        },
    );
    save_state(&state)
}

// ---------- commands ----------

#[tauri::command]
fn get_device() -> device::Device {
    device::detect()
}

impl AppInfo {
    #[cfg(test)]
    fn clone_view(&self) -> (bool, Option<String>) {
        (self.installed, self.version.clone())
    }
}

fn list_apps_from(entries: Vec<AppEntry>) -> Vec<AppInfo> {
    let state = load_state();
    let mut apps: Vec<AppInfo> = entries
        .into_iter()
        .map(|entry| {
            let managed = state.get(&entry.id).filter(|s| is_present(s));
            AppInfo {
                installed: managed.is_some(),
                version: managed.map(|s| s.tag.clone()),
                folder: managed.map_or(false, |s| s.folder),
                adopted: managed.map_or(false, |s| s.adopted),
                ignored_version: managed.and_then(|s| s.ignored_version.clone()),
                build: managed.and_then(|s| s.build.clone()),
                path: managed.map(|s| s.path.to_string_lossy().into_owned()),
                entry,
            }
        })
        .collect();
    apps.sort_by_key(|a| a.entry.name.to_lowercase());
    apply_order(&mut apps, &load_settings().app_order);
    apps
}

/// Puts the apps in the user's own order. Apps not in that list (for example a newly
/// added one) follow, still in alphabetical order, because the sort is stable.
fn apply_order(apps: &mut [AppInfo], order: &[String]) {
    apps.sort_by_key(|a| order.iter().position(|id| *id == a.entry.id).unwrap_or(usize::MAX));
}

/// Keeps only apps that exist, each once, in the order given.
fn clean_order(ids: Vec<String>, known: &[AppEntry]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if known.iter().any(|a| a.id == id) && !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

#[tauri::command]
fn list_apps() -> Result<Vec<AppInfo>, String> {
    Ok(list_apps_from(load_manifest()?))
}

/// Reads every app's latest release. Network only happens when this is called
/// (startup and the refresh button), never in the background.
#[tauri::command]
async fn check_releases() -> Result<Vec<ReleaseInfo>, String> {
    let apps = load_manifest()?;
    let dev = device::detect();
    tauri::async_runtime::spawn_blocking(move || check_all(&apps, &dev, unix_now()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_versions(id: String) -> Result<Vec<VersionInfo>, String> {
    let app = find_app(&id)?;
    tauri::async_runtime::spawn_blocking(move || list_versions_blocking(&app))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_app(id: String, file: String, tag: Option<String>) -> Result<InstallResult, String> {
    check_update_allowed(&id)?;
    let app = find_app(&id)?;
    tauri::async_runtime::spawn_blocking(move || install_blocking(&app, &file, tag.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

fn launch_entry(app: &AppEntry) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        let pkg = load_state()
            .get(&app.id)
            .and_then(|s| s.package.clone())
            .ok_or_else(|| format!("{} is not installed", app.name))?;
        return android_call("launchPackage", serde_json::json!({ "packageName": pkg })).map(|_| ());
    }

    #[cfg(not(target_os = "android"))]
    {
        launch_file(app)
    }
}

#[cfg(not(target_os = "android"))]
fn launch_file(app: &AppEntry) -> Result<(), String> {
    let target = load_state()
        .get(&app.id)
        .filter(|s| is_present(s))
        .map(|s| s.path.clone())
        .ok_or_else(|| format!("{} is not installed", app.name))?;

    let mut cmd = Command::new(target);
    scrub_appimage_env(&mut cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // Put the app in its own process group (Windows: detached) so closing the
    // launcher, or the terminal it was started from, never takes the app with it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {e}", app.name))?;
    // Reap the child when it exits so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Remembers that the user does not want to be asked about this release.
fn skip_entry(app: &AppEntry, tag: &str) -> Result<(), String> {
    let mut state = load_state();
    let entry = state.get_mut(&app.id).ok_or_else(|| format!("{} is not installed", app.name))?;
    entry.ignored_version = Some(tag.to_string());
    save_state(&state)
}

/// Lists what is preserved on the Internet Archive. Only works while the backup is switched on.
// ---------- the launcher updating (and rolling back) itself ----------

/// The launcher's own repository (changeable for tests).
fn self_repo() -> String {
    std::env::var("HOPPER_SELF_REPO").unwrap_or_else(|_| "theStyleWithin/hopper-launcher".to_string())
}

fn current_tag() -> String {
    format!("v{}", env!("CARGO_PKG_VERSION"))
}

/// The AppImage file this launcher is running from (Linux), if it is one. Tests can point elsewhere.
fn self_appimage() -> Option<PathBuf> {
    std::env::var_os("HOPPER_SELF_PATH")
        .or_else(|| std::env::var_os("APPIMAGE"))
        .map(PathBuf::from)
        .filter(|p| p.is_file())
}

/// How this launcher can replace itself: "appimage" (swap the file in place), "installer" (hand the new
/// installer to Windows), or "manual" (open the release page).
fn self_update_mode() -> &'static str {
    if cfg!(target_os = "linux") && self_appimage().is_some() {
        "appimage"
    } else if cfg!(windows) {
        "installer"
    } else {
        "manual"
    }
}

fn newer_than(tag: &str, current: &str) -> bool {
    let key = |t: &str| -> Vec<u64> { t.trim_start_matches('v').split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect() };
    key(tag) > key(current)
}

#[derive(Serialize, Debug)]
struct LauncherInfo {
    current: String,
    mode: &'static str,
    /// The newest published version, when GitHub answered.
    latest: Option<String>,
    newer: bool,
    builds: Vec<Build>,
    error: Option<String>,
}

fn check_launcher_blocking() -> LauncherInfo {
    let dev = device::detect();
    let current = current_tag();
    match latest_release(&self_repo()) {
        Ok(r) => LauncherInfo {
            newer: newer_than(&r.tag_name, &current),
            builds: builds_for(&r.assets, &dev.os, &dev.arch),
            latest: Some(r.tag_name),
            current,
            mode: self_update_mode(),
            error: None,
        },
        Err(e) => LauncherInfo { current, mode: self_update_mode(), latest: None, newer: false, builds: vec![], error: Some(e) },
    }
}

#[derive(Serialize, Debug)]
struct SelfInstallResult {
    tag: String,
    verified: bool,
    /// The new version is in place; restart the launcher to use it.
    restart: bool,
    /// The new installer was handed to the system.
    handed_off: bool,
}

/// Replaces this launcher with the latest release (`tag` None) or any published version (a rollback).
fn install_self_blocking(file: &str, tag: Option<&str>) -> Result<SelfInstallResult, String> {
    let dev = device::detect();
    let repo = self_repo();
    let release = match tag {
        Some(t) => release_by_tag(&repo, t)?,
        None => latest_release(&repo)?,
    };
    let build = builds_for(&release.assets, &dev.os, &dev.arch)
        .into_iter()
        .find(|b| b.file == file)
        .ok_or_else(|| format!("{file} is not a build for this device"))?;
    let asset = release.assets.iter().find(|a| a.name == file).ok_or_else(|| format!("{file} is missing from the release"))?;

    match self_update_mode() {
        "appimage" => {
            if build.kind != "appimage" {
                return Err("Pick the AppImage build to update the launcher in place.".into());
            }
            let target = self_appimage().ok_or("Could not find the launcher's own file")?;
            let staged = target.with_file_name(format!(".{}.new", target.file_name().and_then(|n| n.to_str()).unwrap_or("launcher")));
            let discard = |msg: String| -> String {
                let _ = fs::remove_file(&staged);
                msg
            };
            let actual = download(&asset.browser_download_url, &staged).map_err(&discard)?;
            let verified = match verify(&release, file, &actual) {
                Some(true) => true,
                Some(false) => return Err(discard("The download did not match its published checksum, so it was discarded.".into())),
                None => false,
            };
            make_executable(&staged).map_err(&discard)?;
            // Same folder, so the swap is a single rename: the running copy is never half-written.
            fs::rename(&staged, &target).map_err(|e| discard(format!("Could not replace the launcher ({e}). Is its folder read-only?")))?;
            Ok(SelfInstallResult { tag: release.tag_name, verified, restart: true, handed_off: false })
        }
        "installer" => {
            if !is_handoff(&build.kind) {
                return Err("Pick the installer build to update the launcher.".into());
            }
            let dir = data_dir().join("self-update");
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join(file);
            let actual = download(&asset.browser_download_url, &path)?;
            let verified = match verify(&release, file, &actual) {
                Some(true) => true,
                Some(false) => {
                    let _ = fs::remove_dir_all(&dir);
                    return Err("The download did not match its published checksum, so it was discarded.".into());
                }
                None => false,
            };
            open_with_system(&path.to_string_lossy())?;
            Ok(SelfInstallResult { tag: release.tag_name, verified, restart: false, handed_off: true })
        }
        _ => Err("This copy of the launcher can't replace itself. Open the release page and download it from there.".into()),
    }
}

#[tauri::command]
async fn check_launcher() -> Result<LauncherInfo, String> {
    tauri::async_runtime::spawn_blocking(check_launcher_blocking).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn launcher_versions() -> Result<Vec<VersionInfo>, String> {
    tauri::async_runtime::spawn_blocking(|| list_versions_for(&self_repo())).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_launcher(file: String, tag: Option<String>) -> Result<SelfInstallResult, String> {
    tauri::async_runtime::spawn_blocking(move || install_self_blocking(&file, tag.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn open_launcher_releases() -> Result<(), String> {
    open_with_system(&format!("https://github.com/{}/releases", self_repo()))
}

/// Starts the (updated) launcher again and closes this one. Linux AppImage only; elsewhere the user reopens it.
#[tauri::command]
fn restart_launcher(app: tauri::AppHandle) -> Result<(), String> {
    let path = self_appimage().ok_or("This copy can't restart itself. Please open the launcher again.")?;
    let mut cmd = Command::new(path);
    scrub_appimage_env(&mut cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map_err(|e| format!("Could not restart: {e}"))?;
    app.exit(0);
    Ok(())
}

// ---------- refreshing the download totals on demand ----------

#[derive(Serialize, Debug)]
struct FreshCount {
    id: String,
    downloads: Option<u64>,
    at: Option<u64>,
}

/// Asks GitHub for every app's all-time total right now. An app that can't be reached keeps its last
/// saved number, so the refresh never blanks anything.
fn refresh_downloads_blocking(apps: &[AppEntry], now: u64) -> Vec<FreshCount> {
    let fresh: Vec<(String, Result<u64, SourceError>)> = std::thread::scope(|s| {
        let handles: Vec<_> = apps.iter().map(|a| s.spawn(move || (a.id.clone(), fetch_app_download_total(a)))).collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let mut saved = load_counts();
    for (id, r) in fresh {
        if let Ok(total) = r {
            saved.insert(id, SavedCount { downloads: total, at: now });
        }
    }
    save_counts(&saved);
    apps.iter().map(|a| FreshCount { id: a.id.clone(), downloads: saved.get(&a.id).map(|c| c.downloads), at: saved.get(&a.id).map(|c| c.at) }).collect()
}

#[tauri::command]
async fn refresh_downloads() -> Result<Vec<FreshCount>, String> {
    let apps = load_manifest()?;
    tauri::async_runtime::spawn_blocking(move || refresh_downloads_blocking(&apps, unix_now())).await.map_err(|e| e.to_string())
}

// ---------- a one-time rollback from the Internet Archive ----------
//
// Used only when the user asks for it for one rollback, typically because GitHub is rate limiting them. It
// changes no setting: the next thing the launcher does goes back to GitHub as usual.

/// "YYYY-MM-DD" for a Unix time.
fn ymd(secs: i64) -> String {
    let days = secs.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Every version found on the app's Internet Archive item that has a build for this device, newest first.
fn archive_versions_blocking(app: &AppEntry) -> Result<Vec<VersionInfo>, String> {
    let item = app.archive.as_deref().ok_or_else(|| format!("{} has no Internet Archive item yet", app.name))?;
    let meta = fetch_archive_metadata(item)?;
    let dev = device::detect();
    let mut by_version: Vec<(String, Option<i64>, Vec<Asset>)> = Vec::new();
    for f in archive_files_from(&meta).into_iter().filter(|f| f.group == "program" && !f.debug) {
        let Some(version) = f.version.clone() else { continue };
        let base = f.name.rsplit('/').next().unwrap_or(&f.name).to_string();
        let asset = Asset { name: base, browser_download_url: String::new(), size: f.size };
        match by_version.iter_mut().find(|(v, _, _)| *v == version) {
            Some((_, m, list)) => {
                *m = (*m).max(f.mtime);
                list.push(asset);
            }
            None => by_version.push((version, f.mtime, vec![asset])),
        }
    }
    let mut out: Vec<VersionInfo> = by_version
        .into_iter()
        .filter_map(|(version, mtime, assets)| {
            let builds = builds_for(&assets, &dev.os, &dev.arch);
            (!builds.is_empty()).then(|| VersionInfo { tag: format!("v{version}"), date: mtime.map(ymd), prerelease: false, builds })
        })
        .collect();
    out.sort_by(|a, b| version_key(&Some(b.tag.trim_start_matches('v').to_string())).cmp(&version_key(&Some(a.tag.trim_start_matches('v').to_string()))));
    Ok(out)
}

/// Installs one file from the app's Internet Archive item, the same way a GitHub install would: checked
/// against the archive's checksum, old program files replaced, the app's own settings kept.
fn install_from_archive_blocking(app: &AppEntry, file: &str) -> Result<InstallResult, String> {
    if cfg!(target_os = "android") {
        return Err("Rolling back from the Internet Archive isn't available on Android yet.".into());
    }
    let dev = device::detect();
    let base = file.rsplit('/').next().unwrap_or(file).to_string();
    let version = version_from_name(&base).ok_or("Can't tell which version that file is.")?;
    let build = builds_for(&[Asset { name: base.clone(), browser_download_url: String::new(), size: 0 }], &dev.os, &dev.arch)
        .into_iter()
        .next()
        .ok_or_else(|| format!("{base} is not a build for this device"))?;
    let before = load_state().get(&app.id).filter(|s| !s.adopted).cloned();
    let old_path = before.as_ref().map(|b| b.path.clone());
    // Keep the update prompt quiet for the newest release already known, as with any rollback.
    let ignored = cached_release(&app.repo)
        .map(|(_, r)| r.tag_name)
        .filter(|t| version_key(&Some(t.trim_start_matches('v').to_string())) > version_key(&Some(version.clone())));

    let app_dir = data_dir().join("apps").join(&app.id);
    let part_dir = app_dir.join(".part");
    let _ = fs::remove_dir_all(&part_dir);
    let (part_file, verified) = match archive_fetch(app, file, &part_dir, |_, _| {}) {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_dir_all(&part_dir);
            return Err(e);
        }
    };
    finish_install(app, &format!("v{version}"), &base, &build.kind, &part_dir, &part_file, old_path, ignored, !verified.is_empty())
}

#[tauri::command]
async fn archive_versions(id: String) -> Result<Vec<VersionInfo>, String> {
    let app = find_app(&id)?;
    tauri::async_runtime::spawn_blocking(move || archive_versions_blocking(&app)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_from_archive(id: String, file: String) -> Result<InstallResult, String> {
    let app = find_app(&id)?;
    tauri::async_runtime::spawn_blocking(move || install_from_archive_blocking(&app, &file)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn archive_list() -> Result<Vec<ArchiveItem>, String> {
    tauri::async_runtime::spawn_blocking(archive_overview).await.map_err(|e| e.to_string())?
}

/// Downloads one archived file by hand, reporting progress as it goes.
#[tauri::command]
async fn archive_download(app: tauri::AppHandle, id: String, file: String) -> Result<ArchiveDownload, String> {
    use tauri::Emitter;
    if !load_settings().archive_enabled {
        return Err("The Internet Archive backup is switched off.".into());
    }
    let entry = find_app(&id)?;
    let name = file.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = 0u64;
        archive_download_blocking(&entry, &file, |done, total| {
            if done >= total || done.saturating_sub(last) >= 512 * 1024 {
                last = done;
                let _ = app.emit("archive-progress", serde_json::json!({ "file": name, "done": done, "total": total }));
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The developer's page on the Internet Archive, where the backups are kept. The address is fixed
/// here, so the page can never ask for a different one.
const ARCHIVE_PROFILE_URL: &str = "https://archive.org/details/@gameh0pper";

#[tauri::command]
fn open_archive_profile() -> Result<(), String> {
    open_with_system(ARCHIVE_PROFILE_URL)
}

#[tauri::command]
fn set_archive_enabled(enabled: bool) -> Result<SettingsView, String> {
    let mut settings = load_settings();
    settings.archive_enabled = enabled;
    save_settings(&settings)?;
    Ok(settings_view())
}

#[tauri::command]
fn skip_update(id: String, tag: String) -> Result<(), String> {
    skip_entry(&find_app(&id)?, &tag)
}

#[tauri::command]
fn launch_app(id: String) -> Result<(), String> {
    launch_entry(&find_app(&id)?)
}

/// Removes the program. A single-file install leaves any settings folders the app
/// made next to it (the folder is removed only if nothing else is left in it).
/// A portable folder install is removed whole, so the UI warns about that first.
#[cfg_attr(target_os = "android", allow(unreachable_code))]
fn uninstall_entry(app: &AppEntry) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        // Android asks the user to confirm. The app disappears from the list once it is really gone.
        let pkg = load_state().get(&app.id).and_then(|s| s.package.clone());
        return match pkg {
            Some(pkg) => android_call("uninstallPackage", serde_json::json!({ "packageName": pkg })).map(|_| ()),
            None => Ok(()),
        };
    }

    let mut state = load_state();
    let entry = state.remove(&app.id);
    save_state(&state)?;
    if entry.as_ref().map_or(false, |e| e.adopted) {
        return Ok(()); // the user's own file: just stop tracking it
    }
    let dir = data_dir().join("apps").join(&app.id);
    if entry.map_or(false, |e| e.folder) {
        let _ = fs::remove_dir_all(&dir);
    } else {
        remove_old_builds(&dir);
        let _ = fs::remove_dir(&dir); // only succeeds when empty
    }
    Ok(())
}

#[tauri::command]
fn uninstall_app(id: String) -> Result<(), String> {
    uninstall_entry(&find_app(&id)?)
}

#[derive(Serialize)]
struct FolderInfo {
    path: String,
    custom: bool,
    exists: bool,
}

#[derive(Serialize)]
struct SettingsView {
    /// True until the first-run existing-install check has been shown once.
    first_run: bool,
    /// True when the user has dragged the apps into their own order.
    custom_order: bool,
    /// Whether the Internet Archive backup is switched on.
    archive_enabled: bool,
    /// Whether the internet and GitHub status is shown in the corner.
    show_status: bool,
    /// Whether each app's download total is shown on its tile.
    show_downloads: bool,
    /// Whether the issues and discussions walls are shown on wide windows.
    show_walls: bool,
    /// Whether the user has chosen a background picture, its type, and how it is dimmed and blurred.
    bg_has: bool,
    bg_mime: Option<String>,
    bg_dim: u8,
    bg_blur: u8,
    existing_mode: String,
    search_folders: bool,
    /// Whether the launcher will search folders at all under the current choice.
    scanning: bool,
    folders: Vec<FolderInfo>,
}

fn settings_view() -> SettingsView {
    let settings = load_settings();
    let look = load_look();
    let mut folders: Vec<FolderInfo> = default_scan_folders()
        .into_iter()
        .map(|p| FolderInfo { exists: p.is_dir(), path: p.to_string_lossy().into_owned(), custom: false })
        .collect();
    folders.extend(
        settings
            .extra_folders
            .iter()
            .map(|p| FolderInfo { exists: p.is_dir(), path: p.to_string_lossy().into_owned(), custom: true }),
    );
    SettingsView {
        first_run: !settings.first_run_done,
        custom_order: !settings.app_order.is_empty(),
        archive_enabled: settings.archive_enabled,
        show_status: settings.show_status,
        show_downloads: settings.show_downloads,
        show_walls: settings.show_walls,
        bg_has: look.bg_file.is_some(),
        bg_mime: look.bg_file.as_deref().and_then(background_mime).map(str::to_string),
        bg_dim: look.bg_dim.min(90),
        bg_blur: look.bg_blur.min(20),
        scanning: scanning_enabled(&settings),
        existing_mode: settings.existing_mode,
        search_folders: settings.search_folders,
        folders,
    }
}

#[tauri::command]
fn get_settings() -> SettingsView {
    settings_view()
}

#[tauri::command]
fn set_existing_mode(mode: String, search_folders: bool) -> Result<SettingsView, String> {
    if !["auto", "manual", "in_place"].contains(&mode.as_str()) {
        return Err(format!("unknown choice: {mode}"));
    }
    let mut settings = load_settings();
    settings.existing_mode = mode;
    settings.search_folders = search_folders;
    save_settings(&settings)?;
    Ok(settings_view())
}

#[tauri::command]
fn set_app_order(order: Vec<String>) -> Result<(), String> {
    let known = load_manifest()?;
    let mut settings = load_settings();
    settings.app_order = clean_order(order, &known);
    save_settings(&settings)
}

#[tauri::command]
fn reset_app_order() -> Result<(), String> {
    let mut settings = load_settings();
    settings.app_order.clear();
    save_settings(&settings)
}

#[tauri::command]
fn finish_first_run() -> Result<(), String> {
    let mut settings = load_settings();
    settings.first_run_done = true;
    save_settings(&settings)
}

#[tauri::command]
fn add_scan_folder(path: String) -> Result<SettingsView, String> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err("That is not a folder.".into());
    }
    let mut settings = load_settings();
    if !settings.extra_folders.contains(&p) && !default_scan_folders().contains(&p) {
        settings.extra_folders.push(p);
        save_settings(&settings)?;
    }
    Ok(settings_view())
}

#[tauri::command]
fn remove_scan_folder(path: String) -> Result<SettingsView, String> {
    let mut settings = load_settings();
    settings.extra_folders.retain(|p| p.to_string_lossy() != path);
    save_settings(&settings)?;
    Ok(settings_view())
}

/// Existing copies of your apps found in the searched folders (apps already set up are skipped).
#[tauri::command]
async fn scan_existing() -> Result<Vec<Candidate>, String> {
    let apps = load_manifest()?;
    let settings = load_settings();
    if !scanning_enabled(&settings) {
        return Ok(vec![]);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = load_state();
        let mut folders = default_scan_folders();
        folders.extend(settings.extra_folders);
        let todo: Vec<AppEntry> = apps
            .into_iter()
            .filter(|a| !state.get(&a.id).map_or(false, is_present))
            .collect();
        scan_folders(&todo, &folders, &data_dir())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn adopt_app(id: String, path: String) -> Result<(), String> {
    adopt_entry(&find_app(&id)?, Path::new(&path))
}

/// Each app's own issues page, for reporting problems with that app.
#[tauri::command]
fn open_issues(id: String) -> Result<(), String> {
    let app = find_app(&id)?;
    open_with_system(&format!("https://github.com/{}/issues", app.repo))
}

/// The HopTunes development toolkit: a guide for making your own HopTunes apps. Nothing is downloaded from it.
const TOOLKIT_URL: &str = "https://github.com/theStyleWithin/Hoptunes-apps-AI-dev-toolkit";

#[tauri::command]
fn open_toolkit() -> Result<(), String> {
    open_with_system(TOOLKIT_URL)
}

/// The developer's own license. Like the toolkit, a page to read: nothing is downloaded from it.
const LICENSE_URL: &str = "https://github.com/theStyleWithin/REE-Open-Source-License-REE-1.0-";

#[tauri::command]
fn open_license() -> Result<(), String> {
    open_with_system(LICENSE_URL)
}

#[tauri::command]
fn open_repo(id: String) -> Result<(), String> {
    let app = find_app(&id)?;
    match app.release_tag.as_deref().filter(|t| valid_tag(t)) {
        Some(t) => open_with_system(&format!("https://github.com/{}/releases/tag/{t}", app.repo)),
        None => open_with_system(&format!("https://github.com/{}/releases", app.repo)),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_hopper_android::init())
        .setup(|_app| {
            #[cfg(target_os = "android")]
            let _ = APP.set(_app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            set_existing_mode,
            set_app_order,
            reset_app_order,
            finish_first_run,
            add_scan_folder,
            remove_scan_folder,
            scan_existing,
            adopt_app,
            open_issues,
            open_toolkit,
            open_license,
            get_device,
            list_apps,
            check_releases,
            install_app,
            list_versions,
            archive_versions,
            install_from_archive,
            check_launcher,
            list_profiles,
            create_profile,
            rename_profile,
            set_profile_note,
            switch_profile,
            delete_profile,
            set_profile_avatar,
            clear_profile_avatar,
            read_profile_avatar,
            launcher_versions,
            install_launcher,
            open_launcher_releases,
            restart_launcher,
            refresh_downloads,
            rate_limit_status,
            launch_app,
            uninstall_app,
            skip_update,
            network_status,
            set_show_status,
            set_show_downloads,
            set_show_walls,
            walls::wall_items,
            walls::saved_walls,
            walls::open_link,
            set_background,
            clear_background,
            set_background_look,
            read_background,
            open_github_status_page,
            archive_list,
            archive_download,
            set_archive_enabled,
            open_archive_profile,
            open_repo
        ])
        .run(tauri::generate_context!())
        .expect("error while running Hopper Launcher");
}

#[cfg(test)]
#[allow(dead_code, unused_imports)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    type Routes = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// How many full (not "unchanged") release answers the fake server has sent.
    static FULL_RELEASE_ANSWERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    /// How many requests for a repository's list of releases (the download totals) the fake server has seen.
    static LIST_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Tests that set process-wide environment variables take turns.
    static ENV: Mutex<()> = Mutex::new(());

    fn entry(id: &str, name: &str) -> AppEntry {
        AppEntry { id: id.into(), name: name.into(), tagline: String::new(), repo: "me/x".into(), accent: None, untested_on: vec![], archive: None, release_tag: None, tab: None, page: None, prerelease: None }
    }

    fn script(path: &Path, body: &str, mode: u32) {
        fs::write(path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        let _ = mode;
    }

    /// The environment a child would get: the process's own, changed by what the Command sets or removes.
    fn child_env(cmd: &Command) -> HashMap<String, String> {
        let mut env: HashMap<String, String> =
            std::env::vars().collect();
        for (k, v) in cmd.get_envs() {
            let k = k.to_string_lossy().into_owned();
            match v {
                Some(v) => env.insert(k, v.to_string_lossy().into_owned()),
                None => env.remove(&k),
            };
        }
        env
    }

    #[test]
    fn apps_do_not_inherit_the_launchers_appimage_settings() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let mount = "/tmp/.mount_HopperAbc123";
        let saved: Vec<(String, Option<String>)> = ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PYTHONHOME", "PYTHONPATH", "LD_LIBRARY_PATH", "PATH", "GTK_PATH", "XDG_DATA_DIRS", "GTK_THEME", "MY_OWN_SETTING"]
            .iter()
            .map(|k| (k.to_string(), std::env::var(k).ok()))
            .collect();

        std::env::set_var("APPDIR", mount);
        std::env::set_var("APPIMAGE", "/home/me/Hopper-Launcher.AppImage");
        std::env::set_var("ARGV0", "Hopper-Launcher.AppImage");
        std::env::set_var("OWD", "/home/me");
        std::env::set_var("PYTHONHOME", format!("{mount}/usr/")); // entirely the launcher's
        std::env::set_var("PYTHONPATH", format!("{mount}/usr/share/pyshared/:"));
        std::env::set_var("LD_LIBRARY_PATH", format!("{mount}/usr/lib/:/opt/cuda/lib:{mount}//usr/lib/i386-linux-gnu")); // mixed
        std::env::set_var("PATH", format!("{mount}/usr/bin/:/usr/local/bin:/usr/bin:{mount}/usr/sbin/"));
        std::env::set_var("GTK_PATH", format!("{mount}//usr/lib/gtk-3.0"));
        std::env::set_var("XDG_DATA_DIRS", format!("{mount}/usr/share/:/usr/share:"));
        std::env::set_var("GTK_THEME", "Adwaita:light");
        std::env::set_var("MY_OWN_SETTING", format!("{mount}-lookalike/keep")); // only looks similar

        let mut cmd = Command::new("true");
        scrub_appimage_env(&mut cmd);
        let env = child_env(&cmd);

        for gone in ["APPDIR", "APPIMAGE", "ARGV0", "OWD", "PYTHONHOME", "PYTHONPATH", "GTK_PATH", "GTK_THEME"] {
            assert!(!env.contains_key(gone), "{gone} leaked into the app");
        }
        assert_eq!(env["LD_LIBRARY_PATH"], "/opt/cuda/lib", "the system's own part must stay");
        assert_eq!(env["PATH"], "/usr/local/bin:/usr/bin");
        assert_eq!(env["XDG_DATA_DIRS"], "/usr/share");
        assert_eq!(env["MY_OWN_SETTING"], format!("{mount}-lookalike/keep"), "a similar-looking path was removed");

        // Without an AppImage nothing is touched at all.
        std::env::remove_var("APPDIR");
        let mut cmd = Command::new("true");
        scrub_appimage_env(&mut cmd);
        assert_eq!(cmd.get_envs().count(), 0);

        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(&k, v),
                None => std::env::remove_var(&k),
            }
        }
    }

    /// Not a normal test: reads an environment from HOPPER_ENV_IN, runs the real clean-up on it,
    /// and writes the result to HOPPER_ENV_OUT, so real apps can be started with exactly that.
    #[test]
    #[ignore]
    fn dump_scrubbed_env() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (input, output) = (std::env::var("HOPPER_ENV_IN").unwrap(), std::env::var("HOPPER_ENV_OUT").unwrap());
        for (k, _) in std::env::vars_os().collect::<Vec<_>>() {
            std::env::remove_var(k);
        }
        for line in fs::read_to_string(&input).unwrap().lines() {
            if let Some((k, v)) = line.split_once('=') {
                std::env::set_var(k, v);
            }
        }
        let mut cmd = Command::new("true");
        scrub_appimage_env(&mut cmd);
        let mut out = String::new();
        for (k, v) in child_env(&cmd) {
            out.push_str(&format!("{k}={v}\n"));
        }
        fs::write(output, out).unwrap();
    }

    #[test]
    fn user_order_is_applied_and_cleaned() {
        let mk = |id: &str| AppInfo {
            entry: entry(id, id),
            installed: false,
            version: None,
            folder: false,
            adopted: false,
            path: None,
            ignored_version: None,
            build: None,
        };
        let ids = |apps: &[AppInfo]| apps.iter().map(|a| a.entry.id.clone()).collect::<Vec<_>>();
        let mut apps = vec![mk("a"), mk("b"), mk("c"), mk("d")]; // already alphabetical
        // The user dragged c first, then a. b and d were never placed, so they follow alphabetically.
        apply_order(&mut apps, &["c".to_string(), "a".to_string()]);
        assert_eq!(ids(&apps), ["c", "a", "b", "d"]);
        // No custom order leaves alphabetical order alone.
        let mut apps = vec![mk("a"), mk("b"), mk("c")];
        apply_order(&mut apps, &[]);
        assert_eq!(ids(&apps), ["a", "b", "c"]);
        // Unknown and repeated ids from the page are dropped.
        let known = vec![entry("a", "a"), entry("b", "b")];
        let cleaned = clean_order(vec!["b".into(), "zzz".into(), "a".into(), "b".into()], &known);
        assert_eq!(cleaned, ["b", "a"]);
    }

    // ---------- Internet Archive backup ----------

    /// Metadata in the shape the archive really returns, with real file names from the items.
    fn item_json(files: &[(&str, &str, &str)]) -> Vec<u8> {
        let list: Vec<_> = files
            .iter()
            .map(|(name, size, sha1)| serde_json::json!({"name": name, "size": size, "sha1": sha1, "source": "original", "mtime": "1793300000"}))
            .collect();
        serde_json::to_vec(&serde_json::json!({"metadata": {"title": "x"}, "files": list})).unwrap()
    }

    #[test]
    fn archive_files_are_told_apart_from_real_item_listings() {
        let class = |n: &str| describe_archive_file(n).map(|c| (c.os, c.kind, c.group, c.debug));
        // the archive's own housekeeping and checksum files are never listed
        for hidden in ["hop-tunes_files.xml", "hop-tunes_meta.xml", "hop-tunes_meta.sqlite", "SHA256SUMS", "SHA256SUMS-windows", "SHA256SUMS.txt", "KIT-SHA256SUMS", "Hop-tunes-1.4.0-x86_64.AppImage.zsync", "__ia_thumb.jpg"] {
            assert!(class(hidden).is_none(), "{hidden} should be hidden");
        }
        // programs, with the lower-case extensions the archive stores
        assert_eq!(class("Hop-tunes-1.4.0-x86_64.appimage"), Some(("linux", "AppImage".into(), "program", false)));
        assert_eq!(class("HopCast-release-0.1.15.0-x86_64.appimage"), Some(("linux", "AppImage".into(), "program", false)));
        assert_eq!(class("HopCast-debug-0.1.15.0-x86_64.appimage"), Some(("linux", "AppImage".into(), "program", true)));
        assert_eq!(class("Alias-Maker-Debug-x86_64.appimage").unwrap().3, true);
        assert_eq!(class("HopCast-windows-x64-0.1.15.0.zip"), Some(("windows", "Zip".into(), "program", false)));
        assert_eq!(class("HopCast-android-0.1.15.0.apk"), Some(("android", "APK".into(), "program", false)));
        assert_eq!(class("Anti-Social-Setup-0.23.0-win-x64.exe"), Some(("windows", "Installer".into(), "program", false)));
        assert_eq!(class("Anti-Social-0.23.0-win-x64-portable.exe"), Some(("windows", "Portable".into(), "program", false)));
        assert_eq!(class("Sudo.Make.Art.0.1.2.exe"), Some(("windows", "Program (.exe)".into(), "program", false)));
        assert_eq!(class("Anti-Social-0.23.0-linux-amd64.deb").unwrap().1, ".deb");
        assert_eq!(class("alias-maker-installer.run").unwrap().1, "Installer (.run)");
        assert_eq!(class("alias-maker-1.5.1-1-any.pkg.tar.zst").unwrap().1, "Arch package");
        // other systems and extras are kept but sorted into their own groups
        assert_eq!(class("Anti-Social-0.23.0-3ds.3dsx").unwrap().0, "console");
        assert_eq!(class("Anti-Social-0.23.0-switch.nro").unwrap().1, "Switch");
        assert_eq!(class("Anti-Social-0.23.0-wiiu.wuhb").unwrap().1, "Wii U");
        assert_eq!(class("hop-tunes-1.4.0.tar.gz").unwrap().2, "source");
        assert_eq!(class("hopcast-bin-aur-0.1.15.0.tar.gz").unwrap().2, "packaging");
        assert_eq!(class("hop-tunes-1.4.0-flathub-kit.tar.gz").unwrap().2, "packaging");
        assert_eq!(class("Hop-tunes-x86_64.flatpak").unwrap().1, "Flatpak");
    }

    #[test]
    fn archive_listing_is_sorted_newest_first_and_reads_odd_versions() {
        let meta: serde_json::Value = serde_json::from_slice(&item_json(&[
            ("HopTunes-1.3.2-x86_64.appimage", "10", "a"),
            ("HopTunes-1.10.0-x86_64.appimage", "10", "a"),
            ("HopTunes-1.4.0-x86_64.appimage", "10", "a"),
            ("Sudo.Make.Art.0.1.2.exe", "5", "a"),
            ("app-debug.apk", "5", "a"),
            ("hop-tunes_meta.xml", "5", "a"),
        ]))
        .unwrap();
        let files = archive_files_from(&meta);
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        // 1.10.0 is newer than 1.4.0 (compared number by number, not as text); unversioned files go last
        assert_eq!(names, ["HopTunes-1.10.0-x86_64.appimage", "HopTunes-1.4.0-x86_64.appimage", "HopTunes-1.3.2-x86_64.appimage", "Sudo.Make.Art.0.1.2.exe", "app-debug.apk"]);
        assert_eq!(files[3].version.as_deref(), Some("0.1.2"));
        assert_eq!(files[0].size, 10);
        assert_eq!(files[0].mtime, Some(1793300000));
        assert_eq!(version_from_name("HopCast-release-0.1.15.0-x86_64.appimage"), Some("0.1.15.0".into()));
    }

    #[test]
    fn archive_addresses_are_safe() {
        assert!(valid_item("anti-social-") && valid_item("sudo.-make.-art") && valid_item("hop-tunes"));
        assert!(!valid_item("") && !valid_item("a/b") && !valid_item("a b") && !valid_item("a?x=1") && !valid_item("../x"));
        assert_eq!(percent_encode("My App 1.0 (x).appimage"), "My%20App%201.0%20%28x%29.appimage");
        assert_eq!(percent_encode("v1/a-b_c.d~e"), "v1/a-b_c.d~e");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_app_that_follows_one_release_uses_only_that_release_and_never_repeats_the_main_apps_numbers() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-betatag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        let asset = |f: &str, n: u64| serde_json::json!({"name": f, "size": 4, "download_count": n, "browser_download_url": format!("http://127.0.0.1:{port}/dl/{f}")});
        let body: &[u8] = b"#!/bin/sh\nexit 0\n";
        {
            let mut r = routes.lock().unwrap();
            // the main app: latest is v1.7, with 500 downloads
            r.insert("/repos/me/tunes/releases/latest".into(), serde_json::to_vec(&serde_json::json!({"tag_name": "v1.7.0", "assets": [asset("Tunes-1.7.0-x86_64.AppImage", 500)]})).unwrap());
            // the beta: a pre-release that is NOT "latest", 2 downloads
            r.insert("/repos/me/tunes/releases/tags/v180beta".into(), serde_json::to_vec(&serde_json::json!({"tag_name": "v180beta", "prerelease": true, "assets": [asset("Tunes-180beta-x86_64.AppImage", 2), asset("SHA256SUMS", 9)]})).unwrap());
            r.insert("/dl/Tunes-180beta-x86_64.AppImage".into(), body.to_vec());
            r.insert("/dl/SHA256SUMS".into(), format!("{}  Tunes-180beta-x86_64.AppImage\n", sha(body)).into_bytes());
        }
        let main = AppEntry { repo: "me/tunes".into(), ..entry("tunes", "Tunes") };
        let beta = AppEntry { repo: "me/tunes".into(), release_tag: Some("v180beta".into()), ..entry("tunes-beta", "Tunes (beta)") };

        // Each follows its own release.
        assert_eq!(app_release_typed(&main).unwrap().tag_name, "v1.7.0");
        assert_eq!(app_release_typed(&beta).unwrap().tag_name, "v180beta");
        // A beta's download total is its own release only (not the main app's 500).
        assert_eq!(fetch_app_download_total(&beta).unwrap(), 2);
        // A bad tag in an entry is refused rather than used in an address.
        let bad = AppEntry { release_tag: Some("../x".into()), ..beta.clone() };
        assert!(app_release_typed(&bad).is_err() && fetch_app_download_total(&bad).is_err());

        // It installs beside the main app, from that release, with its own folder.
        let r = install_blocking(&beta, "Tunes-180beta-x86_64.AppImage", None).unwrap();
        assert_eq!((r.tag.as_str(), r.verified), ("v180beta", true));
        let info = list_apps_from(vec![main.clone(), beta.clone()]);
        let by = |id: &str| info.iter().find(|a| a.entry.id == id).unwrap().clone_view();
        assert_eq!(by("tunes-beta"), (true, Some("v180beta".to_string())));
        assert_eq!(by("tunes"), (false, None), "installing the beta must not mark the main app installed");
        assert!(root.join("apps/tunes-beta/Tunes-180beta-x86_64.AppImage").is_file());

        // The issues wall lists the repository once, not once per entry.
        let repos = walls::wall_repos_for_test(&[main, beta]);
        assert_eq!(repos.iter().filter(|(_, _, r)| r == "me/tunes").count(), 1);

        std::env::remove_var("HOPPER_API_BASE");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_app_whose_releases_are_all_pre_releases_can_follow_the_newest_one() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        let rel = |tag: &str, pre: bool, draft: bool| serde_json::json!({"tag_name": tag, "prerelease": pre, "draft": draft, "assets": [{"name": "App-x86_64.AppImage", "size": 4, "browser_download_url": format!("http://127.0.0.1:{port}/dl/x")}]});
        {
            let mut r = routes.lock().unwrap();
            // GitHub's "latest" address finds nothing, because the only release is a pre-release
            r.insert("/repos/me/app/releases/latest".into(), b"__STATUS__:404".to_vec());
            r.insert("/repos/me/app".into(), b"{}".to_vec());
            r.insert("/repos/me/app/releases?per_page=10".into(), serde_json::to_vec(&serde_json::json!([rel("v0.2.0-draft", true, true), rel("v0.1.0", true, false)])).unwrap());
        }
        let plain = AppEntry { repo: "me/app".into(), ..entry("app", "App") };
        let pre = AppEntry { prerelease: Some(true), ..plain.clone() };
        assert!(matches!(app_release_typed(&plain), Err(SourceError::NoRelease)), "without the setting a pre-release is not found");
        assert_eq!(app_release_typed(&pre).unwrap().tag_name, "v0.1.0", "drafts are skipped, the pre-release is followed");
        // A newer release appears: it is followed with no change to the app list.
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=10".into(), serde_json::to_vec(&serde_json::json!([rel("v0.1.1", false, false), rel("v0.1.0", true, false)])).unwrap());
        assert_eq!(app_release_typed(&pre).unwrap().tag_name, "v0.1.1");
        // A pinned tag always wins over the setting.
        let pinned = AppEntry { release_tag: Some("v0.1.0".into()), ..pre.clone() };
        routes.lock().unwrap().insert("/repos/me/app/releases/tags/v0.1.0".into(), serde_json::to_vec(&rel("v0.1.0", true, false)).unwrap());
        assert_eq!(app_release_typed(&pinned).unwrap().tag_name, "v0.1.0");
        std::env::remove_var("HOPPER_API_BASE");
    }

    #[test]
    fn dates_are_written_year_month_day() {
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(ymd(951_782_400), "2000-02-29");
        assert_eq!(ymd(1_767_225_600), "2026-01-01");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_one_time_rollback_from_the_internet_archive_installs_checked_files_and_changes_no_setting() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-iarollback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        std::env::set_var("HOPPER_DATA_DIR", &data);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_ARCHIVE_BASE", format!("http://127.0.0.1:{port}"));
        let app = AppEntry { archive: Some("test-item".into()), repo: "me/tool".into(), ..entry("tool", "Tool") };

        let new: &[u8] = b"#!/bin/sh\necho new\n";
        let old: &[u8] = b"#!/bin/sh\necho old\n";
        let sha1 = |b: &[u8]| to_hex(&<sha1::Sha1 as Digest>::digest(b));
        let publish = |old_sha1: &str| {
            let mut r = routes.lock().unwrap();
            r.clear();
            r.insert(
                "/metadata/test-item".into(),
                item_json(&[
                    ("Tool-1.2.0-x86_64.appimage", "20", &sha1(new)),
                    ("Tool-1.1.0-x86_64.appimage", "20", old_sha1),
                    ("Tool-1.0.0-win-setup.exe", "5", "x"),
                    ("Tool-1.2.0-x86_64-debug.appimage", "5", "x"),
                    ("Tool-1.1.0.tar.gz", "5", "x"),
                    ("test-item_meta.xml", "5", "x"),
                ]),
            );
            r.insert("/download/test-item/Tool-1.2.0-x86_64.appimage".into(), new.to_vec());
            r.insert("/download/test-item/Tool-1.1.0-x86_64.appimage".into(), old.to_vec());
        };
        publish(&sha1(old));

        // Only versions with a real program for this device are offered: not the Windows-only one, the debug
        // build, the source code or the archive's own files. Newest first, with the date.
        let versions = archive_versions_blocking(&app).unwrap();
        assert_eq!(versions.iter().map(|v| v.tag.as_str()).collect::<Vec<_>>(), vec!["v1.2.0", "v1.1.0"]);
        assert_eq!(versions[0].builds.iter().map(|b| b.file.as_str()).collect::<Vec<_>>(), vec!["Tool-1.2.0-x86_64.appimage"]);
        assert_eq!(versions[0].date.as_deref(), Some("2026-10-29"));

        // Install the newest, then roll back to the older one from the archive.
        std::fs::create_dir_all(&data).unwrap();
        let first = install_from_archive_blocking(&app, "Tool-1.2.0-x86_64.appimage").unwrap();
        assert_eq!((first.tag.as_str(), first.verified), ("v1.2.0", true));
        let home = data.join("apps/tool/Tool-1.2.0-x86_64.appimage.home");
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join("settings.json"), b"mine").unwrap();

        let back = install_from_archive_blocking(&app, "Tool-1.1.0-x86_64.appimage").unwrap();
        assert_eq!((back.tag.as_str(), back.verified), ("v1.1.0", true));
        let info = &list_apps_from(vec![app.clone()])[0];
        assert_eq!((info.installed, info.version.as_deref(), info.build.as_deref()), (true, Some("v1.1.0"), Some("Tool-1.1.0-x86_64.appimage")));
        assert_eq!(fs::read(data.join("apps/tool/Tool-1.1.0-x86_64.appimage")).unwrap(), old);
        assert!(!data.join("apps/tool/Tool-1.2.0-x86_64.appimage").exists(), "the newer program was left behind");
        assert_eq!(fs::read_to_string(data.join("apps/tool/Tool-1.1.0-x86_64.appimage.home/settings.json")).unwrap(), "mine", "the app's settings did not follow");
        assert!(!data.join("apps/tool/.part").exists(), "a temporary folder was left behind");
        // It was a one-time use: the Internet Archive backup setting is exactly as it was (off).
        assert!(!load_settings().archive_enabled);

        // A file that fails the archive's checksum is thrown away and the working install is untouched.
        publish("0000000000000000000000000000000000000000");
        let err = install_from_archive_blocking(&app, "Tool-1.1.0-x86_64.appimage").unwrap_err();
        assert!(err.contains("Internet Archive's checksum"), "{err}");
        assert_eq!(list_apps_from(vec![app.clone()])[0].version.as_deref(), Some("v1.1.0"));
        assert!(!data.join("apps/tool/.part").exists());
        // Only files the item lists, and only builds for this device, can be installed.
        assert!(install_from_archive_blocking(&app, "../../etc/passwd").is_err());
        assert!(install_from_archive_blocking(&app, "Tool-1.0.0-win-setup.exe").unwrap_err().contains("not a build for this device"));
        assert!(install_from_archive_blocking(&entry("none", "None"), "Tool-1.1.0-x86_64.appimage").is_err());

        std::env::remove_var("HOPPER_ARCHIVE_BASE");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_internet_archive_status_is_only_asked_for_while_the_backup_is_on() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-iastatus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_ARCHIVE_BASE", format!("http://127.0.0.1:{port}"));
        routes.lock().unwrap().insert("/".into(), b"hello".to_vec());

        // Switched off (the default): nothing is contacted.
        assert_eq!(fetch_archive_status().indicator, "off");
        set_archive_enabled(true).unwrap();
        assert_eq!(fetch_archive_status().indicator, "none");
        routes.lock().unwrap().insert("/".into(), b"__STATUS__:503".to_vec());
        assert_eq!(fetch_archive_status().indicator, "major");
        std::env::set_var("HOPPER_ARCHIVE_BASE", "http://127.0.0.1:1");
        assert_eq!(fetch_archive_status().indicator, "major", "an archive that does not answer is trouble");
        set_archive_enabled(false).unwrap();
        assert_eq!(fetch_archive_status().indicator, "off");

        std::env::remove_var("HOPPER_ARCHIVE_BASE");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_downloads_are_checked_and_saved_safely() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-archive-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        std::env::set_var("HOPPER_DATA_DIR", root.join("data"));
        std::env::set_var("HOPPER_DOWNLOAD_DIR", root.join("downloads"));
        let (port, routes) = serve();
        std::env::set_var("HOPPER_ARCHIVE_BASE", format!("http://127.0.0.1:{port}"));

        let body: &[u8] = b"#!/bin/sh\nexit 0\n";
        let good_sha1 = to_hex(&<sha1::Sha1 as Digest>::digest(body));
        let good_sha256 = sha(body);
        let app = AppEntry { archive: Some("test-item".into()), ..entry("tool", "Tool") };
        let publish_item = |sha1: &str, sums: &str| {
            let mut r = routes.lock().unwrap();
            r.clear();
            r.insert(
                "/metadata/test-item".into(),
                item_json(&[("Tool-1.2.0-x86_64.appimage", "17", sha1), ("SHA256SUMS", "100", "x"), ("test-item_meta.xml", "5", "x")]),
            );
            r.insert("/download/test-item/Tool-1.2.0-x86_64.appimage".into(), body.to_vec());
            // the developer's checksum file names the file with the GitHub spelling (capital letters)
            r.insert("/download/test-item/SHA256SUMS".into(), sums.as_bytes().to_vec());
        };

        // A good file is saved, made runnable, and checked two ways, with upper/lower case ignored.
        publish_item(&good_sha1, &format!("{good_sha256}  Tool-1.2.0-x86_64.AppImage\n"));
        let got = archive_download_blocking(&app, "Tool-1.2.0-x86_64.appimage", |_, _| {}).unwrap();
        assert_eq!(got.verified, ["Internet Archive checksum", "SHA256SUMS"]);
        assert_eq!(fs::read(&got.path).unwrap(), body);
        assert!(got.path.ends_with("Tool-1.2.0-x86_64.appimage"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&got.path).unwrap().permissions().mode() & 0o111, 0, "an AppImage must be runnable");
        }

        // A second download never overwrites the first.
        let again = archive_download_blocking(&app, "Tool-1.2.0-x86_64.appimage", |_, _| {}).unwrap();
        assert!(again.path.ends_with("Tool-1.2.0-x86_64 (1).appimage"), "{}", again.path);
        assert!(Path::new(&got.path).exists());

        // A file that does not match the archive's checksum is thrown away, with no leftovers.
        let before = fs::read_dir(root.join("downloads")).unwrap().count();
        publish_item("0000000000000000000000000000000000000000", &format!("{good_sha256}  Tool-1.2.0-x86_64.appimage\n"));
        let err = archive_download_blocking(&app, "Tool-1.2.0-x86_64.appimage", |_, _| {}).unwrap_err();
        assert!(err.contains("Internet Archive's checksum"), "{err}");
        assert_eq!(fs::read_dir(root.join("downloads")).unwrap().count(), before, "a bad download left a file behind");

        // So does one that fails the developer's own SHA256SUMS.
        publish_item(&good_sha1, &format!("{}  Tool-1.2.0-x86_64.AppImage\n", "f".repeat(64)));
        let err = archive_download_blocking(&app, "Tool-1.2.0-x86_64.appimage", |_, _| {}).unwrap_err();
        assert!(err.contains("SHA256SUMS"), "{err}");
        assert_eq!(fs::read_dir(root.join("downloads")).unwrap().count(), before);

        // Only files the item really lists, and real files, can be fetched.
        assert!(archive_download_blocking(&app, "../../etc/passwd", |_, _| {}).is_err());
        assert!(archive_download_blocking(&app, "test-item_meta.xml", |_, _| {}).is_err());
        assert!(archive_download_blocking(&entry("none", "None"), "x.appimage", |_, _| {}).unwrap_err().contains("no Internet Archive item"));

        // A missing item says so plainly.
        routes.lock().unwrap().insert("/metadata/test-item".into(), b"{}".to_vec());
        assert!(fetch_archive_metadata("test-item").unwrap_err().contains("does not exist"));

        std::env::remove_var("HOPPER_ARCHIVE_BASE");
        std::env::remove_var("HOPPER_DOWNLOAD_DIR");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_backup_is_off_by_default_and_never_calls_out_while_off() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!Settings::default().archive_enabled);
        let root = std::env::temp_dir().join(format!("hopper-archive-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        // Nothing is listening here: if the code tried to call out it would fail differently.
        std::env::set_var("HOPPER_ARCHIVE_BASE", "http://127.0.0.1:1");
        assert!(archive_overview().unwrap_err().contains("switched off"));
        assert!(!settings_view().archive_enabled);
        set_archive_enabled(true).unwrap();
        assert!(settings_view().archive_enabled);
        // On: apps without an item say so, and an unreachable archive is an error for that app only.
        let items = archive_overview().unwrap();
        assert!(items.iter().all(|i| i.error.is_some()));
        set_archive_enabled(false).unwrap();
        assert!(archive_overview().is_err());
        std::env::remove_var("HOPPER_ARCHIVE_BASE");
        let _ = fs::remove_dir_all(&root);
    }

    /// Needs the internet: reads your real archive items. Run with `cargo test real_archive -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_archive_items_are_readable() {
        for app in load_manifest().unwrap() {
            let item = app.archive.clone().unwrap_or_else(|| panic!("{} has no archive item", app.name));
            // HOPPER_REAL_META_DIR: item listings saved earlier (for machines that cannot reach archive.org directly).
            let meta = match std::env::var_os("HOPPER_REAL_META_DIR") {
                Some(dir) => serde_json::from_slice(&fs::read(Path::new(&dir).join(format!("{item}.json"))).unwrap()).unwrap(),
                None => fetch_archive_metadata(&item).unwrap_or_else(|e| panic!("{item}: {e}")),
            };
            let files = archive_files_from(&meta);
            let programs: Vec<_> = files.iter().filter(|f| f.group == "program" && !f.debug).collect();
            println!("{:<16} {:<16} {:>2} files shown, {:>2} programs: {}", app.name, item, files.len(), programs.len(), programs.iter().map(|f| f.kind.as_str()).collect::<Vec<_>>().join(", "));
            assert!(!programs.is_empty(), "{item} lists no programs");
        }
    }

    // ---------- is an app's source still there? ----------

    const DAY: u64 = 24 * 3600;

    #[test]
    fn an_app_is_only_declared_gone_after_patient_evidence() {
        let none = Health::default();
        // Healthy and "no release yet" clear everything.
        assert_eq!(assess(&Health { unreachable_since: Some(5), missing_since: Some(5) }, Outcome::Fine, true, 100), (Source::Ok, none.clone()));
        assert_eq!(assess(&none, Outcome::NoRelease, true, 100), (Source::NoRelease, none.clone()));
        // A rate limit means GitHub is up: nothing changes.
        let prev = Health { unreachable_since: Some(7), missing_since: None };
        assert_eq!(assess(&prev, Outcome::RateLimited, true, 100), (Source::Ok, prev.clone()));

        // The user's own internet down: never trouble, never gone, and the clock does not move.
        assert_eq!(assess(&none, Outcome::Unreachable, false, 100), (Source::Offline, none.clone()));
        assert_eq!(assess(&prev, Outcome::Unreachable, false, 100 + 90 * DAY), (Source::Offline, prev.clone()));

        // GitHub failing while the internet works: trouble first, gone only after a full week.
        let t0 = 1_000_000;
        let (state, h) = assess(&none, Outcome::Unreachable, true, t0);
        assert_eq!((state, h.unreachable_since), (Source::Trouble, Some(t0)));
        assert_eq!(assess(&h, Outcome::Unreachable, true, t0 + 6 * DAY + 3600).0, Source::Trouble);
        assert_eq!(assess(&h, Outcome::Unreachable, true, t0 + 7 * DAY).0, Source::Gone);
        // Time spent offline in between does not count toward the week.
        let (_, still) = assess(&h, Outcome::Unreachable, false, t0 + 5 * DAY);
        assert_eq!(still, h);
        // Recovery clears it.
        assert_eq!(assess(&h, Outcome::Fine, true, t0 + 8 * DAY), (Source::Ok, none.clone()));

        // A repository reported missing: confirmed only by a second report at least a day later.
        let (state, h) = assess(&none, Outcome::Gone, true, t0);
        assert_eq!((state, h.missing_since), (Source::Trouble, Some(t0)));
        assert_eq!(assess(&h, Outcome::Gone, true, t0 + 3600).0, Source::Trouble);
        assert_eq!(assess(&h, Outcome::Gone, true, t0 + DAY).0, Source::Gone);
        assert_eq!(assess(&h, Outcome::Fine, true, t0 + 2 * DAY).0, Source::Ok);
    }

    fn release_json() -> Vec<u8> {
        br#"{"tag_name":"v1.0.0","assets":[]}"#.to_vec()
    }

    #[test]
    fn checks_follow_the_patient_rules_against_a_fake_github() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-source-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        // The user's internet "works" (a listener we keep open); the status page is unreachable.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("HOPPER_PROBE_ADDRS", listener.local_addr().unwrap().to_string());
        std::env::set_var("HOPPER_STATUS_URL", "http://127.0.0.1:1/none");

        let status = |code: &str| format!("__STATUS__:{code}").into_bytes();
        {
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/ok/releases/latest".into(), release_json());
            r.insert("/repos/me/norelease/releases/latest".into(), status("404"));
            r.insert("/repos/me/norelease".into(), b"{}".to_vec());
            r.insert("/repos/me/missing/releases/latest".into(), status("404"));
            r.insert("/repos/me/missing".into(), status("404"));
            r.insert("/repos/me/blocked/releases/latest".into(), status("451"));
            r.insert("/repos/me/limited/releases/latest".into(), status("429"));
            r.insert("/repos/me/broken/releases/latest".into(), status("503"));
            r.insert("/repos/me/denied/releases/latest".into(), status("403"));
        }
        let apps: Vec<AppEntry> = ["ok", "norelease", "missing", "blocked", "broken", "denied"]
            .iter()
            .map(|n| AppEntry { repo: format!("me/{n}"), ..entry(n, n) })
            .collect();
        let dev = device::Device { os: "linux".into(), arch: "x86_64".into(), ram_gb: None, gpus: vec![] };
        let src = |infos: &[ReleaseInfo], id: &str| infos.iter().find(|i| i.id == id).unwrap().source;

        let t0 = 1_000_000;
        let first = check_all(&apps, &dev, t0);
        assert_eq!(src(&first, "ok"), Source::Ok);
        assert_eq!(src(&first, "norelease"), Source::NoRelease);
        assert_eq!(src(&first, "missing"), Source::Trouble, "one report is not enough");
        assert_eq!(src(&first, "blocked"), Source::Trouble);
        assert_eq!(src(&first, "broken"), Source::Trouble);
        // a plain 403 (no rate-limit headers) is "could not get through", not "rate limited"
        assert_eq!(src(&first, "denied"), Source::Trouble);
        assert!(!first.iter().find(|i| i.id == "denied").unwrap().error.as_deref().unwrap().contains("Rate limit"));
        assert_eq!(first.iter().find(|i| i.id == "broken").unwrap().error.as_deref(), Some("Can't reach GitHub right now"));
        assert_eq!(first.iter().find(|i| i.id == "ok").unwrap().tag.as_deref(), Some("v1.0.0"));

        let day2 = check_all(&apps, &dev, t0 + DAY + 3600);
        assert_eq!(src(&day2, "missing"), Source::Gone, "reported twice, a day apart");
        assert_eq!(src(&day2, "blocked"), Source::Gone);
        assert_eq!(src(&day2, "broken"), Source::Trouble, "GitHub trouble needs a full week");
        assert_eq!(src(&day2, "ok"), Source::Ok);

        assert_eq!(src(&check_all(&apps, &dev, t0 + 8 * DAY), "broken"), Source::Gone);

        // A rate limit is not a failure of the repository: it keeps its place and says why, and GitHub's
        // answer is remembered for everyone (checked on its own, because it pauses every other question).
        let limited = vec![AppEntry { repo: "me/limited".into(), ..entry("limited", "limited") }];
        let lim = check_all(&limited, &dev, t0);
        assert_eq!(src(&lim, "limited"), Source::Ok);
        assert!(lim[0].error.as_deref().unwrap().contains("Rate limit"));
        assert!(rate_limit_status().reset_at.is_some());
        RATE_RESET.store(0, std::sync::atomic::Ordering::SeqCst);

        // Everything comes back: the marks are cleared.
        {
            let mut r = routes.lock().unwrap();
            for n in ["missing", "blocked", "broken", "denied"] {
                r.insert(format!("/repos/me/{n}/releases/latest"), release_json());
            }
        }
        let back = check_all(&apps, &dev, t0 + 9 * DAY);
        assert!(back.iter().all(|i| matches!(i.source, Source::Ok | Source::NoRelease)), "{:?}", back.iter().map(|i| i.source).collect::<Vec<_>>());
        assert_eq!(load_health()["missing"], Health::default());

        // Now the user's internet goes down: GitHub looks unreachable, but nothing is ever marked gone.
        routes.lock().unwrap().insert("/repos/me/broken/releases/latest".into(), status("503"));
        std::env::set_var("HOPPER_PROBE_ADDRS", "127.0.0.1:1");
        let before = load_health()["broken"].clone();
        for offset in [10, 20, 40, 120] {
            let offline = check_all(&apps, &dev, t0 + offset * DAY);
            assert_eq!(src(&offline, "broken"), Source::Offline, "day {offset}");
        }
        assert_eq!(load_health()["broken"], before, "being offline must not start any clock");

        for k in ["HOPPER_API_BASE", "HOPPER_PROBE_ADDRS", "HOPPER_STATUS_URL"] {
            std::env::remove_var(k);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_server_that_never_answers_is_given_up_on_instead_of_hanging() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        // Accepts connections and then says nothing, like a network that swallows the request.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for stream in listener.incoming().flatten() {
                held.push(stream);
            }
        });
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("HOPPER_READ_TIMEOUT_SECS", "1");
        let started = std::time::Instant::now();
        let result = latest_release_typed("me/hangs");
        let took = started.elapsed();
        std::env::remove_var("HOPPER_API_BASE");
        std::env::remove_var("HOPPER_READ_TIMEOUT_SECS");
        assert!(matches!(result, Err(SourceError::Unreachable(_))), "{result:?}");
        assert!(took < std::time::Duration::from_secs(5), "took {took:?}: it hung instead of giving up");
    }

    #[test]
    fn the_corner_status_tells_online_from_offline_and_reads_githubs_feed() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-netstatus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        let feed = |indicator: &str, text: &str| format!(r#"{{"status":{{"indicator":"{indicator}","description":"{text}"}}}}"#).into_bytes();
        std::env::set_var("HOPPER_STATUS_URL", format!("http://127.0.0.1:{port}/status"));
        std::env::set_var("HOPPER_PROBE_ADDRS", "127.0.0.1:1"); // a closed port: the bare check fails

        // GitHub's own feed answers: online, and its words are passed on.
        routes.lock().unwrap().insert("/status".into(), feed("none", "All Systems Operational"));
        let n = check_network();
        assert_eq!((n.internet.as_str(), n.github.indicator.as_str(), n.github.description.as_str()), ("online", "none", "All Systems Operational"));
        for level in ["minor", "major", "critical", "maintenance"] {
            routes.lock().unwrap().insert("/status".into(), feed(level, "x"));
            assert_eq!(check_network().github.indicator, level);
        }
        // A word we do not know is shown as unknown, not trusted.
        routes.lock().unwrap().insert("/status".into(), feed("sparkly", "x"));
        assert_eq!(check_network().github.indicator, "unknown");

        // The feed is unreachable and so is everything else: offline.
        std::env::set_var("HOPPER_STATUS_URL", "http://127.0.0.1:1/status");
        let off = check_network();
        assert_eq!((off.internet.as_str(), off.github.indicator.as_str(), off.github.description.as_str()), ("offline", "unknown", "No internet connection"));
        assert!(!internet_works());

        // The feed is unreachable but the internet works (the bare check succeeds): online, GitHub unknown.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("HOPPER_PROBE_ADDRS", listener.local_addr().unwrap().to_string());
        let n = check_network();
        assert_eq!((n.internet.as_str(), n.github.indicator.as_str()), ("online", "unknown"));
        assert!(internet_works());

        // With the indicator switched off, the status page is never asked, even to check the internet.
        routes.lock().unwrap().insert("/status".into(), feed("none", "All Systems Operational"));
        std::env::set_var("HOPPER_STATUS_URL", format!("http://127.0.0.1:{port}/status"));
        std::env::set_var("HOPPER_PROBE_ADDRS", "127.0.0.1:1");
        assert!(internet_works(), "status page answers while the indicator is on");
        set_show_status(false).unwrap();
        assert!(!internet_works(), "indicator off: only the bare check is used");
        assert!(Settings::default().show_status, "the indicator is on by default");

        for k in ["HOPPER_STATUS_URL", "HOPPER_PROBE_ADDRS"] {
            std::env::remove_var(k);
        }
        let _ = fs::remove_dir_all(&root);
    }

    // ---------- download totals ----------

    fn counted(json: &str) -> Vec<CountedRelease> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn download_totals_add_every_system_and_version_but_never_extras() {
        let releases = counted(
            r#"[
              {"draft": false, "assets": [
                {"name": "App-1.0-x86_64.AppImage", "download_count": 100},
                {"name": "App-windows-x64-1.0.zip", "download_count": 50},
                {"name": "App-Setup-1.0-x64.exe", "download_count": 40},
                {"name": "App-android-1.0.apk", "download_count": 10},
                {"name": "SHA256SUMS", "download_count": 999},
                {"name": "SHA256SUMS-windows", "download_count": 999},
                {"name": "App-debug-1.0-x86_64.AppImage", "download_count": 999},
                {"name": "app-source-1.0.tar.gz", "download_count": 999},
                {"name": "app-bin-aur-1.0.tar.gz", "download_count": 999}]},
              {"draft": false, "assets": [
                {"name": "App-0.9-x86_64.AppImage", "download_count": 7},
                {"name": "App-Setup-0.9-x64.exe", "download_count": 3}]},
              {"draft": true, "assets": [{"name": "App-2.0-x86_64.AppImage", "download_count": 1000}]}
            ]"#,
        );
        // 100 + 50 + 40 + 10 across Linux, Windows and Android, plus 7 + 3 from the older version: one total.
        assert_eq!(sum_downloads(&releases), 210);
        assert_eq!(sum_downloads(&[]), 0);
        // an asset with no count counts as zero rather than breaking the sum
        assert_eq!(sum_downloads(&counted(r#"[{"assets": [{"name": "A.AppImage"}]}]"#)), 0);
        assert!(counts_as_download("Sudo.Make.Art.0.1.2.exe") && counts_as_download("Hop-tunes-1.4.0-x86_64.appimage"));
        assert!(!counts_as_download("KIT-SHA256SUMS") && !counts_as_download("HopCast-debug-0.1.15.0-x86_64.appimage"));
    }

    #[test]
    fn download_totals_follow_github_pages_so_long_histories_are_counted_in_full() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        let page = |n: usize, count: u64| {
            let list: Vec<_> = (0..n).map(|i| serde_json::json!({"draft": false, "assets": [{"name": format!("App-{i}.AppImage"), "download_count": count}]})).collect();
            serde_json::to_vec(&list).unwrap()
        };
        {
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/long/releases?per_page=100&page=1".into(), page(100, 2)); // a full page: ask for the next
            r.insert("/repos/me/long/releases?per_page=100&page=2".into(), page(7, 1));
            r.insert("/repos/me/short/releases?per_page=100&page=1".into(), page(3, 5)); // fewer than 100: that was all
        }
        assert_eq!(fetch_download_total("me/long").unwrap(), 100 * 2 + 7);
        assert_eq!(fetch_download_total("me/short").unwrap(), 15);
        assert_eq!(fetch_download_total("me/missing").unwrap_err(), SourceError::Gone);
        std::env::remove_var("HOPPER_API_BASE");
    }

    #[test]
    fn profiles_keep_their_own_name_picture_and_background() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-profiles-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data = root.join("data");
        std::env::set_var("HOPPER_DATA_DIR", &data);
        let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[0; 16]].concat();
        let put = |name: &str, bytes: &[u8]| { let p = root.join(name); fs::write(&p, bytes).unwrap(); p };

        // An older version's background is moved into the first profile, not lost.
        fs::create_dir_all(data.join("background")).unwrap();
        fs::write(data.join("background/background.png"), &png).unwrap();
        fs::write(data.join("settings.json"), r#"{"first_run_done":true,"bg_file":"background.png","bg_dim":40,"bg_blur":3}"#).unwrap();
        let v = profiles_view();
        assert_eq!((v.active.as_str(), v.profiles.len(), v.profiles[0].name.as_str()), ("default", 1, "Player"));
        let s = settings_view();
        assert_eq!((s.bg_has, s.bg_dim, s.bg_blur), (true, 40, 3));
        assert_eq!(read_background_bytes().unwrap(), png);
        assert!(!data.join("background").exists());

        // A second profile starts plain and has its own look; the first keeps its picture.
        create_profile_named("  Gamehopper  ").unwrap();
        let second = profiles_view().profiles[1].id.clone();
        assert_eq!(profiles_view().profiles[1].name, "Gamehopper");
        let mut p = load_profiles();
        p.active = second.clone();
        save_profiles(&p).unwrap();
        let s = settings_view();
        assert_eq!((s.bg_has, s.bg_dim, s.bg_blur), (false, 55, 0));
        set_background_from(&put("two.png", &png)).unwrap();
        set_background_look(10, 0).unwrap();
        p.active = "default".into();
        save_profiles(&p).unwrap();
        assert_eq!((settings_view().bg_dim, settings_view().bg_blur), (40, 3), "switching profiles changed another profile's look");

        // Pictures: only real pictures, and only up to the size limit; clearing removes the file.
        assert!(set_avatar_from("default", &put("fake.png", b"words")).is_err());
        set_avatar_from("default", &put("me.png", &png)).unwrap();
        assert_eq!(profiles_view().profiles[0].avatar_mime.as_deref(), Some("image/png"));
        assert_eq!(read_avatar_bytes("default").unwrap(), png);
        assert!(read_avatar_bytes(&second).is_err(), "one profile must not show another's picture");
        clear_avatar_of("default").unwrap();
        assert!(read_avatar_bytes("default").is_err());

        // The private note is kept per profile, limited to 300 characters.
        set_note_of("default", "  how I feel \u{7}today\nline two ").unwrap();
        assert_eq!(profiles_view().profiles[0].note, "  how I feel today\nline two ");
        set_note_of("default", &"é".repeat(400)).unwrap();
        assert_eq!(profiles_view().profiles[0].note.chars().count(), 300);
        assert!(set_note_of("nope", "x").is_err());
        create_profile_named("Other").unwrap();
        let other = profiles_view().profiles.last().unwrap().id.clone();
        assert_eq!(profiles_view().profiles.last().unwrap().note, "", "a note leaked into another profile");
        delete_profile_by_id(&other).unwrap();
        set_note_of("default", "").unwrap();

        // Names are checked; an unknown id is refused; the last profile can't be deleted.
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(25)).is_err());
        assert!(delete_profile_by_id("nope").is_err());
        delete_profile_by_id(&second).unwrap();
        assert!(!profile_dir(&second).exists());
        assert_eq!(profiles_view().profiles.len(), 1);
        assert!(delete_profile_by_id("default").is_err());
        // Deleting the active profile moves on to another.
        create_profile_named("Guest").unwrap();
        let guest = profiles_view().profiles[1].id.clone();
        let mut p = load_profiles();
        p.active = guest.clone();
        save_profiles(&p).unwrap();
        delete_profile_by_id(&guest).unwrap();
        assert_eq!(profiles_view().active, "default");
        // A tampered profile id can't point outside the profiles folder.
        assert_eq!(profile_dir("../../x"), data.join("profiles/default"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_walls_list_issues_and_discussions_keep_the_last_reading_and_skip_pull_requests() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-walls-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        std::env::set_var("HOPPER_SELF_REPO", "me/self");
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("HOPPER_WEB_BASE", format!("http://127.0.0.1:{port}"));
        let issues = serde_json::to_vec(&serde_json::json!([
            {"number": 5, "title": "Crash on start", "html_url": "https://github.com/me/app/issues/5", "updated_at": "2026-11-02T10:00:00Z", "comments": 3, "user": {"login": "viewer"}, "labels": [{"name": "bug"}]},
            {"number": 4, "title": "A pull request", "html_url": "https://github.com/me/app/pull/4", "updated_at": "2026-11-01T10:00:00Z", "comments": 0, "user": {"login": "dev"}, "labels": [], "pull_request": {"url": "x"}}
        ])).unwrap();
        let feed = br#"<feed><entry><updated>2026-11-01T10:00:00Z</updated><link rel="alternate" href="https://github.com/me/app/discussions/9"/><title>Ideas</title><author><name>fan</name></author></entry></feed>"#.to_vec();
        {
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/app/issues?state=open&sort=updated&per_page=30".into(), issues);
            r.insert("/me/app/discussions.atom".into(), feed);
            r.insert("/repos/me/self/issues?state=open&sort=updated&per_page=30".into(), b"[]".to_vec());
            r.insert("/me/self/discussions.atom".into(), b"__STATUS__:404".to_vec());
        }
        let apps = vec![AppEntry { repo: "me/app".into(), ..entry("app", "App") }];
        let w = walls::refresh_walls_blocking(&apps, 1_000);
        assert_eq!(w.issues.len(), 2, "one wall per repository: the app and the launcher");
        let a = &w.issues[0];
        assert_eq!((a.items.len(), a.items[0].title.as_str(), a.items[0].comments, a.fresh), (1, "Crash on start", Some(3), true), "the pull request must be left out");
        assert_eq!(a.items[0].labels, vec!["bug".to_string()]);
        assert_eq!(w.discussions[0].items[0].title, "Ideas");
        assert_eq!(w.discussions[1].note.as_deref(), Some("Discussions are not turned on here."));

        // GitHub stops answering: the last reading is kept, marked as not fresh.
        {
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/app/issues?state=open&sort=updated&per_page=30".into(), b"__STATUS__:503".to_vec());
            r.insert("/me/app/discussions.atom".into(), b"__STATUS__:503".to_vec());
        }
        let w2 = walls::refresh_walls_blocking(&apps, 2_000);
        assert_eq!((w2.issues[0].items.len(), w2.issues[0].fresh, w2.issues[0].at), (1, false, Some(1_000)));
        assert_eq!((w2.discussions[0].items.len(), w2.discussions[0].fresh), (1, false));
        // And it is what the walls show at the next start, with no request at all.
        assert_eq!(walls::saved_walls().issues[0].items[0].title, "Crash on start");

        // Switched off: nothing is shown or read.
        set_show_walls(false).unwrap();
        assert!(walls::saved_walls().issues.is_empty());
        for k in ["HOPPER_SELF_REPO", "HOPPER_API_BASE", "HOPPER_WEB_BASE"] {
            std::env::remove_var(k);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_rate_limit_is_remembered_with_its_reset_time_and_nothing_is_asked_until_then() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        RATE_RESET.store(0, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(rate_limit_status().reset_at, None);

        let reset = unix_now() + 600;
        routes.lock().unwrap().insert("/repos/me/app/releases/latest".into(), format!("__LIMIT__:{reset}").into_bytes());
        assert!(matches!(latest_release_typed("me/app"), Err(SourceError::RateLimited)));
        assert_eq!(rate_limit_status().reset_at, Some(reset), "the reset time GitHub gave must be shown");
        assert_eq!(SourceError::RateLimited.message(), "Rate limit reached");

        // While limited, nothing is asked: even a healthy server is not contacted.
        routes.lock().unwrap().insert("/repos/me/app/releases/latest".into(), release_json());
        assert!(matches!(latest_release_typed("me/app"), Err(SourceError::RateLimited)));
        assert!(matches!(fetch_download_total("me/app"), Err(SourceError::RateLimited)));

        // Once the time has passed, the launcher asks again and the limit is forgotten.
        RATE_RESET.store(unix_now().saturating_sub(5).max(1), std::sync::atomic::Ordering::SeqCst);
        assert_eq!(latest_release_typed("me/app").unwrap().tag_name, "v1.0.0");
        assert_eq!(rate_limit_status().reset_at, None);

        // A "retry after N seconds" answer counts too, and a silly wait is cut down.
        routes.lock().unwrap().insert("/repos/me/app/releases/latest".into(), b"__STATUS__:429".to_vec());
        assert!(matches!(latest_release_typed("me/app"), Err(SourceError::RateLimited)));
        let until = rate_limit_status().reset_at.expect("a 429 must start a countdown");
        assert!(until >= unix_now() + RATE_FALLBACK_SECS - 5 && until <= unix_now() + RATE_MAX_SECS, "{until}");
        RATE_RESET.store(0, std::sync::atomic::Ordering::SeqCst);
        std::env::remove_var("HOPPER_API_BASE");
    }

    #[test]
    fn refreshing_the_totals_on_demand_updates_them_and_never_blanks_them() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-refresh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        let list = |n: u64| serde_json::to_vec(&vec![serde_json::json!({"draft": false, "assets": [{"name": "App.AppImage", "download_count": n}]})]).unwrap();
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=100&page=1".into(), list(10));
        let apps = vec![AppEntry { repo: "me/app".into(), ..entry("app", "App") }];
        let r = refresh_downloads_blocking(&apps, 100);
        assert_eq!((r[0].downloads, r[0].at), (Some(10), Some(100)));
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=100&page=1".into(), list(25));
        assert_eq!(refresh_downloads_blocking(&apps, 200)[0].downloads, Some(25));
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=100&page=1".into(), b"__STATUS__:503".to_vec());
        let kept = refresh_downloads_blocking(&apps, 300);
        assert_eq!((kept[0].downloads, kept[0].at), (Some(25), Some(200)), "a failed refresh must keep the last real number");
        std::env::remove_var("HOPPER_API_BASE");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn version_comparison_for_the_launcher_itself() {
        assert!(newer_than("v0.4.1", "v0.4.0"));
        assert!(newer_than("v0.10.0", "v0.9.9"));
        assert!(newer_than("v1.0.0", "v0.99.0"));
        assert!(!newer_than("v0.4.0", "v0.4.0"));
        assert!(!newer_than("v0.3.9", "v0.4.0"));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_launcher_replaces_itself_in_place_and_refuses_a_bad_download() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-self-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        std::env::set_var("HOPPER_DATA_DIR", root.join("data"));
        let me = root.join("Hopper-Launcher-old.AppImage");
        fs::write(&me, b"old launcher").unwrap();
        std::env::set_var("HOPPER_SELF_PATH", &me);
        std::env::set_var("HOPPER_SELF_REPO", "me/app");
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));

        let new: &[u8] = b"#!/bin/sh\nexit 0\n";
        publish(port, &routes, "v9.0.0", new, &sha(new));
        assert_eq!(self_update_mode(), "appimage");
        let info = check_launcher_blocking();
        assert_eq!((info.latest.as_deref(), info.newer), (Some("v9.0.0"), true));
        assert_eq!(info.builds.iter().map(|b| b.file.as_str()).collect::<Vec<_>>(), vec!["App-x86_64.AppImage"]);

        // A download that does not match its checksum leaves the running launcher untouched.
        publish(port, &routes, "v9.0.0", b"#!/bin/sh\necho evil\n", &sha(new));
        let err = install_self_blocking("App-x86_64.AppImage", None).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert_eq!(fs::read(&me).unwrap(), b"old launcher");
        assert!(!root.join(".Hopper-Launcher-old.AppImage.new").exists(), "a rejected download was left behind");

        // A good one replaces it in place, runnable, with nothing left over.
        publish(port, &routes, "v9.0.0", new, &sha(new));
        let r = install_self_blocking("App-x86_64.AppImage", None).unwrap();
        assert_eq!((r.tag.as_str(), r.verified, r.restart), ("v9.0.0", true, true));
        assert_eq!(fs::read(&me).unwrap(), new);
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&me).unwrap().permissions().mode() & 0o111, 0, "the new launcher is not executable");
        }
        let left: Vec<_> = fs::read_dir(&root).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, vec!["Hopper-Launcher-old.AppImage".to_string()], "unexpected leftovers");
        // Only the AppImage build is accepted for an in-place update.
        assert!(install_self_blocking("App-win.zip", None).is_err());

        for k in ["HOPPER_SELF_PATH", "HOPPER_SELF_REPO", "HOPPER_API_BASE"] {
            std::env::remove_var(k);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_counts_are_kept_for_offline_and_switched_off_means_no_requests() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-counts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        std::env::set_var("HOPPER_DATA_DIR", &root);
        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        std::env::set_var("HOPPER_STATUS_URL", "http://127.0.0.1:1/none");
        std::env::set_var("HOPPER_PROBE_ADDRS", "127.0.0.1:1");
        let list = |n: u64| serde_json::to_vec(&vec![serde_json::json!({"draft": false, "assets": [{"name": "App.AppImage", "download_count": n}, {"name": "SHA256SUMS", "download_count": 500}]})]).unwrap();
        {
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/app/releases/latest".into(), release_json());
            r.insert("/repos/me/app/releases?per_page=100&page=1".into(), list(41));
        }
        let apps = vec![AppEntry { repo: "me/app".into(), ..entry("app", "App") }];
        let dev = device::Device { os: "linux".into(), arch: "x86_64".into(), ram_gb: None, gpus: vec![] };
        let hits = || LIST_HITS.load(std::sync::atomic::Ordering::SeqCst);

        // A fresh reading: the checksum file's 500 is not counted.
        let first = check_all(&apps, &dev, 1_000);
        assert_eq!((first[0].downloads, first[0].downloads_at), (Some(41), Some(1_000)));
        // The numbers move on: the next reading shows them, stamped with the new time.
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=100&page=1".into(), list(57));
        let second = check_all(&apps, &dev, 2_000);
        assert_eq!((second[0].downloads, second[0].downloads_at), (Some(57), Some(2_000)));

        // The list becomes unreachable: the last number is kept, with the time it was read.
        routes.lock().unwrap().insert("/repos/me/app/releases?per_page=100&page=1".into(), b"__STATUS__:503".to_vec());
        let offline = check_all(&apps, &dev, 3_000);
        assert_eq!((offline[0].downloads, offline[0].downloads_at), (Some(57), Some(2_000)), "an old number must not be shown as fresh");

        // Counters switched off: nothing is requested and nothing is shown.
        set_show_downloads(false).unwrap();
        let before = hits();
        let off = check_all(&apps, &dev, 4_000);
        assert_eq!(hits(), before, "the list was requested although counters are off");
        assert_eq!(off[0].downloads, None);
        assert!(Settings::default().show_downloads, "counters are on by default");

        for k in ["HOPPER_API_BASE", "HOPPER_STATUS_URL", "HOPPER_PROBE_ADDRS"] {
            std::env::remove_var(k);
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// Needs saved GitHub data: checks the sum on real releases. HOPPER_REAL_RELEASES_JSON is a file from
    /// `gh api "repos/OWNER/REPO/releases?per_page=100"`; HOPPER_EXPECTED_TOTAL is an independent sum.
    #[test]
    #[ignore]
    fn real_github_numbers_add_up_to_the_independent_total() {
        let path = std::env::var("HOPPER_REAL_RELEASES_JSON").expect("set HOPPER_REAL_RELEASES_JSON");
        let releases: Vec<CountedRelease> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        let total = sum_downloads(&releases);
        println!("releases: {}, counted total: {total}", releases.len());
        if let Ok(expected) = std::env::var("HOPPER_EXPECTED_TOTAL") {
            assert_eq!(total.to_string(), expected);
        }
    }

    // ---------- background picture ----------

    fn fake_png() -> Vec<u8> {
        let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        b.extend_from_slice(b"pretend image data");
        b
    }

    #[test]
    fn a_background_picture_is_checked_by_what_it_really_is_and_copied_safely() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("hopper-bg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("in")).unwrap();
        std::env::set_var("HOPPER_DATA_DIR", root.join("data"));
        let put = |name: &str, bytes: &[u8]| {
            let p = root.join("in").join(name);
            fs::write(&p, bytes).unwrap();
            p
        };

        // By default there is no picture, and the look is sensible.
        let v = settings_view();
        assert_eq!((v.bg_has, v.bg_dim, v.bg_blur), (false, 55, 0));
        assert!(read_background_bytes().is_err());

        // What is inside decides, not the name: a text file called .png is refused, and so is an SVG.
        assert!(set_background_from(&put("fake.png", b"just some words")).unwrap_err().contains("PNG, JPEG, GIF or WebP"));
        assert!(set_background_from(&put("art.svg", b"<svg xmlns='http://www.w3.org/2000/svg'><script>x</script></svg>")).is_err());
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[0; 20]);
        set_background_from(&put("anim.gif", &gif)).unwrap();
        assert_eq!(settings_view().bg_mime.as_deref(), Some("image/gif"));
        assert_eq!(&read_background_bytes().unwrap()[..6], b"GIF89a");
        clear_background().unwrap();
        assert!(set_background_from(&root.join("in")).unwrap_err().contains("not a file"));
        assert!(set_background_from(&root.join("in/missing.png")).is_err());
        assert!(!settings_view().bg_has, "a refused picture must not be saved");

        // Too big is refused with a plain message.
        let mut big = fake_png();
        big.resize((MAX_BACKGROUND_BYTES + 1) as usize, 0);
        let err = set_background_from(&put("huge.png", &big)).unwrap_err();
        assert!(err.contains("under 12 MB"), "{err}");

        // A real PNG is accepted, copied into the launcher's own folder, and read back unchanged.
        let png = fake_png();
        set_background_from(&put("my wallpaper.png", &png)).unwrap();
        let v = settings_view();
        assert_eq!((v.bg_has, v.bg_mime.as_deref()), (true, Some("image/png")));
        assert!(root.join("data/profiles/default/background/background.png").is_file());
        assert_eq!(read_background_bytes().unwrap(), png);
        // The original can now move or vanish: the picture keeps working.
        fs::remove_file(root.join("in/my wallpaper.png")).unwrap();
        assert_eq!(read_background_bytes().unwrap(), png);

        // Choosing another one (a different type) replaces it: only one picture is ever kept.
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpg.extend_from_slice(b"jpeg-ish");
        set_background_from(&put("photo.jpeg", &jpg)).unwrap();
        assert_eq!(settings_view().bg_mime.as_deref(), Some("image/jpeg"));
        assert!(!root.join("data/profiles/default/background/background.png").exists(), "the old picture was left behind");
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0]);
        webp.extend_from_slice(b"WEBPVP8 ");
        set_background_from(&put("pic.webp", &webp)).unwrap();
        assert_eq!(settings_view().bg_mime.as_deref(), Some("image/webp"));
        assert_eq!(fs::read_dir(root.join("data/profiles/default/background")).unwrap().count(), 1);

        // Dim and blur are kept within their limits.
        set_background_look(200, 99).unwrap();
        let v = settings_view();
        assert_eq!((v.bg_dim, v.bg_blur), (90, 20));
        set_background_look(30, 4).unwrap();
        assert_eq!((settings_view().bg_dim, settings_view().bg_blur), (30, 4));

        // A tampered settings file cannot make the launcher read some other file.
        let mut st = load_look();
        st.bg_file = Some("../../etc/passwd".into());
        save_look(&st).unwrap();
        assert!(read_background_bytes().unwrap_err().contains("not valid"));
        assert_eq!(settings_view().bg_mime, None);

        // Removing it clears everything.
        set_background_from(&put("again.png", &png)).unwrap();
        clear_background_files().unwrap();
        assert!(!settings_view().bg_has);
        assert_eq!(fs::read_dir(root.join("data/profiles/default/background")).unwrap().count(), 0);
        assert!(read_background_bytes().is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_versions_from_file_names() {
        assert_eq!(version_from_name("HopCast-release-0.1.14-x86_64.AppImage"), Some("0.1.14".into()));
        assert_eq!(version_from_name("Anti-Social-0.22.0.AppImage"), Some("0.22.0".into()));
        assert_eq!(version_from_name("HopTunes-1.0-x86_64.AppImage"), Some("1.0".into()));
        assert_eq!(version_from_name("HopTunes.AppImage"), None);
        assert_eq!(version_from_name("x86_64"), None);
    }

    #[test]
    #[cfg(unix)]
    fn scan_finds_only_your_apps_and_skips_the_rest() {
        let d = std::env::temp_dir().join(format!("hopper-scan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("Downloads")).unwrap();
        fs::create_dir_all(d.join("launcher/apps/hopcast")).unwrap();
        for f in ["HopCast-release-0.1.14-x86_64.AppImage", "HopCast-debug-0.1.14-x86_64.AppImage", "Hop-Tunes_1.0.AppImage", "random.AppImage", "notes.txt"] {
            script(&d.join("Downloads").join(f), "#!/bin/sh\n", 0o755);
        }
        // The launcher's own copy must never be offered back to the user.
        script(&d.join("launcher/apps/hopcast/HopCast-0.1.15.AppImage"), "#!/bin/sh\n", 0o755);

        let apps = vec![entry("hopcast", "HopCast"), entry("hop-tunes", "HopTunes"), entry("sudo-make-art", "sudo make art")];
        let folders = vec![d.join("Downloads"), d.join("launcher/apps"), d.join("does-not-exist")];
        let found = scan_folders(&apps, &folders, &d.join("launcher"));
        let summary: Vec<_> = found.iter().map(|c| (c.app_id.as_str(), c.version.clone())).collect();
        assert_eq!(summary, vec![("hopcast", Some("0.1.14".into())), ("hop-tunes", Some("1.0".into()))]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn existing_installs_stay_in_place_and_settings_are_respected() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let d = std::env::temp_dir().join(format!("hopper-adopt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("mine")).unwrap();
        std::env::set_var("HOPPER_DATA_DIR", d.join("data"));
        let mark = d.join("mark");
        std::env::set_var("HOPPER_TEST_MARK", &mark);
        let app = entry("hopcast", "HopCast");
        let theirs = d.join("mine/HopCast-release-0.1.14-x86_64.AppImage");
        script(&theirs, "#!/bin/sh\necho ran > \"$HOPPER_TEST_MARK\"\n", 0o755);
        let status = || {
            let l = list_apps_from(vec![app.clone()]);
            (l[0].installed, l[0].adopted, l[0].version.clone(), l[0].path.clone())
        };

        // Bad choices are refused with a clear reason.
        assert!(adopt_entry(&app, &d.join("mine")).unwrap_err().contains("not a file"));
        assert!(adopt_entry(&app, &d.join("mine/missing")).is_err());
        let plain = d.join("mine/plain.AppImage");
        script(&plain, "x", 0o644);
        #[cfg(unix)]
        assert!(adopt_entry(&app, &plain).unwrap_err().contains("runnable"));
        assert_eq!(status().0, false);

        // Adopting records the copy where it is, with its version from the file name.
        adopt_entry(&app, &theirs).unwrap();
        let (installed, adopted, version, path) = status();
        assert!(installed && adopted);
        assert_eq!(version, Some("0.1.14".into()));
        assert_eq!(path, Some(theirs.to_string_lossy().into_owned()));

        // Launching runs the user's own file in place.
        launch_entry(&app).unwrap();
        for _ in 0..50 {
            if mark.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(mark.exists(), "the adopted app never ran");

        // "Keep in place" refuses to replace it with a launcher download; the other choices allow it.
        save_settings(&Settings { existing_mode: "in_place".into(), ..Settings::default() }).unwrap();
        assert!(check_update_allowed("hopcast").is_err());
        save_settings(&Settings { existing_mode: "auto".into(), ..Settings::default() }).unwrap();
        assert!(check_update_allowed("hopcast").is_ok());
        save_settings(&Settings { existing_mode: "manual".into(), ..Settings::default() }).unwrap();
        assert!(check_update_allowed("hopcast").is_ok());
        assert!(!scanning_enabled(&load_settings()), "manual mode must not scan");
        save_settings(&Settings { existing_mode: "in_place".into(), search_folders: false, ..Settings::default() }).unwrap();
        assert!(!scanning_enabled(&load_settings()));
        save_settings(&Settings { existing_mode: "in_place".into(), search_folders: true, ..Settings::default() }).unwrap();
        assert!(scanning_enabled(&load_settings()));

        // Uninstalling an adopted app only forgets it. The file is never touched.
        uninstall_entry(&app).unwrap();
        assert_eq!(status().0, false);
        assert!(theirs.is_file(), "the user's own file was deleted");

        // A copy installed by the launcher itself must be removed before adopting another.
        let managed = d.join("data/apps/hopcast/HopCast-0.1.15.AppImage");
        fs::create_dir_all(managed.parent().unwrap()).unwrap();
        script(&managed, "#!/bin/sh\n", 0o755);
        let mut st = load_state();
        st.insert("hopcast".into(), InstalledApp { tag: "v0.1.15".into(), path: managed, folder: false, adopted: false, package: None, ignored_version: None, build: None });
        save_state(&st).unwrap();
        assert!(adopt_entry(&app, &theirs).unwrap_err().contains("already installed"));

        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn reads_checksum_lines() {
        let h = "a".repeat(64);
        let sums = format!("{h}  other.zip\n{h}  ./dist/App.AppImage\n{} *Star.apk\n", "b".repeat(64));
        assert_eq!(expected_hash(&sums, "App.AppImage"), Some(h));
        assert_eq!(expected_hash(&sums, "Star.apk"), Some("b".repeat(64)));
        assert_eq!(expected_hash(&sums, "missing"), None);
        assert_eq!(expected_hash("nothex  App.AppImage", "App.AppImage"), None);
    }

    #[test]
    fn finds_shallowest_exe() {
        let d = std::env::temp_dir().join(format!("hopper-exe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::write(d.join("a/b/deep.exe"), b"x").unwrap();
        fs::write(d.join("a/App.EXE"), b"x").unwrap();
        assert_eq!(find_exe(&d), Some(d.join("a/App.EXE")));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unzip_extracts_and_refuses_paths_that_escape() {
        let d = std::env::temp_dir().join(format!("hopper-zip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let zip_path = d.join("t.zip");
        {
            let mut w = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("App/Prog.exe", o).unwrap();
            w.write_all(b"exe").unwrap();
            w.start_file("../evil.txt", o).unwrap();
            w.write_all(b"evil").unwrap();
            w.finish().unwrap();
        }
        let out = d.join("out");
        fs::create_dir_all(&out).unwrap();
        unzip(&zip_path, &out).unwrap();
        assert_eq!(find_exe(&out), Some(out.join("App/Prog.exe")));
        assert!(!d.join("evil.txt").exists(), "zip entry escaped the destination");
        fs::remove_dir_all(&d).unwrap();
    }

    /// A tiny local HTTP server whose responses can be swapped while it runs.
    fn serve() -> (u16, Routes) {
        RATE_RESET.store(0, std::sync::atomic::Ordering::SeqCst); // a test never inherits another test's countdown
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let routes: Routes = Arc::new(Mutex::new(HashMap::new()));
        let shared = routes.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let routes = shared.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut if_none_match = None;
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                            break;
                        }
                        if let Some(v) = h.to_lowercase().strip_prefix("if-none-match:") {
                            if_none_match = Some(v.trim().to_string());
                        }
                    }
                    let mut s = stream;
                    if path.contains("/releases?") {
                        LIST_HITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    match routes.lock().unwrap().get(&path) {
                        Some(body) if body.starts_with(b"__LIMIT__:") => {
                            let reset = String::from_utf8_lossy(&body[10..]).trim().to_string();
                            let _ = write!(s, "HTTP/1.1 403 Forbidden\r\nx-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                        Some(body) if body.starts_with(b"__STATUS__:") => {
                            let code = String::from_utf8_lossy(&body[11..]).trim().to_string();
                            let _ = write!(s, "HTTP/1.1 {code} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                        Some(body) => {
                            let etag = format!("\"{}\"", &to_hex(&Sha256::digest(body))[..16]);
                            if if_none_match.as_deref() == Some(etag.to_lowercase().as_str()) {
                                let _ = write!(s, "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nConnection: close\r\n\r\n");
                            } else {
                                if path.ends_with("/releases/latest") {
                                    FULL_RELEASE_ANSWERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                }
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: {etag}\r\nConnection: close\r\n\r\n", body.len());
                                let _ = s.write_all(body);
                            }
                        }
                        None => {
                            let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                });
            }
        });
        (port, routes)
    }

    /// Publishes a fake release `tag` whose AppImage has contents `body` and a checksum line `hash`.
    fn publish(port: u16, routes: &Routes, tag: &str, body: &[u8], hash: &str) {
        let files = ["App-x86_64.AppImage", "App-debug-x86_64.AppImage", "SHA256SUMS", "App-win.zip"];
        let assets: Vec<_> = files
            .iter()
            .map(|f| serde_json::json!({"name": f, "size": 4, "browser_download_url": format!("http://127.0.0.1:{port}/dl/{f}")}))
            .collect();
        let mut r = routes.lock().unwrap();
        r.clear();
        r.insert(
            "/repos/me/app/releases/latest".into(),
            serde_json::to_vec(&serde_json::json!({"tag_name": tag, "assets": assets})).unwrap(),
        );
        r.insert("/dl/App-x86_64.AppImage".into(), body.to_vec());
        r.insert("/dl/SHA256SUMS".into(), format!("{hash}  App-x86_64.AppImage\n").into_bytes());
    }

    fn sha(bytes: &[u8]) -> String {
        to_hex(&Sha256::digest(bytes))
    }

    /// One test drives the whole flow because it sets process-wide environment variables.
    #[test]
    #[cfg(target_os = "linux")]
    fn install_launch_update_uninstall_against_fake_github() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let data = std::env::temp_dir().join(format!("hopper-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        std::env::set_var("HOPPER_DATA_DIR", &data);
        let mark = data.join("mark");
        std::env::set_var("HOPPER_TEST_MARK", &mark);

        let (port, routes) = serve();
        std::env::set_var("HOPPER_API_BASE", format!("http://127.0.0.1:{port}"));
        let app = AppEntry {
            id: "app".into(),
            name: "App".into(),
            tagline: String::new(),
            repo: "me/app".into(),
            accent: None,
            untested_on: vec![],
            archive: None,
            release_tag: None,
            tab: None,
            page: None,
            prerelease: None,
        };
        let status = || {
            let l = list_apps_from(vec![app.clone()]);
            (l[0].installed, l[0].version.clone())
        };

        // v1 is a tiny shell script posing as an AppImage, with a correct checksum.
        let v1: &[u8] = b"#!/bin/sh\necho started > \"$HOPPER_TEST_MARK\"\n";
        publish(port, &routes, "v1", v1, &sha(v1));

        // Only the real build is offered (no debug build, checksum file or Windows zip).
        let rel = latest_release("me/app").unwrap();
        let offered: Vec<_> = builds_for(&rel.assets, "linux", "x86_64").into_iter().map(|b| b.file).collect();
        assert_eq!(offered, vec!["App-x86_64.AppImage"]);

        // Asking again when nothing changed is answered "unchanged" (cheap), and a new release gets a full answer.
        let answers = || FULL_RELEASE_ANSWERS.load(std::sync::atomic::Ordering::SeqCst);
        let before = answers();
        assert_eq!(latest_release("me/app").unwrap().tag_name, "v1");
        assert_eq!(answers(), before, "an unchanged release was downloaded again");

        // Installing a file that is not a build for this device is refused.
        assert!(install_blocking(&app, "App-debug-x86_64.AppImage", None).is_err());
        assert_eq!(status(), (false, None));

        // A good download installs, verifies and becomes launchable.
        let r = install_blocking(&app, "App-x86_64.AppImage", None).unwrap();
        assert_eq!((r.tag.as_str(), r.verified, r.handed_off), ("v1", true, false));
        assert_eq!(status(), (true, Some("v1".into())));

        // The app makes its own settings folder beside the program.
        let settings = data.join("apps/app/App-x86_64.AppImage.home/settings.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(&settings, b"mine").unwrap();

        // Launching starts the app as its own program.
        launch_entry(&app).unwrap();
        for _ in 0..50 {
            if mark.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(mark.exists(), "the launched app never ran");

        // Skipping a release is remembered.
        skip_entry(&app, "v2").unwrap();
        assert_eq!(list_apps_from(vec![app.clone()])[0].ignored_version.as_deref(), Some("v2"));

        // A tampered update is rejected and the working install is left alone.
        publish(port, &routes, "v2", b"#!/bin/sh\necho evil\n", &sha(v1));
        let before = answers();
        assert_eq!(latest_release("me/app").unwrap().tag_name, "v2");
        assert_eq!(answers(), before + 1, "a changed release was not downloaded");
        let err = install_blocking(&app, "App-x86_64.AppImage", None).unwrap_err();
        assert!(err.contains("checksum"), "{err}");
        assert_eq!(status(), (true, Some("v1".into())));

        // A good update replaces the old version and leaves only one file behind.
        let v2: &[u8] = b"#!/bin/sh\nexit 0\n";
        publish(port, &routes, "v2", v2, &sha(v2));
        assert_eq!(install_blocking(&app, "App-x86_64.AppImage", None).unwrap().tag, "v2");
        assert_eq!(status(), (true, Some("v2".into())));
        assert_eq!(list_apps_from(vec![app.clone()])[0].ignored_version, None, "installing should clear a skipped version");
        let left: Vec<_> = fs::read_dir(data.join("apps/app")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "expected the new program and the settings folder, got {left:?}");
        assert_eq!(fs::read_to_string(&settings).unwrap(), "mine", "an update touched the app's settings");

        // Rolling back: every published version is listed (drafts are not), and an older one can be installed.
        {
            let asset = |f: &str| serde_json::json!({"name": f, "size": 4, "browser_download_url": format!("http://127.0.0.1:{port}/dl/{f}")});
            let assets = serde_json::json!([asset("App-x86_64.AppImage"), asset("SHA256SUMS")]);
            let mut r = routes.lock().unwrap();
            r.insert(
                "/repos/me/app/releases?per_page=30".into(),
                serde_json::to_vec(&serde_json::json!([
                    {"tag_name": "v3-draft", "draft": true, "assets": assets},
                    {"tag_name": "v2", "published_at": "2026-02-01T10:00:00Z", "assets": assets},
                    {"tag_name": "v1", "published_at": "2026-01-01T10:00:00Z", "assets": assets},
                    {"tag_name": "v0", "published_at": "2025-12-01T10:00:00Z", "assets": []}
                ])).unwrap(),
            );
            r.insert("/repos/me/app/releases/tags/v1".into(), serde_json::to_vec(&serde_json::json!({"tag_name": "v1", "assets": assets})).unwrap());
            r.insert("/dl/App-x86_64.AppImage".into(), v1.to_vec());
            r.insert("/dl/SHA256SUMS".into(), format!("{}  App-x86_64.AppImage\n", sha(v1)).into_bytes());
        }
        let versions = list_versions_blocking(&app).unwrap();
        assert_eq!(versions.iter().map(|v| v.tag.as_str()).collect::<Vec<_>>(), vec!["v2", "v1"]);
        assert_eq!(versions[1].date.as_deref(), Some("2026-01-01"));
        assert!(install_blocking(&app, "App-x86_64.AppImage", Some("../etc")).is_err(), "a tag must not be able to change the address");
        let back = install_blocking(&app, "App-x86_64.AppImage", Some("v1")).unwrap();
        assert_eq!((back.tag.as_str(), back.verified), ("v1", true));
        assert_eq!(status(), (true, Some("v1".into())));
        assert_eq!(list_apps_from(vec![app.clone()])[0].ignored_version.as_deref(), Some("v2"), "a rollback should not be nagged to update at once");
        assert_eq!(fs::read_to_string(&settings).unwrap(), "mine", "a rollback touched the app's settings");

        // Switching to a different build of the same version (say an AMD AppImage): the app's own settings
        // folder follows the program, the choice is remembered, and the update choice is left alone.
        {
            let asset = |f: &str| serde_json::json!({"name": f, "size": 4, "browser_download_url": format!("http://127.0.0.1:{port}/dl/{f}")});
            let assets = serde_json::json!([asset("App-x86_64.AppImage"), asset("App-amd-x86_64.AppImage"), asset("SHA256SUMS")]);
            let mut r = routes.lock().unwrap();
            r.insert("/repos/me/app/releases/tags/v1".into(), serde_json::to_vec(&serde_json::json!({"tag_name": "v1", "assets": assets})).unwrap());
            r.insert("/dl/App-amd-x86_64.AppImage".into(), v1.to_vec());
            r.insert("/dl/SHA256SUMS".into(), format!("{}  App-x86_64.AppImage\n{}  App-amd-x86_64.AppImage\n", sha(v1), sha(v1)).into_bytes());
        }
        assert_eq!(list_apps_from(vec![app.clone()])[0].build.as_deref(), Some("App-x86_64.AppImage"));
        let amd = install_blocking(&app, "App-amd-x86_64.AppImage", Some("v1")).unwrap();
        assert_eq!((amd.tag.as_str(), amd.verified), ("v1", true));
        let info = list_apps_from(vec![app.clone()]);
        assert_eq!((info[0].build.as_deref(), info[0].ignored_version.as_deref()), (Some("App-amd-x86_64.AppImage"), Some("v2")));
        assert!(data.join("apps/app/App-amd-x86_64.AppImage").is_file());
        assert!(!data.join("apps/app/App-x86_64.AppImage").exists(), "the old build was left behind");
        let moved = data.join("apps/app/App-amd-x86_64.AppImage.home/settings.json");
        assert_eq!(fs::read_to_string(&moved).unwrap(), "mine", "the app's settings did not follow the program");
        assert!(!data.join("apps/app/App-x86_64.AppImage.home").exists());
        let settings = moved; // later steps look for the settings wherever they now live

        // Uninstalling removes the program but keeps the app's own settings.
        uninstall_entry(&app).unwrap();
        assert_eq!(status(), (false, None));
        assert!(!data.join("apps/app/App-x86_64.AppImage").exists());
        assert_eq!(fs::read_to_string(&settings).unwrap(), "mine", "uninstall deleted the app's settings");

        let _ = fs::remove_dir_all(&data);
    }
}
