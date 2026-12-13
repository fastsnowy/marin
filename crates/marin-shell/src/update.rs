//! Compares the running marin with its latest GitHub release.

use marin_plugins::api::AppUpdate;

use crate::plugins::remote::{self, Repo};

/// The release tag this build was made for; release builds set `MARIN_RELEASE_TAG`.
const RELEASE_TAG: Option<&str> = option_env!("MARIN_RELEASE_TAG");

/// The running version as the settings show it: the release's, or the crate's with `-dev`.
pub fn version() -> String {
    version_of(RELEASE_TAG)
}

fn repo() -> Repo {
    Repo { owner: "fastsnowy".into(), name: "marin".into() }
}

/// Asks GitHub for the latest release. Blocks on the network.
pub fn check() -> Result<AppUpdate, String> {
    let release = remote::latest(&remote::api_base(), &repo())?;
    Ok(compare(RELEASE_TAG, &release.tag))
}

/// Release tags are compared for equality: `beta10` would sort before `beta7` as semver.
fn compare(running: Option<&str>, latest: &str) -> AppUpdate {
    AppUpdate {
        current: version_of(running),
        latest: latest.trim_start_matches('v').to_owned(),
        available: running.is_some_and(|tag| tag != latest),
        url: format!("https://github.com/{}/releases/tag/{latest}", repo()),
    }
}

fn version_of(running: Option<&str>) -> String {
    running.map_or_else(|| format!("{}-dev", env!("CARGO_PKG_VERSION")), |t| t.trim_start_matches('v').to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_build_is_out_of_date_once_another_release_is_latest() {
        let same = compare(Some("v0.1.0-beta7"), "v0.1.0-beta7");
        assert_eq!((same.current.as_str(), same.available), ("0.1.0-beta7", false));
        assert_eq!(summary(&same), "最新版です（0.1.0-beta7）");

        let old = compare(Some("v0.1.0-beta9"), "v0.1.0-beta10");
        assert!(old.available);
        assert_eq!(summary(&old), "新しいバージョン 0.1.0-beta10 があります");
        assert_eq!(old.url, "https://github.com/fastsnowy/marin/releases/tag/v0.1.0-beta10");
    }

    #[test]
    fn a_dev_build_is_never_reported_out_of_date() {
        let dev = compare(None, "v0.1.0-beta7");
        assert!(!dev.available);
        assert!(dev.current.ends_with("-dev"));
        assert!(summary(&dev).contains("開発版"));
    }

    #[test]
    fn the_check_reads_the_latest_release_from_github() {
        let github = remote::fake::Github::start();
        github.release("fastsnowy/marin", "v9.9.9", &[]);
        let release = remote::latest(&github.api, &repo()).unwrap();
        assert_eq!(compare(Some("v0.1.0"), &release.tag).latest, "9.9.9");
    }
}
