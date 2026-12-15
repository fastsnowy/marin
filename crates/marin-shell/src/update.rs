//! Updates marin from its GitHub releases. Each release carries `latest.json`, signed with the
//! release key, naming each platform's archive and its SHA-256. An update is downloaded and
//! unpacked beside the installed app while marin runs, and swapped in after `main` shuts the core
//! down, so a failure is reported while marin can still show it and quitting only renames.

use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use marin_plugins::api::AppUpdate;
use nsh_updater::install::{Installation, Staged};
use nsh_updater::{Config, Download, Manifest};

use crate::plugins::remote;

/// The release tag this build was made for; release builds set `MARIN_RELEASE_TAG`.
const RELEASE_TAG: Option<&str> = option_env!("MARIN_RELEASE_TAG");
const REPO: &str = "fastsnowy/marin";
/// The Ed25519 key `latest.json.sig` is made with; the release workflow holds its secret half
/// (`MARIN_UPDATE_SIGNING_KEY`) and checks it against this line.
const PUBLIC_KEY: &str = "x4tQbmmIVKNvznHT/gpXpgUiMxUzAJNyU1p0C1o+TU8=";
const MAX_MANIFEST: usize = 1 << 20;

/// How long after start the first check waits, so it does not compete with tuning.
const START_DELAY: std::time::Duration = std::time::Duration::from_secs(5);

/// The update unpacked this run and its version, swapped in by [`finish`].
static STAGED: Mutex<Option<(String, Staged)>> = Mutex::new(None);
/// What the last check found, for the settings window to show when it opens.
static FOUND: Mutex<Option<AppUpdate>> = Mutex::new(None);
static RESTART: AtomicBool = AtomicBool::new(false);

/// The running version as the settings show it: the release's, or the crate's with `-dev`.
pub fn version() -> String {
    version_of(RELEASE_TAG)
}

fn version_of(running: Option<&str>) -> String {
    running.map_or_else(|| format!("{}-dev", env!("CARGO_PKG_VERSION")), |t| t.trim_start_matches('v').to_owned())
}

/// Where updates come from: the latest GitHub release, or `MARIN_UPDATE_URL` (a `latest.json`)
/// for a stand-in. Either way the manifest must carry a signature by [`PUBLIC_KEY`].
fn config(version: &str) -> Result<Config, String> {
    let source = match std::env::var("MARIN_UPDATE_URL") {
        Ok(url) => serde_json::json!({ "url": url }),
        Err(_) => serde_json::json!({ "github": REPO }),
    };
    config_with(version, source, PUBLIC_KEY)
}

fn config_with(version: &str, mut source: serde_json::Value, key: &str) -> Result<Config, String> {
    source["id"] = "dev.marin.app".into();
    source["version"] = version.into();
    source["publicKey"] = key.into();
    Config::parse(source.to_string().as_bytes()).map_err(|e| e.to_string())
}

/// The newest release `config`'s manifest offers, its signature checked: its version, and what
/// to download when it is newer than the running one.
fn latest(config: &Config) -> Result<(String, Option<nsh_updater::Available>), String> {
    let fetch = |url: &str| {
        let mut body = Vec::new();
        remote::stream(url, |chunk| {
            body.extend_from_slice(chunk);
            if body.len() > MAX_MANIFEST { Err(format!("{url}: 大きすぎます")) } else { Ok(()) }
        })
        .map(|()| body)
    };
    let manifest = fetch(&config.manifest_url())?;
    let signature = fetch(&config.signature_url().ok_or("署名の確認に使う鍵がありません")?)?;
    let available = config.check(&manifest, Some(&signature), &nsh_updater::platform()).map_err(|e| e.to_string())?;
    let version = serde_json::from_slice::<Manifest>(&manifest).map_err(|e| e.to_string())?.version;
    Ok((version, available))
}

/// Asks GitHub for the latest release, and shows what it found in the settings window. Blocks on
/// the network.
pub fn check() -> Result<AppUpdate, String> {
    let running = RELEASE_TAG.map_or(env!("CARGO_PKG_VERSION"), |t| t.trim_start_matches('v'));
    let (latest, available) = latest(&config(running)?)?;
    let update = AppUpdate {
        current: version(),
        available: RELEASE_TAG.is_some() && available.is_some(),
        url: format!("https://github.com/{REPO}/releases/tag/v{latest}"),
        latest,
    };
    *FOUND.lock().unwrap() = Some(update.clone());
    crate::settings::show_update(&update);
    Ok(update)
}

/// What the settings show when they open: whether a newer release is out, and the line for it.
/// An update waiting for marin to quit comes first.
pub fn shown() -> Option<(bool, String)> {
    if let Some((version, _)) = &*STAGED.lock().unwrap() {
        return Some((true, Installed::AtQuit(version.clone()).message()));
    }
    FOUND.lock().unwrap().as_ref().map(|u| (u.available, summary(u)))
}

/// Checks once, shortly after start, when this is a release build, not a player window of its own
/// (`start::CHILD_PROCESS_ENV`), and the user leaves the setting on; tells the player when a newer
/// release is out.
pub fn check_at_start(core: crate::core::CoreHandle) {
    if RELEASE_TAG.is_none() || std::env::var_os(crate::start::CHILD_PROCESS_ENV).is_some() || !core.settings().settings.check_updates_at_start {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(START_DELAY);
        match check() {
            Ok(update) if update.available => {
                println!("update: {} is out", update.latest);
                let text = format!("marin {} が公開されています。設定の「情報」から更新できます", update.latest);
                core.command(marin_player_core::player::Command::Notify { text, level: marin_player_core::player::NotifyLevel::Info });
            }
            Ok(_) => {}
            Err(e) => println!("update: check at start: {e}"),
        }
    });
}

/// The line the settings show for `update`.
pub fn summary(update: &AppUpdate) -> String {
    if update.current.ends_with("-dev") {
        format!("最新のリリースは {} です（開発版のため比較しません）", update.latest)
    } else if update.available {
        format!("新しいバージョン {} があります", update.latest)
    } else {
        format!("最新版です（{}）", update.current)
    }
}

pub enum Installed {
    UpToDate(String),
    /// marin is quitting to start the new version.
    Restarting(String),
    /// The new version replaces marin when it quits: a recording is running.
    AtQuit(String),
}

impl Installed {
    pub fn message(&self) -> String {
        match self {
            Installed::UpToDate(v) => format!("最新版です（{v}）"),
            Installed::Restarting(v) => format!("{v} に更新して再起動します"),
            Installed::AtQuit(v) => format!("{v} を準備しました。録画中のため、marin の終了時に更新します"),
        }
    }
}

/// Downloads the latest release when it is newer, checks it and unpacks it beside marin, then
/// quits to restart into it, or, while `recording()`, leaves it for when marin quits. Blocks on
/// the network.
pub fn install(recording: impl FnOnce() -> bool) -> Result<Installed, String> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    /// Lets the next install go ahead however this one ends, a panic included.
    struct Idle;
    impl Drop for Idle {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }
    if BUSY.swap(true, Ordering::AcqRel) {
        return Err("更新を準備しています".into());
    }
    let _idle = Idle;
    install_release(recording)
}

fn install_release(recording: impl FnOnce() -> bool) -> Result<Installed, String> {
    let tag = RELEASE_TAG.ok_or("開発版のビルドは更新できません")?;
    // A recording's own player process cannot see the main one's recording or close it, and
    // would replace the app under it.
    if std::env::var_os(crate::start::CHILD_PROCESS_ENV).is_some() {
        return Err("このウインドウからは更新できません。メインのウインドウの設定から更新してください".into());
    }
    let (version, staged) = stage(&config(tag.trim_start_matches('v'))?, &installation()?)?;
    let Some(staged) = staged else { return Ok(Installed::UpToDate(version)) };
    *STAGED.lock().unwrap() = Some((version.clone(), staged));
    if recording() {
        println!("update: {version} staged for quit");
        return Ok(Installed::AtQuit(version));
    }
    println!("update: {version} staged, restarting");
    RESTART.store(true, Ordering::Release);
    crate::windows::close(crate::player::KIND);
    Ok(Installed::Restarting(version))
}

/// The running app: its `.app` on macOS, its folder on Windows.
fn installation() -> Result<Installation, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let root = if cfg!(target_os = "macos") {
        executable.ancestors().nth(3).filter(|p| p.extension().is_some_and(|e| e == "app"))
    } else {
        executable.parent()
    };
    root.and_then(|root| Installation::directory(root, &executable)).ok_or_else(|| format!("{} は更新できる場所にありません", executable.display()))
}

/// The latest release's version, and when it is newer, the app it holds unpacked and checked
/// beside `installation`.
fn stage(config: &Config, installation: &Installation) -> Result<(String, Option<Staged>), String> {
    let (version, available) = latest(config)?;
    let Some(available) = available else { return Ok((version, None)) };
    let sha256 = available.sha256.as_deref().ok_or("このリリースはリリースページから入手してください")?;
    if !installation.can_install() {
        return Err("marin のフォルダーに書き込めないため更新できません。リリースページから入手してください".into());
    }
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let archive = std::env::temp_dir().join(format!("marin-update-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let staged = download(&available.url, sha256, available.size, &archive).and_then(|()| installation.stage(&archive).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&archive);
    Ok((version, Some(staged?)))
}

fn download(url: &str, sha256: &str, size: Option<u64>, to: &Path) -> Result<(), String> {
    let mut file = std::fs::File::create(to).map_err(|e| format!("{}: {e}", to.display()))?;
    let mut check = Download::new(sha256, size);
    remote::stream(url, |chunk| {
        check.update(chunk).map_err(|e| e.to_string())?;
        file.write_all(chunk).map_err(|e| format!("{}: {e}", to.display()))
    })?;
    file.sync_all().map_err(|e| format!("{}: {e}", to.display()))?;
    check.finish().map_err(|e| e.to_string())
}

/// Removes what an earlier update left beside marin. Touches the disk.
pub fn remove_leftovers() {
    if RELEASE_TAG.is_some()
        && let Ok(installation) = installation()
    {
        installation.remove_leftovers();
    }
}

/// Swaps in the update staged this run, once the core has shut down, and starts it when the
/// update asked to restart.
pub fn finish() {
    let Some((_, staged)) = STAGED.lock().unwrap().take() else { return };
    match staged.finish() {
        Ok(executable) => {
            println!("update: installed {}", executable.display());
            if RESTART.load(Ordering::Acquire) {
                relaunch(&executable);
            }
        }
        Err(e) => eprintln!("update: {e}"),
    }
}

/// Starts the new executable itself rather than through `open`, so the new marin keeps this
/// one's environment (`MARIN_STATE_DIR`).
fn relaunch(executable: &Path) {
    let started = std::process::Command::new(executable)
        .env_remove(crate::start::CHILD_PROCESS_ENV)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(e) = started {
        eprintln!("update: restart {}: {e}", executable.display());
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A test key: the secret is 32 bytes of 7, the public half as openssl derives it.
    const SECRET: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
    const PUBLIC: &str = "6kpsY+KcUgq+9VB7Ey7F+ZVHdq6+vnuSQh7qaRRG0iw=";
    const OTHER_SECRET: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";
    const EXE: &str = if cfg!(windows) { "marin.exe" } else { "marin" };

    struct Release {
        github: remote::fake::Github,
        dir: PathBuf,
    }

    impl Release {
        /// Publishes `version` holding an app whose executable reads `body`, as a signed manifest.
        fn publish(version: &str, body: &str, secret: &str) -> Release {
            let dir = std::env::temp_dir().join(format!("marin-update-test-{}-{version}-{body}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let archive = tar_gz(&[(format!("marin/{EXE}"), body)]);
            let github = remote::fake::Github::start();
            let platform = nsh_updater::platform();
            let manifest = serde_json::json!({
                "id": "dev.marin.app",
                "version": version,
                "platforms": { platform: { "url": format!("{}/app.tar.gz", github.api), "sha256": nsh_updater::sha256(&archive), "size": archive.len() } },
            })
            .to_string();
            let signature = nsh_updater::sign(secret, manifest.as_bytes()).unwrap();
            let mut files = github.files.lock().unwrap();
            files.insert("/latest.json".into(), manifest.into_bytes());
            files.insert("/latest.json.sig".into(), signature.into_bytes());
            files.insert("/app.tar.gz".into(), archive);
            drop(files);
            Release { github, dir }
        }

        fn config(&self, running: &str) -> Config {
            config_with(running, serde_json::json!({ "url": format!("{}/latest.json", self.github.api) }), PUBLIC).unwrap()
        }

        /// An installed app whose executable reads `body`.
        fn installed(&self, body: &str) -> (Installation, PathBuf) {
            let root = self.dir.join("marin");
            std::fs::create_dir_all(&root).unwrap();
            let executable = root.join(EXE);
            std::fs::write(&executable, body).unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&executable, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            (Installation::directory(&root, &executable).unwrap(), executable)
        }
    }

    impl Drop for Release {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn tar_gz(files: &[(String, &str)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (path, body) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, path, body.as_bytes()).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn a_newer_signed_release_replaces_the_installed_app() {
        let release = Release::publish("0.2.0", "new", SECRET);
        let (installation, executable) = release.installed("old");
        let (version, staged) = stage(&release.config("0.1.0"), &installation).unwrap();
        assert_eq!(version, "0.2.0");
        assert_eq!(std::fs::read_to_string(&executable).unwrap(), "old", "the app is replaced only when marin quits");
        let started = staged.unwrap().finish().unwrap();
        assert_eq!(std::fs::read_to_string(&started).unwrap(), "new");
    }

    #[test]
    fn the_running_or_an_older_release_is_up_to_date() {
        let release = Release::publish("0.2.0", "same", SECRET);
        let (installation, executable) = release.installed("same");
        let (version, staged) = stage(&release.config("0.2.0"), &installation).unwrap();
        assert_eq!((version.as_str(), staged.is_none()), ("0.2.0", true));
        assert!(stage(&release.config("0.3.0"), &installation).unwrap().1.is_none());
        assert_eq!(std::fs::read_to_string(&executable).unwrap(), "same");
    }

    #[test]
    fn a_release_signed_with_another_key_or_with_another_archive_is_refused() {
        let forged = Release::publish("0.2.0", "forged", OTHER_SECRET);
        let (installation, executable) = forged.installed("old");
        assert!(stage(&forged.config("0.1.0"), &installation).unwrap_err().contains("signature"));

        let swapped = Release::publish("0.2.0", "swapped", SECRET);
        let (installation, executable2) = swapped.installed("old");
        swapped.github.files.lock().unwrap().insert("/app.tar.gz".into(), tar_gz(&[(format!("marin/{EXE}"), "evil")]));
        let err = stage(&swapped.config("0.1.0"), &installation).unwrap_err();
        assert!(err.contains("SHA-256") || err.contains("bytes"), "{err}");
        for exe in [executable, executable2] {
            assert_eq!(std::fs::read_to_string(exe).unwrap(), "old");
        }
    }

    #[test]
    fn an_update_waiting_for_quit_is_what_the_settings_show() {
        let release = Release::publish("0.2.0", "waiting", SECRET);
        let (installation, _) = release.installed("old");
        let (version, staged) = stage(&release.config("0.1.0"), &installation).unwrap();
        *FOUND.lock().unwrap() = Some(AppUpdate { current: "0.1.0".into(), latest: "0.2.0".into(), available: true, url: String::new() });
        *STAGED.lock().unwrap() = Some((version, staged.unwrap()));
        let shown = shown();
        STAGED.lock().unwrap().take();
        assert_eq!(shown, Some((true, "0.2.0 を準備しました。録画中のため、marin の終了時に更新します".into())));
        assert_eq!(super::shown(), Some((true, "新しいバージョン 0.2.0 があります".into())));
    }

    #[test]
    fn the_settings_line_says_whether_a_newer_release_is_out() {
        let update = |current: &str, available| AppUpdate { current: current.into(), latest: "0.2.0".into(), available, url: String::new() };
        assert_eq!(summary(&update("0.2.0", false)), "最新版です（0.2.0）");
        assert_eq!(summary(&update("0.1.0", true)), "新しいバージョン 0.2.0 があります");
        assert!(summary(&update("0.1.0-dev", false)).contains("開発版"));
    }

    #[test]
    fn the_release_key_is_a_valid_update_key() {
        config_with("0.1.0", serde_json::json!({ "github": REPO }), PUBLIC_KEY).unwrap();
    }
}
