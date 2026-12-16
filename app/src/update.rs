//! Updates from this fork's GitHub releases (`mjoconr/swarm`), never
//! from upstream. A check that can't reach GitHub changes nothing.
//! Drafts and pre-releases are ignored.
//!
//! The download is checked against `SHA256SUMS` over HTTPS. When
//! `packaging/update/minisign.pub` holds a real public key, the release
//! must also carry `SHA256SUMS.minisig` and that signature must verify.
//! Until then the hash is the check, and the release workflow says so.
//!
//! Installing is quiet. A newer build is downloaded and kept aside, then
//! put in place the next time Swarm starts or quits, and Swarm is opened
//! again. Nothing asks for a click. Settings can turn the whole thing off.
//!
//! A Mac zip's Unix modes are put back, and everything in `Contents/MacOS`
//! is made executable before it can replace the installed app. A stage
//! that still isn't executable, or that fails `codesign --verify`, is
//! left unused. Releases 4.0.5–4.0.8 unpack without the mode and would
//! replace a working app with one Finder will not open, so the zip is
//! published under a name those releases do not look for. The disk image
//! is how they move forward. See `docs/RELEASING.md`.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// This build's version, `major.minor.patch`. A tag build stamps the tag
/// (`SWARM_RELEASE_VERSION`); any other build uses the package version.
pub const FULL_VERSION: &str = env!("SWARM_VERSION");

/// The only repository updates are taken from.
pub const REPO: &str = "mjoconr/swarm";

const LATEST: &str = "https://api.github.com/repos/mjoconr/swarm/releases/latest";
const PUBLIC_KEY: &str = include_str!("../../packaging/update/minisign.pub");
/// A release asset larger than this is refused.
const MAX_BYTES: usize = 200 * 1024 * 1024;

const UPDATES: &str = "updates";

/// Whether updates are installed. On unless turned off.
pub fn enabled(settings: &Path) -> bool {
    swarm_core::settings::get(settings, UPDATES).as_deref() != Some("no")
}

pub fn set_enabled(settings: &Path, on: bool) -> std::io::Result<()> {
    swarm_core::settings::set(settings, UPDATES, if on { "yes" } else { "no" })
}

/// Drops a download that was waiting to be installed.
pub fn discard_pending() {
    let _ = std::fs::remove_file(pending_path());
}

/// `tag` (a release's `v1.2.3`, or `1.2.3`) is newer than `current`.
/// Anything that isn't three numbers isn't newer.
pub fn newer(current: &str, tag: &str) -> bool {
    match (parse_version(current), parse_version(tag)) {
        (Some(a), Some(b)) => b > a,
        _ => false,
    }
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches('v');
    let (numbers, _) = text.split_once('-').unwrap_or((text, ""));
    let mut parts = numbers.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Which file on the release this program replaces itself with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payload {
    MacZip,
    WindowsSetup,
    Linux,
    LinuxHeadless,
}

impl Payload {
    pub fn for_target(os: &str, arch: &str, headless: bool) -> Option<Payload> {
        match (os, arch, headless) {
            ("macos", "aarch64" | "x86_64", _) => Some(Payload::MacZip),
            ("windows", "x86_64", _) => Some(Payload::WindowsSetup),
            ("linux", "x86_64", true) => Some(Payload::LinuxHeadless),
            ("linux", "x86_64", false) => Some(Payload::Linux),
            _ => None,
        }
    }

    pub fn asset(self, arch: &str) -> &'static str {
        match self {
            // Not `Swarm-<arch>-apple-darwin.zip`. Releases 4.0.5–4.0.8
            // look for that name, unpack it as ordinary files (mode 0644)
            // and then replace the installed app. Finder will not open
            // the result. They never see this name, so they keep running.
            // Do not publish the old name again.
            Payload::MacZip if arch == "aarch64" => "Swarm-aarch64-apple-darwin.app.zip",
            Payload::MacZip => "Swarm-x86_64-apple-darwin.app.zip",
            Payload::WindowsSetup => "Swarm-x86_64-windows-setup.exe",
            Payload::Linux => "swarm",
            Payload::LinuxHeadless => "swarm-headless",
        }
    }
}

pub fn this_payload() -> Option<Payload> {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        ""
    };
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else if cfg!(target_arch = "x86_64") { "x86_64" } else { "" };
    let headless = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n == "swarm-headless")).unwrap_or(false);
    Payload::for_target(os, arch, headless)
}

/// A dev build (`target/` in the path) is never replaced.
pub fn installable(exe: &Path) -> bool {
    if std::env::var_os("SWARM_NO_UPDATE").is_some() {
        return false;
    }
    let text = exe.to_string_lossy();
    !text.contains("/target/") && !text.contains("\\target\\")
}

/// Something fetched. Tests hand back bytes; the app uses HTTPS.
pub trait Get {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// HTTPS, with redirects only onto GitHub's own hosts.
pub struct Https;

impl Get for Https {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        let mut url = url.to_string();
        for _ in 0..5 {
            if !allowed_url(&url) {
                return Err("refusing a download that isn't from mjoconr/swarm".into());
            }
            let response = agent
                .get(&url)
                .set("User-Agent", &format!("swarm/{FULL_VERSION} ({REPO})"))
                .set("Accept", "application/vnd.github+json")
                .call()
                .map_err(|e| match e {
                    ureq::Error::Status(code, _) => format!("GitHub answered {code}"),
                    ureq::Error::Transport(_) => "GitHub couldn't be reached".into(),
                })?;
            let status = response.status();
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let location = response.header("location").ok_or_else(|| "GitHub redirected without saying where".to_string())?;
                url = resolve_redirect(&url, location)?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(format!("GitHub answered {status}"));
            }
            let mut bytes = Vec::new();
            response.into_reader().take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if bytes.len() > MAX_BYTES {
                return Err("the download is larger than 200 MB".into());
            }
            return Ok(bytes);
        }
        Err("GitHub redirected too many times".into())
    }
}

/// `url` is this fork's API or a release file, or GitHub's own storage
/// for a release file. Nothing else.
pub fn allowed_url(url: &str) -> bool {
    allowed_url_parts(url)
}

fn allowed_url_parts(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    if rest.contains('@') || rest.chars().any(|c| c.is_control() || c == ' ') {
        return false;
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host.contains(':') {
        return false;
    }
    match host {
        "api.github.com" => path.starts_with("repos/mjoconr/swarm/"),
        "github.com" => path.starts_with("mjoconr/swarm/releases/download/"),
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" | "github-releases.githubusercontent.com" => !path.is_empty(),
        _ => false,
    }
}

fn resolve_redirect(from: &str, location: &str) -> Result<String, String> {
    if location.starts_with("https://") {
        return Ok(location.to_string());
    }
    if let Some(path) = location.strip_prefix('/') {
        let host = from.strip_prefix("https://").and_then(|r| r.split_once('/').map(|(h, _)| h)).ok_or_else(|| "bad redirect".to_string())?;
        return Ok(format!("https://{host}/{path}"));
    }
    Err("GitHub redirected to a relative address".into())
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// A newer release, and the file this program would install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub asset: String,
    pub asset_url: String,
    pub sums_url: String,
    pub signature_url: Option<String>,
}

/// What a check found. Unreachable is not a failure of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    Current,
    Unreachable(String),
    Offer(Offer),
    Unsupported,
}

/// Looks at the latest release. A draft or a pre-release is ignored,
/// as is a version that isn't newer.
pub fn check(get: &impl Get, current: &str, payload: Option<Payload>, arch: &str) -> Check {
    let body = match get.get(LATEST) {
        Ok(body) => body,
        Err(e) => return Check::Unreachable(e),
    };
    let release: Release = match serde_json::from_slice(&body) {
        Ok(release) => release,
        Err(e) => return Check::Unreachable(format!("GitHub's answer wasn't a release: {e}")),
    };
    if release.draft || release.prerelease || !newer(current, &release.tag_name) {
        return Check::Current;
    }
    let Some(payload) = payload else { return Check::Unsupported };
    let name = payload.asset(arch);
    let Some(asset) = release.assets.iter().find(|a| a.name == name) else {
        return Check::Unreachable(format!("the release has no {name}"));
    };
    let Some(sums) = release.assets.iter().find(|a| a.name == "SHA256SUMS") else {
        return Check::Unreachable("the release has no SHA256SUMS".into());
    };
    if !allowed_url(&asset.browser_download_url) || !allowed_url(&sums.browser_download_url) {
        return Check::Unreachable("the release pointed somewhere other than mjoconr/swarm".into());
    }
    let signature = release.assets.iter().find(|a| a.name == "SHA256SUMS.minisig").filter(|a| allowed_url(&a.browser_download_url));
    Check::Offer(Offer {
        version: release.tag_name.trim_start_matches('v').to_string(),
        asset: name.to_string(),
        asset_url: asset.browser_download_url.clone(),
        sums_url: sums.browser_download_url.clone(),
        signature_url: signature.map(|a| a.browser_download_url.clone()),
    })
}

/// The hex hash `sums` gives `name`, if the line is well formed.
pub fn hash_of<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (hash, file) = line.split_once(|c: char| c.is_whitespace())?;
        let file = file.trim().trim_start_matches('*');
        if file == name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash);
        }
    }
    None
}

pub fn sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0xf) as usize] as char);
    }
    out
}

/// Whether the shipped public key can check a signature. A placeholder
/// file cannot, and updates then rely on the hash alone.
pub fn signature_configured() -> bool {
    signing_key(PUBLIC_KEY).is_some()
}

fn signing_key(text: &str) -> Option<minisign_verify::PublicKey> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))?;
    minisign_verify::PublicKey::from_base64(line).ok()
}

/// Checks `signature` (a `.minisig` file) over `message`.
pub fn verify_signature(message: &[u8], signature: &str, public_key: &str) -> Result<(), String> {
    let key = signing_key(public_key).ok_or_else(|| "no update signing key is built in".to_string())?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| format!("the signature couldn't be read: {e}"))?;
    key.verify(message, &signature, false).map_err(|e| format!("the signature doesn't match: {e}"))
}

/// Downloads `offer` and checks it. The bytes are the asset.
pub fn download_verified(get: &impl Get, offer: &Offer) -> Result<Vec<u8>, String> {
    let sums = get.get(&offer.sums_url)?;
    let sums_text = String::from_utf8(sums.clone()).map_err(|_| "SHA256SUMS isn't text".to_string())?;
    let expected = hash_of(&sums_text, &offer.asset).ok_or_else(|| format!("SHA256SUMS has no line for {}", offer.asset))?;
    if signature_configured() {
        let signature = offer.signature_url.as_deref().ok_or_else(|| "the release isn't signed".to_string())?;
        let signature = get.get(signature)?;
        let signature = String::from_utf8(signature).map_err(|_| "the signature isn't text".to_string())?;
        verify_signature(&sums, &signature, PUBLIC_KEY)?;
    }
    let bytes = get.get(&offer.asset_url)?;
    let got = sha256(&bytes);
    if !got.eq_ignore_ascii_case(expected) {
        return Err("the download doesn't match SHA256SUMS".into());
    }
    Ok(bytes)
}

/// A staged update waiting to be installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub version: String,
    pub kind: &'static str,
    pub payload: PathBuf,
}

fn updates_dir() -> PathBuf {
    crate::data_dir().join("updates")
}

fn pending_path() -> PathBuf {
    updates_dir().join("pending")
}

pub fn read_pending(path: &Path) -> Option<Pending> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let version = lines.next()?.trim().to_string();
    let kind = lines.next()?.trim();
    let payload = PathBuf::from(lines.next()?.trim());
    if version.is_empty() || !payload.is_file() && !payload.is_dir() {
        return None;
    }
    let kind = match kind {
        "mac" => "mac",
        "windows" => "windows",
        "linux" => "linux",
        _ => return None,
    };
    Some(Pending { version, kind, payload })
}

fn write_pending(pending: &Pending) -> Result<(), String> {
    let path = pending_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = format!("{}\n{}\n{}\n", pending.version, pending.kind, pending.payload.display());
    std::fs::write(&path, text).map_err(|e| e.to_string())
}

/// Unzips `bytes` into `dest`. Store and deflate only. A name that would
/// leave `dest` is refused. A Unix-made zip's mode is restored, without
/// setuid, setgid or the sticky bit. A symlink is recreated when its
/// target stays inside `dest`, and nothing is written through a link.
pub fn unzip(bytes: &[u8], dest: &Path) -> Result<(), String> {
    let eocd = find_eocd(bytes)?;
    let count = u16_at(bytes, eocd + 10) as usize;
    let cd_size = u32_at(bytes, eocd + 12) as usize;
    let cd_at = u32_at(bytes, eocd + 16) as usize;
    let cd = bytes.get(cd_at..cd_at + cd_size).ok_or_else(|| "the zip's directory is outside the file".to_string())?;
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut at = 0;
    for _ in 0..count {
        if cd.get(at..at + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err("the zip's directory is damaged".into());
        }
        let made_by = u16_at(cd, at + 4);
        let method = u16_at(cd, at + 10);
        let comp_size = u32_at(cd, at + 20) as usize;
        let name_len = u16_at(cd, at + 28) as usize;
        let extra_len = u16_at(cd, at + 30) as usize;
        let comment_len = u16_at(cd, at + 32) as usize;
        let external = u32_at(cd, at + 38);
        let local_at = u32_at(cd, at + 42) as usize;
        let name_bytes = cd.get(at + 46..at + 46 + name_len).ok_or_else(|| "a zip name is outside the file".to_string())?;
        let name = std::str::from_utf8(name_bytes).map_err(|_| "a zip name isn't text".to_string())?;
        at += 46 + name_len + extra_len + comment_len;
        let mode = archived_mode(made_by, external);
        let local = bytes.get(local_at..).ok_or_else(|| "a zip entry is outside the file".to_string())?;
        if local.get(..4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
            return Err("a zip entry is damaged".into());
        }
        let data_at = 30 + u16_at(local, 26) as usize + u16_at(local, 28) as usize;
        let compressed = local.get(data_at..data_at + comp_size).ok_or_else(|| "a zip entry's data is outside the file".to_string())?;
        if name.ends_with('/') {
            if name == "/" {
                continue;
            }
            let out = contained(dest, name.trim_end_matches('/'))?;
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            apply_archived_mode(&out, mode, true)?;
            continue;
        }
        let out = contained(dest, name)?;
        let plain = match method {
            0 => compressed.to_vec(),
            8 => inflate(compressed)?,
            other => return Err(format!("a zip entry uses a compression this program doesn't read ({other})")),
        };
        if mode.is_some_and(is_symlink_mode) {
            let target = std::str::from_utf8(&plain).map_err(|_| "a zip link isn't text".to_string())?;
            write_symlink(dest, &out, target)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        replace_symlink(&out)?;
        std::fs::write(&out, plain).map_err(|e| e.to_string())?;
        apply_archived_mode(&out, mode, false)?;
    }
    Ok(())
}

/// The high half of the external attributes, when the zip was made on
/// Unix (3) or macOS (19). `ditto` records the mode there. Zero means
/// the archive didn't record one.
fn archived_mode(made_by: u16, external: u32) -> Option<u32> {
    match made_by >> 8 {
        3 | 19 => {
            let mode = external >> 16;
            (mode != 0).then_some(mode)
        }
        _ => None,
    }
}

fn is_symlink_mode(mode: u32) -> bool {
    mode & 0o170000 == 0o120000
}

fn contained(root: &Path, name: &str) -> Result<PathBuf, String> {
    let Some(out) = safe_join(root, name) else {
        return Err("the zip contains a path that leaves its folder".into());
    };
    if path_writes_through_link(root, &out) {
        return Err("the zip writes through a link".into());
    }
    Ok(out)
}

/// An ancestor of `path` inside `root` is a symlink. Writing there would
/// follow the link and could land outside `root`.
fn path_writes_through_link(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else { return true };
    let mut cur = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        cur.push(part);
        if std::fs::symlink_metadata(&cur).map(|meta| meta.file_type().is_symlink()).unwrap_or(false) {
            return true;
        }
    }
    false
}

fn replace_symlink(path: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(path).map(|meta| meta.file_type().is_symlink()).unwrap_or(false) {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `directory` keeps the owner able to write, so later entries can land.
fn apply_archived_mode(path: &Path, mode: Option<u32>, directory: bool) -> Result<(), String> {
    let Some(mode) = mode else { return Ok(()) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perm = mode & 0o777;
        if directory {
            perm |= 0o700;
        }
        let mut perms = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?.permissions();
        perms.set_mode(perm);
        std::fs::set_permissions(path, perms).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode, directory);
    }
    Ok(())
}

fn write_symlink(root: &Path, path: &Path, target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("a zip link is empty".into());
    }
    if !symlink_stays_inside(root, path, target) {
        return Err("the zip contains a link that leaves its folder".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    replace_symlink(path)?;
    if path.is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| e.to_string())?;
    } else if path.exists() {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, path).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = target;
        Err("this system can't recreate a link from the zip".into())
    }
}

/// `target` resolved from `link`'s directory stays inside `root`.
fn symlink_stays_inside(root: &Path, link: &Path, target: &str) -> bool {
    if target.contains('\0') {
        return false;
    }
    let target_path = Path::new(target);
    if target_path.is_absolute() {
        return false;
    }
    let Some(parent) = link.parent() else { return false };
    let mut out = parent.to_path_buf();
    for part in target_path.components() {
        match part {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    out.starts_with(root)
}

fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::read::DeflateDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).map_err(|e| format!("a zip entry couldn't be unpacked: {e}"))?;
    Ok(out)
}

fn find_eocd(bytes: &[u8]) -> Result<usize, String> {
    let start = bytes.len().saturating_sub(22 + 65535);
    let mut at = bytes.len().saturating_sub(22);
    loop {
        if bytes.get(at..at + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
            return Ok(at);
        }
        if at == start {
            break;
        }
        at -= 1;
    }
    Err("that isn't a zip".into())
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes.get(at..at + 2).unwrap_or(&[0, 0]).try_into().unwrap_or([0, 0]))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes.get(at..at + 4).unwrap_or(&[0, 0, 0, 0]).try_into().unwrap_or([0, 0, 0, 0]))
}

fn safe_join(root: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let mut out = root.to_path_buf();
    for part in Path::new(name).components() {
        match part {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// The `.app` this program is running from, if it is one.
pub fn app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()? != "app" {
        return None;
    }
    Some(app.to_path_buf())
}

/// Every ordinary file in `Contents/MacOS` has to be executable. The zip
/// records the bit, and this still sets it: a 0644 `swarm` is the failure
/// where Finder says the app can't be opened. `chmod` does not change the
/// code signature.
fn ensure_macos_executables(app: &Path) -> Result<(), String> {
    let macos = app.join("Contents").join("MacOS");
    let main = macos.join("swarm");
    let main_meta = std::fs::symlink_metadata(&main).map_err(|_| "the zip has no Swarm.app".to_string())?;
    if !main_meta.is_file() && !main_meta.file_type().is_symlink() {
        return Err("the zip has no Swarm.app".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let entries = std::fs::read_dir(&macos).map_err(|e| e.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if !meta.is_file() {
                continue;
            }
            let mode = meta.permissions().mode();
            if mode & 0o111 != 0o111 {
                let mut perms = meta.permissions();
                perms.set_mode(mode | 0o755);
                std::fs::set_permissions(&path, perms).map_err(|e| format!("couldn't mark {} executable: {e}", path.display()))?;
            }
        }
        let followed = std::fs::metadata(&main).map_err(|e| e.to_string())?;
        if followed.permissions().mode() & 0o111 == 0 {
            let mut perms = followed.permissions();
            perms.set_mode(followed.permissions().mode() | 0o755);
            std::fs::set_permissions(&main, perms).map_err(|e| format!("couldn't mark {} executable: {e}", main.display()))?;
        }
        let mode = std::fs::metadata(&main).map_err(|e| e.to_string())?.permissions().mode();
        if mode & 0o111 == 0 {
            return Err("Contents/MacOS/swarm is not executable".into());
        }
    }
    Ok(())
}

/// Fit to replace the installed app: the main binary is executable, and
/// on a Mac `codesign --verify` accepts the bundle. Failure leaves the
/// installed app where it is.
fn verify_staged_app(app: &Path) -> Result<(), String> {
    ensure_macos_executables(app)?;
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(app)
            .status()
            .map_err(|e| format!("couldn't check the signature: {e}"))?;
        if !status.success() {
            return Err("the staged app failed its signature check".into());
        }
    }
    Ok(())
}

/// Checks, and if there's a newer signed-or-hashed release, keeps it
/// aside. `Ok(None)` is current, or GitHub couldn't be reached. `Ok(Some)`
/// is a line to show. A download that doesn't check is `Err`.
/// `stage` against GitHub.
pub fn stage_default() -> Result<Option<String>, String> {
    stage(&Https)
}

pub fn stage(get: &impl Get) -> Result<Option<String>, String> {
    let settings = crate::paths().settings();
    if !enabled(&settings) {
        return Ok(None);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if !installable(&exe) {
        return Ok(None);
    }
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" };
    match check(get, FULL_VERSION, this_payload(), arch) {
        Check::Current | Check::Unsupported => Ok(None),
        Check::Unreachable(why) => {
            eprintln!("update: {why}");
            Ok(None)
        }
        Check::Offer(offer) => {
            let bytes = download_verified(get, &offer)?;
            let dir = updates_dir().join(&offer.version);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let (kind, payload) = match this_payload() {
                Some(Payload::MacZip) => {
                    if let Err(why) = unzip(&bytes, &dir) {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(why);
                    }
                    let app = dir.join("Swarm.app");
                    if let Err(why) = verify_staged_app(&app) {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(why);
                    }
                    ("mac", app)
                }
                Some(Payload::WindowsSetup) => {
                    // A Windows program has no Unix execute bit. The installer is started by path.
                    let setup = dir.join("Swarm-x86_64-windows-setup.exe");
                    std::fs::write(&setup, &bytes).map_err(|e| e.to_string())?;
                    ("windows", setup)
                }
                Some(Payload::Linux | Payload::LinuxHeadless) => {
                    let name = this_payload().unwrap().asset(arch);
                    let bin = dir.join(name);
                    std::fs::write(&bin, &bytes).map_err(|e| e.to_string())?;
                    // Written as an ordinary file, so the mode is set here.
                    // The install helper also runs `chmod 755`, which is why
                    // a Linux install of 4.0.5–4.0.8 still updates.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("couldn't mark the update executable: {e}"))?;
                        if std::fs::metadata(&bin).map(|meta| meta.permissions().mode() & 0o111 == 0).unwrap_or(true) {
                            return Err("the staged program is not executable".into());
                        }
                    }
                    ("linux", bin)
                }
                None => return Ok(None),
            };
            write_pending(&Pending { version: offer.version.clone(), kind, payload })?;
            Ok(Some(format!("Swarm {} is downloaded. It will install itself the next time it starts, with nothing to click.", offer.version)))
        }
    }
}

/// Called when the program starts, and when it quits. If a staged update
/// is newer than this build, a helper waits for this process to end,
/// installs it, and opens Swarm again. This process then exits.
pub fn install_staged_and_relaunch() {
    if std::env::var_os("SWARM_NO_UPDATE").is_some() {
        return;
    }
    let settings = crate::paths().settings();
    if !enabled(&settings) {
        let _ = std::fs::remove_file(pending_path());
        return;
    }
    let Some(pending) = read_pending(&pending_path()) else { return };
    if !newer(FULL_VERSION, &pending.version) {
        let _ = std::fs::remove_file(pending_path());
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    if !installable(&exe) {
        return;
    }
    if pending.kind == "mac" {
        if let Err(why) = verify_staged_app(&pending.payload) {
            eprintln!("update: not installing: {why}");
            let _ = std::fs::remove_file(pending_path());
            return;
        }
    }
    if spawn_helper(&pending, &exe, std::process::id()).is_ok() {
        std::process::exit(0);
    }
}

fn spawn_helper(pending: &Pending, exe: &Path, pid: u32) -> Result<(), String> {
    let script = helper_script(pending, exe, pid, &pending_path())?;
    let path = updates_dir().join(if cfg!(windows) { "install-update.ps1" } else { "install-update.sh" });
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, &script).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
    }
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("powershell");
        command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&path);
        command
    } else {
        let mut command = std::process::Command::new("/bin/sh");
        command.arg(&path);
        command
    };
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    command.spawn().map_err(|e| format!("couldn't start the installer: {e}"))?;
    Ok(())
}

/// The helper's script. It waits until `pid` has exited, then installs.
pub fn helper_script(pending: &Pending, exe: &Path, pid: u32, marker: &Path) -> Result<String, String> {
    match pending.kind {
        "mac" => {
            let bundle = app_bundle(exe).ok_or_else(|| "this isn't a Swarm.app, so it can't replace itself".to_string())?;
            // Check the stage before moving the installed app aside. A
            // missing execute bit or a bad signature reopens the app that
            // is already there and drops the marker, so the next launch
            // is not an install loop. chmod does not touch the signature.
            Ok(format!(
                "#!/bin/sh\nset -eu\npid={pid}\nstaged={}\nbundle={}\nmarker={}\nwhile kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\nrefuse() {{ rm -f \"$marker\"; /usr/bin/open \"$bundle\" || true; exit 1; }}\nif [ ! -x \"$staged/Contents/MacOS/swarm\" ]; then refuse; fi\nchmod +x \"$staged/Contents/MacOS/\"* || refuse\n/usr/bin/codesign --verify --deep --strict \"$staged\" || refuse\nold=\"$bundle.previous\"\nrm -rf \"$old\"\nif [ -d \"$bundle\" ]; then mv \"$bundle\" \"$old\"; fi\nif /usr/bin/ditto \"$staged\" \"$bundle\" && /usr/bin/codesign --verify --deep --strict \"$bundle\" && [ -x \"$bundle/Contents/MacOS/swarm\" ]; then\n  rm -rf \"$old\"\n  rm -f \"$marker\"\n  /usr/bin/open \"$bundle\"\nelse\n  rm -rf \"$bundle\"\n  if [ -d \"$old\" ]; then mv \"$old\" \"$bundle\"; fi\n  refuse\nfi\n",
                shell(&pending.payload),
                shell(&bundle),
                shell(marker),
            ))
        }
        "windows" => {
            let per_user = !exe.to_string_lossy().to_ascii_lowercase().contains("program files");
            let current_user = if per_user { "\n$args += '/CURRENTUSER'" } else { "" };
            Ok(format!(
                "$parent = {pid}\n$setup = {}\n$exe = {}\n$marker = {}\nwhile (Get-Process -Id $parent -ErrorAction SilentlyContinue) {{ Start-Sleep -Milliseconds 200 }}\n$args = @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CLOSEAPPLICATIONS'){current_user}\n$proc = Start-Process -FilePath $setup -ArgumentList $args -Wait -PassThru\nif ($proc.ExitCode -eq 0) {{ Remove-Item -Force $marker -ErrorAction SilentlyContinue }}\nif (Test-Path $exe) {{ Start-Process $exe }}\n",
                ps(&pending.payload),
                ps(exe),
                ps(marker),
            ))
        }
        "linux" => Ok(format!(
            "#!/bin/sh\nset -eu\npid={pid}\nsrc={}\ndst={}\nmarker={}\nwhile kill -0 \"$pid\" 2>/dev/null; do sleep 0.2; done\ncp \"$src\" \"$dst\"\nchmod 755 \"$dst\"\nrm -f \"$marker\"\ncase $(basename \"$dst\") in swarm-headless) ;; *) \"$dst\" >/dev/null 2>&1 & ;; esac\n",
            shell(&pending.payload),
            shell(exe),
            shell(marker),
        )),
        _ => Err("the staged update isn't for this system".into()),
    }
}

fn shell(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn ps(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// `swarm update`. With `check_only`, says whether a newer release
/// exists and doesn't download it.
pub fn run_cli(check_only: bool) -> Result<(), String> {
    let arch = if cfg!(target_arch = "aarch64") { "aarch64" } else { "x86_64" };
    let payload = this_payload();
    match check(&Https, FULL_VERSION, payload, arch) {
        Check::Unreachable(why) => Err(why),
        Check::Unsupported => Err("there's no published build for this computer".into()),
        Check::Current => {
            println!("Swarm {FULL_VERSION} is the newest published release");
            Ok(())
        }
        Check::Offer(offer) if check_only => {
            println!("Swarm {} is published (this is {FULL_VERSION})", offer.version);
            Ok(())
        }
        Check::Offer(_) => match stage(&Https)? {
            Some(text) => {
                println!("{text}");
                let headless = matches!(payload, Some(Payload::LinuxHeadless));
                if headless {
                    println!("Restart Swarm to use it. A service is `systemctl restart swarm`, or the name it was given.");
                    Ok(())
                } else {
                    install_staged_and_relaunch();
                    println!("Couldn't switch to it from here. It will install the next time Swarm starts.");
                    Ok(())
                }
            }
            None => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapGet(HashMap<String, Result<Vec<u8>, String>>);

    impl Get for MapGet {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.0.get(url).cloned().unwrap_or_else(|| Err("no such url".into()))
        }
    }

    fn release_json(tag: &str, draft: bool, prerelease: bool, assets: &[(&str, &str)]) -> Vec<u8> {
        let assets: Vec<String> = assets.iter().map(|(name, url)| format!(r#"{{"name":"{name}","browser_download_url":"{url}"}}"#)).collect();
        format!(r#"{{"tag_name":"{tag}","draft":{draft},"prerelease":{prerelease},"assets":[{}]}}"#, assets.join(",")).into_bytes()
    }

    #[test]
    fn only_a_newer_stable_release_of_this_fork_is_offered() {
        let sums = "https://github.com/mjoconr/swarm/releases/download/v4.0.5/SHA256SUMS";
        let zip = "https://github.com/mjoconr/swarm/releases/download/v4.0.5/Swarm-aarch64-apple-darwin.app.zip";
        let body = release_json("v4.0.5", false, false, &[("SHA256SUMS", sums), ("Swarm-aarch64-apple-darwin.app.zip", zip)]);
        let get = MapGet(HashMap::from([(LATEST.to_string(), Ok(body))]));
        match check(&get, "4.0.4", Some(Payload::MacZip), "aarch64") {
            Check::Offer(offer) => {
                assert_eq!(offer.version, "4.0.5");
                assert_eq!(offer.asset, "Swarm-aarch64-apple-darwin.app.zip");
            }
            other => panic!("expected an offer, got {other:?}"),
        }
        assert!(matches!(check(&get, "4.0.5", Some(Payload::MacZip), "aarch64"), Check::Current));
        assert!(matches!(check(&get, "4.0.6", Some(Payload::MacZip), "aarch64"), Check::Current));
        let pre = release_json("v9.0.0", false, true, &[("SHA256SUMS", sums), ("Swarm-aarch64-apple-darwin.app.zip", zip)]);
        let get = MapGet(HashMap::from([(LATEST.to_string(), Ok(pre))]));
        assert!(matches!(check(&get, "4.0.4", Some(Payload::MacZip), "aarch64"), Check::Current), "a pre-release is ignored");
        let draft = release_json("v9.0.0", true, false, &[("SHA256SUMS", sums), ("Swarm-aarch64-apple-darwin.app.zip", zip)]);
        let get = MapGet(HashMap::from([(LATEST.to_string(), Ok(draft))]));
        assert!(matches!(check(&get, "4.0.4", Some(Payload::MacZip), "aarch64"), Check::Current));
        let elsewhere = release_json("v9.0.0", false, false, &[("SHA256SUMS", "https://evil.example/SHA256SUMS"), ("Swarm-aarch64-apple-darwin.app.zip", zip)]);
        let get = MapGet(HashMap::from([(LATEST.to_string(), Ok(elsewhere))]));
        assert!(matches!(check(&get, "4.0.4", Some(Payload::MacZip), "aarch64"), Check::Unreachable(_)));
        let get = MapGet(HashMap::from([(LATEST.to_string(), Err("GitHub couldn't be reached".into()))]));
        assert!(matches!(check(&get, "4.0.4", Some(Payload::MacZip), "aarch64"), Check::Unreachable(_)));
    }

    #[test]
    fn the_hash_line_is_read_and_a_bad_download_is_refused() {
        let sums = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Swarm-x86_64-apple-darwin.zip\n";
        assert_eq!(hash_of(sums, "Swarm-x86_64-apple-darwin.zip").unwrap().len(), 64);
        assert!(hash_of(sums, "other").is_none());
        let bytes = b"hello";
        let hash = sha256(bytes);
        let sums = format!("{hash}  swarm\n");
        assert_eq!(hash_of(&sums, "swarm"), Some(hash.as_str()));
        let offer = Offer {
            version: "4.0.5".into(),
            asset: "swarm".into(),
            asset_url: "https://github.com/mjoconr/swarm/releases/download/v4.0.5/swarm".into(),
            sums_url: "https://github.com/mjoconr/swarm/releases/download/v4.0.5/SHA256SUMS".into(),
            signature_url: None,
        };
        let good = MapGet(HashMap::from([(offer.sums_url.clone(), Ok(sums.clone().into_bytes())), (offer.asset_url.clone(), Ok(b"hello".to_vec()))]));
        if !signature_configured() {
            assert_eq!(download_verified(&good, &offer).unwrap(), b"hello");
        }
        let bad = MapGet(HashMap::from([(offer.sums_url.clone(), Ok(sums.into_bytes())), (offer.asset_url.clone(), Ok(b"tampered".to_vec()))]));
        if !signature_configured() {
            let err = match download_verified(&bad, &offer) {
                Err(err) => err,
                Ok(_) => panic!("a download that doesn't match the hash must be refused"),
            };
            assert!(err.contains("doesn't match"));
        }
    }

    #[test]
    fn a_minisign_signature_over_the_hash_list_is_checked() {
        let message = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  swarm\n";
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let signature = minisign::sign(Some(&pk), &sk, std::io::Cursor::new(message), None, None).unwrap();
        let public_key = pk.to_box().unwrap().into_string();
        verify_signature(message, &signature.to_string(), &public_key).unwrap();
        let err = match verify_signature(b"not the file", &signature.to_string(), &public_key) {
            Err(err) => err,
            Ok(()) => panic!("a different file must not verify"),
        };
        assert!(err.contains("doesn't match"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_zip_keeps_the_executable_bit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("swarm-unzip-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = zip_stored(&[
            ("plain", b"data", false, 0),
            ("Swarm.app/Contents/MacOS/", b"", false, 0o040755),
            ("Swarm.app/Contents/MacOS/swarm", b"bin", false, 0o100755),
            ("Swarm.app/Contents/MacOS/helper", b"extra", false, 0o100644),
            ("Swarm.app/Contents/MacOS/setuid", b"no", false, 0o104755),
            ("Swarm.app/Contents/Resources/link", b"../MacOS/swarm", false, 0o120755),
        ]);
        unzip(&bytes, &dir).unwrap();
        let mode = |name: &str| std::fs::metadata(dir.join(name)).unwrap().permissions().mode();
        assert_eq!(mode("plain") & 0o111, 0, "a zip with no Unix mode must not become executable");
        assert_eq!(mode("Swarm.app/Contents/MacOS/swarm") & 0o777, 0o755);
        assert_eq!(mode("Swarm.app/Contents/MacOS/helper") & 0o777, 0o644);
        assert_eq!(mode("Swarm.app/Contents/MacOS/setuid") & 0o7777, 0o755, "setuid from a download is not kept");
        let link = dir.join("Swarm.app/Contents/Resources/link");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), PathBuf::from("../MacOS/swarm"));
        ensure_macos_executables(&dir.join("Swarm.app")).unwrap();
        assert_eq!(mode("Swarm.app/Contents/MacOS/helper") & 0o777, 0o755, "Contents/MacOS is made executable");
        assert_eq!(mode("Swarm.app/Contents/MacOS/swarm") & 0o777, 0o755);
        let elsewhere = zip_stored(&[("escape", b"../swarm-unzip-escaped", false, 0o120777)]);
        let err = unzip(&elsewhere, &dir).unwrap_err();
        assert!(err.contains("leaves its folder"), "{err}");
        assert!(!dir.join("escape").exists());
        assert!(!std::env::temp_dir().join("swarm-unzip-escaped").exists());
        let through = zip_stored(&[("Swarm.app/link", b"Contents", false, 0o120777), ("Swarm.app/link/pwned", b"no", false, 0o100644)]);
        let err = unzip(&through, &dir).unwrap_err();
        assert!(err.contains("writes through a link"), "{err}");
        assert!(!dir.join("Swarm.app/Contents/pwned").exists());
        let empty = dir.join("empty.app");
        std::fs::create_dir_all(empty.join("Contents/MacOS")).unwrap();
        assert!(ensure_macos_executables(&empty).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_zip_cannot_write_outside_its_folder() {
        let dir = std::env::temp_dir().join(format!("swarm-unzip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = zip_stored(&[("Swarm.app/Contents/MacOS/swarm", b"bin", false, 0), ("../outside", b"nope", false, 0)]);
        let err = unzip(&bytes, &dir).unwrap_err();
        assert!(err.contains("leaves its folder"), "{err}");
        assert!(!dir.join("outside").exists());
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write;
        encoder.write_all(b"hello app").unwrap();
        let compressed = encoder.finish().unwrap();
        let bytes = zip_stored(&[("Swarm.app/Contents/MacOS/swarm", compressed.as_slice(), true, 0)]);
        unzip(&bytes, &dir).unwrap();
        assert_eq!(std::fs::read(dir.join("Swarm.app/Contents/MacOS/swarm")).unwrap(), b"hello app");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A zip of stored or deflated files, including a name this program
    /// must refuse. `mode` is a Unix `st_mode` (0 leaves the external
    /// attributes unset, as a non-Unix zip does). Enough of the format
    /// for the unpacker, not a general one.
    fn zip_stored(files: &[(&str, &[u8], bool, u32)]) -> Vec<u8> {
        let mut local = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate, mode) in files {
            let offset = local.len() as u32;
            let method: u16 = if *deflate { 8 } else { 0 };
            let name_bytes = name.as_bytes();
            let made_by: u16 = if *mode == 0 { 20 } else { (3 << 8) | 21 };
            let external = *mode << 16;
            local.extend_from_slice(&0x04034b50u32.to_le_bytes());
            local.extend_from_slice(&20u16.to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(&method.to_le_bytes());
            local.extend_from_slice(&[0u8; 4]);
            local.extend_from_slice(&0u32.to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(data.len() as u32).to_le_bytes());
            local.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            local.extend_from_slice(&0u16.to_le_bytes());
            local.extend_from_slice(name_bytes);
            local.extend_from_slice(data);
            central.extend_from_slice(&0x02014b50u32.to_le_bytes());
            central.extend_from_slice(&made_by.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0u8; 4]);
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&external.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let mut out = local;
        let cd_at = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x06054b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_at.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn download_urls_stay_on_this_forks_hosts() {
        assert!(allowed_url("https://api.github.com/repos/mjoconr/swarm/releases/latest"));
        assert!(allowed_url("https://github.com/mjoconr/swarm/releases/download/v4.0.5/SHA256SUMS"));
        assert!(allowed_url("https://objects.githubusercontent.com/abc"));
        assert!(allowed_url("https://release-assets.githubusercontent.com/abc"));
        assert!(!allowed_url("https://github.com/CWNE88/swarm/releases/download/v4.0.5/swarm"));
        assert!(!allowed_url("https://evil.example/swarm"));
        assert!(!allowed_url("http://github.com/mjoconr/swarm/releases/download/v4.0.5/swarm"));
        assert!(!allowed_url("https://user@github.com/mjoconr/swarm/releases/download/v1/swarm"));
    }

    #[test]
    fn the_helper_waits_and_checks_the_new_app() {
        let pending = Pending { version: "4.0.5".into(), kind: "mac", payload: PathBuf::from("/tmp/stage/Swarm.app") };
        let exe = Path::new("/Applications/Swarm.app/Contents/MacOS/swarm");
        let script = helper_script(&pending, exe, 42, Path::new("/var/lib/swarm/updates/pending")).unwrap();
        assert!(script.contains("while kill -0"));
        assert!(script.contains("[ ! -x \"$staged/Contents/MacOS/swarm\" ]"));
        assert!(script.contains("chmod +x \"$staged/Contents/MacOS/\"*"));
        assert!(script.contains("/usr/bin/ditto"));
        assert!(script.contains("codesign --verify --deep --strict \"$staged\""));
        assert!(script.contains("[ -x \"$bundle/Contents/MacOS/swarm\" ]"));
        assert!(script.contains("/Applications/Swarm.app"));
        let linux = Pending { version: "4.0.5".into(), kind: "linux", payload: PathBuf::from("/tmp/swarm.new") };
        let script = helper_script(&linux, Path::new("/usr/local/bin/swarm-headless"), 7, Path::new("/tmp/pending")).unwrap();
        assert!(script.contains("swarm-headless"));
        assert!(script.contains("cp "));
        assert!(script.contains("chmod 755"));
        let windows = Pending { version: "4.0.5".into(), kind: "windows", payload: PathBuf::from(r"C:\Users\a\setup.exe") };
        let script = helper_script(&windows, Path::new(r"C:\Program Files\Swarm\swarm.exe"), 9, Path::new(r"C:\pending")).unwrap();
        assert!(script.contains("/VERYSILENT"));
        assert!(script.contains("/SUPPRESSMSGBOXES"));
        assert!(!script.contains("/CURRENTUSER"), "Program Files keeps the admin install");
        let script = helper_script(&windows, Path::new(r"C:\Users\a\AppData\Local\Programs\Swarm\swarm.exe"), 9, Path::new(r"C:\pending")).unwrap();
        assert!(script.contains("/CURRENTUSER"));
        assert_eq!(Payload::for_target("macos", "aarch64", false).unwrap().asset("aarch64"), "Swarm-aarch64-apple-darwin.app.zip");
        assert_eq!(Payload::for_target("macos", "x86_64", false).unwrap().asset("x86_64"), "Swarm-x86_64-apple-darwin.app.zip");
        assert_ne!(Payload::MacZip.asset("x86_64"), "Swarm-x86_64-apple-darwin.zip");
        assert_eq!(Payload::for_target("linux", "x86_64", true).unwrap().asset("x86_64"), "swarm-headless");
        assert!(Payload::for_target("linux", "aarch64", false).is_none());
        assert!(newer("4.0.4", "v4.0.5"));
        assert!(!newer("4.0.5", "v4.0.5-rc.1"));
        assert!(!installable(Path::new("/src/target/release/swarm")));
    }

    #[test]
    fn updates_are_on_unless_turned_off() {
        let dir = std::env::temp_dir().join(format!("swarm-updates-flag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        swarm_core::store::open_vault(&dir, &swarm_core::store::Keys { seal: [3; 32].into(), names: [4; 32].into() });
        let path = dir.join("settings");
        assert!(enabled(&path));
        set_enabled(&path, false).unwrap();
        assert!(!enabled(&path));
        set_enabled(&path, true).unwrap();
        assert!(enabled(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
