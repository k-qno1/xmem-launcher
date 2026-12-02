//! Launcher self updates. Release metadata follows the GitHub Releases API and the signing format used by
//! Longshot Launcher (`src/update/releases.rs`). Where the AppImage lives and moves: `files`.
pub mod files;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use p256::pkcs8::DecodePublicKey;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::events::{Event, EventSink, Outcome};
use crate::jobs::{CancelToken, JobId};
use crate::prefs::Channel;

/// Set when the release repository is created.
pub const RELEASES_REPO: &str = "k-qno1/xmem-launcher";
const RELEASE_KEYS: &str = include_str!("../../assets/keys/release_keys.json");
const USER_AGENT: &str = "xmem-launcher";
const MAX_ASSET: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub channel: Channel,
    /// Markdown release notes.
    pub notes: String,
    pub appimage_url: String,
    pub sums_url: String,
    pub signature_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ListedRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub fn parse_tag(tag: &str, channel: Channel) -> Option<(u64, u64, u64)> {
    fn digits(s: &str) -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    }
    match channel {
        Channel::Stable => {
            let mut p = tag.strip_prefix('v')?.split('.');
            let parts = [p.next()?, p.next()?, p.next()?];
            if parts
                .iter()
                .any(|part| part.len() > 1 && part.starts_with('0'))
            {
                return None;
            }
            let v = (digits(parts[0])?, digits(parts[1])?, digits(parts[2])?);
            p.next().is_none().then_some(v)
        }
        Channel::Nightly => {
            let (count, hash) = tag.strip_prefix("nightly-")?.split_once('-')?;
            (hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some((
                digits(count)?,
                0,
                0,
            ))
        }
    }
}

fn release_order(r: &Release) -> Option<(u64, u64, u64)> {
    parse_tag(&r.tag, r.channel)
}

/// The newest release on `channel` newer than this launcher, if any. `cache` is the running launcher's cache folder
/// (portable, installed, or the first run's throwaway one).
pub fn check(channel: Channel, cache: &Path) -> Result<Option<Release>> {
    check_at(
        channel,
        cache,
        &format!("https://api.github.com/repos/{RELEASES_REPO}/releases"),
    )
}

fn check_at(channel: Channel, cache_root: &Path, api_url: &str) -> Result<Option<Release>> {
    fs::create_dir_all(cache_root).context("create launcher update cache")?;
    let cache = cache_root.join("launcher-releases.json");
    let etag_path = cache_root.join("launcher-releases.etag");
    let cached = fs::read(&cache).ok();
    let agent = agent();
    let separator = if api_url.contains('?') { '&' } else { '?' };
    let mut request = agent
        .get(&format!("{api_url}{separator}per_page=100"))
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/vnd.github+json");
    if let Some(etag) = fs::read_to_string(&etag_path)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        request = request.set("If-None-Match", &etag);
    }
    let bytes = match request.call() {
        // ureq hands back every status below 400 as a response: Not Modified means the cached list is current.
        Ok(response) if response.status() == 304 => {
            cached.context("GitHub returned 304 without a cached release list")?
        }
        Ok(response) => {
            let etag = response.header("ETag").map(str::to_owned);
            let mut body = Vec::new();
            response
                .into_reader()
                .take(16 << 20)
                .read_to_end(&mut body)?;
            parse_listing(&body)?;
            crate::fsx::write_atomic(&cache, &body)?;
            if let Some(etag) = etag {
                crate::fsx::write_atomic(&etag_path, etag.as_bytes())?;
            }
            body
        }
        Err(e) => return Err(e).context("request launcher releases"),
    };
    Ok(select_release(
        parse_listing(&bytes)?,
        channel,
        current_build_version(channel),
    ))
}

fn select_release(
    listed: Vec<ListedRelease>,
    channel: Channel,
    current: Option<(u64, u64, u64)>,
) -> Option<Release> {
    listed
        .into_iter()
        .filter_map(|item| release_from_listing(item, channel))
        .max_by_key(release_order)
        .filter(|release| {
            release_order(release)
                .is_some_and(|version| current.is_none_or(|installed| version > installed))
        })
}

fn parse_listing(body: &[u8]) -> Result<Vec<ListedRelease>> {
    serde_json::from_slice(body).context("parse GitHub release list")
}

fn release_from_listing(listed: ListedRelease, channel: Channel) -> Option<Release> {
    if listed.draft || listed.prerelease || parse_tag(&listed.tag_name, channel).is_none() {
        return None;
    }
    let image_name = format!("xmem-launcher-{}-x86_64.AppImage", listed.tag_name);
    let url = |name: &str| {
        listed
            .assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.browser_download_url.clone())
    };
    Some(Release {
        tag: listed.tag_name,
        channel,
        notes: if listed.body.as_deref().unwrap_or_default().is_empty() {
            listed.name
        } else {
            listed.body.unwrap_or_default()
        },
        appimage_url: url(&image_name)?,
        sums_url: url("SHA256SUMS")?,
        signature_url: url("SHA256SUMS.sig")?,
    })
}

fn current_build_version(channel: Channel) -> Option<(u64, u64, u64)> {
    match channel {
        Channel::Stable => parse_tag(&format!("v{}", env!("CARGO_PKG_VERSION")), Channel::Stable),
        // Release builds bake their current nightly count with `XMEM_LAUNCHER_NIGHTLY`.
        // A development build has no count and is treated as older than any nightly release.
        Channel::Nightly => option_env!("XMEM_LAUNCHER_NIGHTLY")
            .and_then(|n| n.parse::<u64>().ok())
            .map(|n| (n, 0, 0)),
    }
}

/// Job form for `JobKind::LauncherUpdate`; pass the job's sink, id, and cancellation token.
pub fn install_job(
    paths: &crate::paths::Paths,
    release: &Release,
    job: JobId,
    sink: &EventSink,
    cancel: &CancelToken,
) -> Result<Outcome> {
    match install_inner(paths, release, sink, job, cancel) {
        Ok(()) => Ok(Outcome::Done),
        Err(_) if cancel.is_cancelled() => Ok(Outcome::Cancelled),
        Err(error) => Err(error),
    }
}

fn install_inner(
    paths: &crate::paths::Paths,
    release: &Release,
    sink: &EventSink,
    job: JobId,
    cancel: &CancelToken,
) -> Result<()> {
    let running = files::running()
        .context("Launcher self-update requires running from an absolute APPIMAGE path.")?;
    let layout = files::Layout::of(paths, &running)
        .context("Updates apply to an installed or portable launcher.")?;
    let activated = install_to(release, &layout, sink, job, cancel, RELEASE_KEYS, &agent())?;
    *next_image().lock().unwrap() = Some(activated);
    Ok(())
}

/// The AppImage to restart into after an update or a rollback.
fn next_image() -> &'static std::sync::Mutex<Option<PathBuf>> {
    static NEXT: std::sync::OnceLock<std::sync::Mutex<Option<PathBuf>>> =
        std::sync::OnceLock::new();
    NEXT.get_or_init(Default::default)
}

fn install_to(
    release: &Release,
    layout: &files::Layout,
    sink: &EventSink,
    job: JobId,
    cancel: &CancelToken,
    keyring: &str,
    agent: &ureq::Agent,
) -> Result<PathBuf> {
    let current = &layout.home;
    ensure!(current.is_absolute(), "AppImage path must be absolute.");
    ensure!(
        !parse_tag(&release.tag, release.channel).is_none(),
        "Invalid release tag."
    );
    let parent = current.parent().context("AppImage path has no parent")?;
    fs::create_dir_all(parent)?;
    let new = layout.staged();
    let partial = layout.partial();
    let _lock = layout.acquire()?;
    ensure_keyring_configured(keyring)?;
    let result = (|| {
        check_cancel(cancel)?;
        let sums = get_bytes(agent, &release.sums_url, 1 << 20)?;
        let signature = get_bytes(agent, &release.signature_url, 4096)?;
        let digests = verify_sums(&sums, &signature, keyring)?;
        let expected = digests
            .get(&files::release_file_name(&release.tag))
            .context("Signed SHA256SUMS is missing the AppImage.")?;
        download_resumable(
            agent,
            &release.appimage_url,
            &partial,
            MAX_ASSET,
            expected,
            JobProgress { sink, job, cancel },
        )?;
        fs::rename(&partial, &new).context("stage verified AppImage")?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755))
            .context("make downloaded AppImage executable")?;
        self_check(&new)?;
        check_cancel(cancel)?;
        // The version in use becomes the rollback, out of sight; the new one takes its name.
        let previous = layout.previous();
        if current.exists() {
            files::move_file(current, &previous).context("keep current AppImage for rollback")?;
        }
        if let Err(error) = fs::rename(&new, current) {
            if previous.exists() {
                let _ = files::move_file(&previous, current);
            }
            return Err(error).context("activate downloaded AppImage");
        }
        Ok(current.to_path_buf())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

fn verify_sums(sums: &[u8], signature: &[u8], keyring: &str) -> Result<BTreeMap<String, String>> {
    #[derive(Deserialize)]
    struct Keyring {
        keys: Vec<String>,
    }
    let keys: Vec<VerifyingKey> = serde_json::from_str::<Keyring>(keyring)?
        .keys
        .iter()
        .map(|encoded| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)?;
            Ok(VerifyingKey::from_public_key_der(&bytes)?)
        })
        .collect::<Result<_>>()?;
    ensure!(
        !keys.is_empty(),
        "Launcher updates are not set up yet: no release key."
    );
    let sig = base64::engine::general_purpose::STANDARD
        .decode(std::str::from_utf8(signature)?.trim())
        .context("decode release signature")?;
    let sig = Signature::from_der(&sig).context("parse release signature")?;
    ensure!(
        keys.iter().any(|key| key.verify(sums, &sig).is_ok()),
        "The release's SHA256SUMS is not signed by a trusted key."
    );
    let text = std::str::from_utf8(sums).context("SHA256SUMS is not UTF-8")?;
    let mut out = BTreeMap::new();
    for line in text.lines().filter(|s| !s.is_empty()) {
        let (hash, name) = line.split_once("  ").context("Invalid SHA256SUMS entry")?;
        ensure!(
            hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && !name.is_empty()
                && !name.contains(['/', '\\'])
                && !name.chars().any(char::is_control),
            "Invalid SHA256SUMS entry"
        );
        ensure!(
            out.insert(name.to_owned(), hash.to_ascii_lowercase())
                .is_none(),
            "Duplicate filename in SHA256SUMS."
        );
    }
    Ok(out)
}

fn ensure_keyring_configured(keyring: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Keyring {
        keys: Vec<String>,
    }
    ensure!(
        !serde_json::from_str::<Keyring>(keyring)?.keys.is_empty(),
        "Launcher updates are not set up yet: no release key."
    );
    Ok(())
}

struct JobProgress<'a> {
    sink: &'a EventSink,
    job: JobId,
    cancel: &'a CancelToken,
}

fn download_resumable(
    agent: &ureq::Agent,
    url: &str,
    path: &Path,
    max: u64,
    expected: &str,
    progress: JobProgress<'_>,
) -> Result<()> {
    let mut offset = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if offset > max {
        fs::remove_file(path)?;
        offset = 0;
    }
    let mut req = agent.get(url).set("User-Agent", USER_AGENT);
    if offset > 0 {
        req = req.set("Range", &format!("bytes={offset}-"));
    }
    let response = req.call().context("download launcher AppImage")?;
    let status = response.status();
    let append = offset > 0 && status == 206;
    if offset > 0 && !append {
        offset = 0;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .open(path)?;
    if !append {
        file.set_len(0)?;
    }
    let mut hasher = Sha256::new();
    if offset > 0 {
        let mut previous = File::open(path)?;
        let mut buf = [0u8; 65536];
        loop {
            let n = previous.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    let mut reader = response.into_reader();
    let mut buf = [0u8; 65536];
    let mut total = offset;
    loop {
        check_cancel(progress.cancel)?;
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        ensure!(total <= max, "The AppImage download is too large.");
        file.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        progress.sink.send(Event::Progress {
            job: progress.job,
            done: total,
            total: 0,
        });
    }
    file.sync_all()?;
    if format!("{:x}", hasher.finalize()) != expected {
        let _ = fs::remove_file(path);
        bail!("Downloaded AppImage failed its SHA-256 check.");
    }
    Ok(())
}

fn get_bytes(agent: &ureq::Agent, url: &str, max: u64) -> Result<Vec<u8>> {
    let response = agent
        .get(url)
        .set("User-Agent", USER_AGENT)
        .call()
        .context("download release metadata")?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "Release metadata is too large.");
    Ok(bytes)
}

fn self_check(candidate: &Path) -> Result<()> {
    let mut command = Command::new(candidate);
    command
        .arg("--self-check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child =
        crate::fsx::spawn_retrying(&mut command).context("start AppImage self-check")?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Downloaded AppImage failed --self-check.");
            return Ok(());
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Downloaded AppImage --self-check timed out.");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Restart into the AppImage the last update or rollback activated (else the running one), with the original
/// arguments. The AppImage runtime sets its own variables, so the running one's are not passed on.
pub fn restart() -> Result<()> {
    let appimage = match next_image().lock().unwrap().take() {
        Some(path) => path,
        None => files::running().context("Launcher restart requires an absolute APPIMAGE path.")?,
    };
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(appimage);
    command
        .args(std::env::args_os().skip(1))
        .env_remove("APPDIR")
        .env_remove("APPIMAGE")
        .env_remove("ARGV0")
        .env_remove("OWD");
    let error = command.exec();
    Err(error).context("restart updated launcher")
}

/// `--rollback` and Settings' Roll back: return to the previous version (`files::rollback`); `restart` opens it.
pub fn rollback(paths: &crate::paths::Paths) -> Result<()> {
    let current =
        files::running().context("Launcher rollback requires an absolute APPIMAGE path.")?;
    let layout = files::Layout::of(paths, &current)
        .context("Rollback applies to an installed or portable launcher.")?;
    let restored = files::rollback(&layout)?;
    *next_image().lock().unwrap() = Some(restored);
    Ok(())
}

/// Plain text release notes for UI display.
pub fn changelog(release: &Release) -> String {
    let mut plain = String::with_capacity(release.notes.len());
    let mut chars = release.notes.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' | '`' | '*' | '_' => {}
            '>' if plain.is_empty() || plain.ends_with('\n') || plain.ends_with(' ') => {}
            '[' => {
                let mut label = String::new();
                for next in chars.by_ref() {
                    if next == ']' {
                        break;
                    }
                    label.push(next);
                }
                if chars.peek() == Some(&'(') {
                    chars.next();
                    for next in chars.by_ref() {
                        if next == ')' {
                            break;
                        }
                    }
                    plain.push_str(&label);
                } else {
                    plain.push('[');
                    plain.push_str(&label);
                    plain.push(']');
                }
            }
            _ => plain.push(ch),
        }
    }
    plain
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build()
}
fn check_cancel(cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        bail!("Launcher update cancelled.");
    }
    Ok(())
}

struct Lock(PathBuf);
impl Lock {
    fn acquire(path: &Path) -> Result<Self> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .with_context(|| {
                format!(
                    "launcher update is already running or lock exists: {}",
                    path.display()
                )
            })?;
        Ok(Self(path.to_owned()))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layout in `dir`: the AppImage by its fixed name, the rollback in a folder beside it.
    fn layout(dir: &Path) -> files::Layout {
        files::Layout {
            home: dir.join(files::FIXED_NAME),
            rollback: dir.join("launcher/rollback"),
        }
    }
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Signer;
    use p256::pkcs8::EncodePublicKey;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn parses_and_orders_channel_tags() {
        assert_eq!(parse_tag("v1.20.3", Channel::Stable), Some((1, 20, 3)));
        for bad in ["v1.2", "v1.2.3-rc", "v1.2.3.4", "v+1.2.3"] {
            assert_eq!(parse_tag(bad, Channel::Stable), None);
        }
        assert_eq!(
            parse_tag("nightly-17-aBcD1234", Channel::Nightly),
            Some((17, 0, 0))
        );
        assert_eq!(parse_tag("nightly-17-abcd12345", Channel::Nightly), None);
        assert!(
            parse_tag("nightly-18-12345678", Channel::Nightly)
                > parse_tag("nightly-17-aaaaaaaa", Channel::Nightly)
        );
    }

    fn signed(key: &SigningKey, sums: &[u8]) -> (String, Vec<u8>) {
        let sig: Signature = key.sign(sums);
        (
            base64::engine::general_purpose::STANDARD
                .encode(key.verifying_key().to_public_key_der().unwrap().as_bytes()),
            base64::engine::general_purpose::STANDARD
                .encode(sig.to_der().as_bytes())
                .into_bytes(),
        )
    }

    #[test]
    fn verifies_exact_signed_sums_and_empty_keyring_refuses() {
        let key = SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
        let sums = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  xmem-launcher-v1.0.1-x86_64.AppImage\n";
        let (pubkey, sig) = signed(&key, sums);
        let ring = format!("{{\"keys\":[\"{pubkey}\"]}}");
        assert!(
            verify_sums(sums, &sig, &ring)
                .unwrap()
                .contains_key("xmem-launcher-v1.0.1-x86_64.AppImage")
        );
        assert!(verify_sums(&sums[..sums.len() - 1], &sig, &ring).is_err());
        let wrong = SigningKey::from_bytes((&[9u8; 32]).into()).unwrap();
        let (wrong_pub, _) = signed(&wrong, sums);
        assert!(verify_sums(sums, &sig, &format!("{{\"keys\":[\"{wrong_pub}\"]}}")).is_err());
        assert!(
            verify_sums(sums, &sig, "{\"keys\":[]}")
                .unwrap_err()
                .to_string()
                .contains("no release key")
        );
    }

    #[test]
    fn install_refuses_empty_keyring_without_touching_current_and_rollback_swaps() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        fs::write(&layout.home, b"old").unwrap();
        let release = Release {
            tag: "v0.1.1".into(),
            channel: Channel::Stable,
            notes: String::new(),
            appimage_url: "http://127.0.0.1/image".into(),
            sums_url: "http://127.0.0.1/sums".into(),
            signature_url: "http://127.0.0.1/sig".into(),
        };
        let err = install_to(
            &release,
            &layout,
            &EventSink::new(|_| {}),
            JobId(1),
            &CancelToken::new(),
            "{\"keys\":[]}",
            &agent(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("no release key"));
        assert_eq!(fs::read(&layout.home).unwrap(), b"old");
        assert!(files::rollback(&layout).is_err());
        fs::write(layout.previous(), b"previous").unwrap();
        files::rollback(&layout).unwrap();
        assert_eq!(fs::read(&layout.home).unwrap(), b"previous");
        assert_eq!(fs::read(layout.previous()).unwrap(), b"old");
    }

    fn listed(tag: &str, draft: bool, prerelease: bool) -> ListedRelease {
        ListedRelease {
            tag_name: tag.into(),
            name: tag.into(),
            body: Some(format!("notes {tag}")),
            draft,
            prerelease,
            assets: [
                format!("xmem-launcher-{tag}-x86_64.AppImage"),
                "SHA256SUMS".into(),
                "SHA256SUMS.sig".into(),
            ]
            .into_iter()
            .map(|name| Asset {
                browser_download_url: format!("https://example/{name}"),
                name,
            })
            .collect(),
        }
    }

    #[test]
    fn selects_highest_valid_non_preview_release_and_suppresses_installed_versions() {
        let rows = vec![
            listed("v1.0.1", false, false),
            listed("v1.4.0", false, false),
            listed("v9.0.0", true, false),
            listed("v8.0.0", false, true),
            listed("nightly-99-abcdef12", false, false),
        ];
        let stable = select_release(rows.clone(), Channel::Stable, Some((1, 0, 1))).unwrap();
        assert_eq!(stable.tag, "v1.4.0");
        assert_eq!(stable.notes, "notes v1.4.0");
        assert!(select_release(rows, Channel::Stable, Some((1, 4, 0))).is_none());
        let nightly = select_release(
            vec![
                listed("nightly-12-abcdef12", false, false),
                listed("nightly-11-00000000", false, false),
            ],
            Channel::Nightly,
            None,
        )
        .unwrap();
        assert_eq!(nightly.tag, "nightly-12-abcdef12");
    }

    #[test]
    fn not_modified_uses_the_cached_release_list() {
        let cache = tempfile::tempdir().unwrap();
        let listing = br#"[{"tag_name":"v99.0.0","name":"x","body":"notes","draft":false,"prerelease":false,"assets":[
            {"name":"xmem-launcher-v99.0.0-x86_64.AppImage","browser_download_url":"http://x/a"},
            {"name":"SHA256SUMS","browser_download_url":"http://x/s"},
            {"name":"SHA256SUMS.sig","browser_download_url":"http://x/g"}]}]"#;
        let (fresh, server) = serve_once(listing.to_vec(), "200 OK", None);
        let release = check_at(Channel::Stable, cache.path(), &format!("{fresh}/releases"))
            .unwrap()
            .unwrap();
        server.join().unwrap();
        assert_eq!(release.tag, "v99.0.0");
        fs::write(cache.path().join("launcher-releases.etag"), "\"tag\"").unwrap();
        // GitHub's answer to If-None-Match when nothing changed: 304 and no body.
        let (unchanged, server) = serve_once(Vec::new(), "304 Not Modified", None);
        let again = check_at(
            Channel::Stable,
            cache.path(),
            &format!("{unchanged}/releases"),
        )
        .unwrap()
        .unwrap();
        server.join().unwrap();
        assert_eq!(again.tag, "v99.0.0");
    }

    fn serve_once(
        body: Vec<u8>,
        status: &str,
        expect_range: Option<String>,
    ) -> (String, thread::JoinHandle<()>) {
        use std::io::{BufRead, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let status = status.to_owned();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut range = None;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line
                    .strip_prefix("Range: ")
                    .or_else(|| line.strip_prefix("range: "))
                {
                    range = Some(value.trim().to_owned());
                }
            }
            if let Some(expected) = expect_range {
                assert_eq!(range.as_deref(), Some(expected.as_str()));
            }
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        (address, handle)
    }

    fn update_server(
        image: Vec<u8>,
        sums: Vec<u8>,
        signature: Vec<u8>,
    ) -> (Release, Vec<thread::JoinHandle<()>>) {
        let (sums_base, s1) = serve_once(sums, "200 OK", None);
        let (sig_base, s2) = serve_once(signature, "200 OK", None);
        let (image_base, s3) = serve_once(image, "200 OK", None);
        (
            Release {
                tag: "v0.1.1".into(),
                channel: Channel::Stable,
                notes: "notes".into(),
                appimage_url: format!("{image_base}/image"),
                sums_url: format!("{sums_base}/sums"),
                signature_url: format!("{sig_base}/sig"),
            },
            vec![s1, s2, s3],
        )
    }

    #[test]
    fn full_install_swaps_only_after_signature_checksum_and_self_check() {
        for succeeds in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let layout = layout(dir.path());
            let current = layout.home.clone();
            fs::write(&current, b"old image").unwrap();
            let script = if succeeds {
                b"#!/bin/sh\n[ \"$1\" = \"--self-check\" ] && exit 0\nexit 0\n".to_vec()
            } else {
                b"#!/bin/sh\nexit 1\n".to_vec()
            };
            let key = SigningKey::from_bytes((&[11u8; 32]).into()).unwrap();
            let digest = format!("{:x}", Sha256::digest(&script));
            let sums = format!("{digest}  xmem-launcher-v0.1.1-x86_64.AppImage\n").into_bytes();
            let (pubkey, sig) = signed(&key, &sums);
            let (release, servers) = update_server(script.clone(), sums, sig);
            let ring = format!("{{\"keys\":[\"{pubkey}\"]}}");
            let result = install_to(
                &release,
                &layout,
                &EventSink::new(|_| {}),
                JobId(7),
                &CancelToken::new(),
                &ring,
                &agent(),
            );
            for server in servers {
                server.join().unwrap();
            }
            if succeeds {
                result.unwrap();
                assert_eq!(fs::read(&current).unwrap(), script);
                assert_eq!(fs::read(layout.previous()).unwrap(), b"old image");
                assert_eq!(
                    fs::read_dir(dir.path()).unwrap().count(),
                    2,
                    "the AppImage and the launcher folder: no .old or .new beside it"
                );
            } else {
                assert!(result.unwrap_err().to_string().contains("self-check"));
                assert_eq!(fs::read(&current).unwrap(), b"old image");
                assert!(!layout.staged().exists());
                assert!(layout.rollback_image().is_none());
            }
        }
    }

    #[test]
    fn checksum_mismatch_is_refused_before_swap() {
        let dir = tempfile::tempdir().unwrap();
        let layout = layout(dir.path());
        let current = layout.home.clone();
        fs::write(&current, b"old").unwrap();
        let key = SigningKey::from_bytes((&[13u8; 32]).into()).unwrap();
        let sums =
            format!("{}  xmem-launcher-v0.1.1-x86_64.AppImage\n", "0".repeat(64)).into_bytes();
        let (pubkey, sig) = signed(&key, &sums);
        let (release, servers) = update_server(b"#!/bin/sh\nexit 0\n".to_vec(), sums, sig);
        let ring = format!("{{\"keys\":[\"{pubkey}\"]}}");
        assert!(
            install_to(
                &release,
                &layout,
                &EventSink::new(|_| {}),
                JobId(3),
                &CancelToken::new(),
                &ring,
                &agent()
            )
            .is_err()
        );
        for server in servers {
            server.join().unwrap();
        }
        assert_eq!(fs::read(current).unwrap(), b"old");
        assert!(!layout.staged().exists());
    }

    #[test]
    fn download_resumes_partial_file_with_http_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial");
        fs::write(&path, b"abc").unwrap();
        let full = b"abcdef";
        let (base, server) = serve_once(
            b"def".to_vec(),
            "206 Partial Content",
            Some("bytes=3-".into()),
        );
        download_resumable(
            &agent(),
            &format!("{base}/image"),
            &path,
            32,
            &format!("{:x}", Sha256::digest(full)),
            JobProgress {
                sink: &EventSink::new(|_| {}),
                job: JobId(2),
                cancel: &CancelToken::new(),
            },
        )
        .unwrap();
        server.join().unwrap();
        assert_eq!(fs::read(path).unwrap(), full);
    }
}
