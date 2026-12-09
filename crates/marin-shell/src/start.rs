//! The command line and what the app opens first, as marin-app decides it.

use std::path::PathBuf;

#[derive(Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Play,
    /// The component kit window.
    Kit,
    /// Checks the video shader's colours on the file's first frame.
    Bars(String),
    /// Enables the plugins in a directory with the rquickjs host (`legacy-plugins` builds).
    #[cfg(feature = "legacy-plugins")]
    Plugins(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub mode: Mode,
    pub mirakurun: Option<String>,
    pub service: Option<String>,
    pub out: Option<PathBuf>,
    pub file: Option<PathBuf>,
    /// A settings page to open over the player (`--settings keyboard`).
    pub settings: Option<String>,
    /// Native filters to turn on, as `FilterSpec[]` JSON (`--filters delogo.json`).
    pub filters: Option<PathBuf>,
    /// A built plugin folder to install as an unsigned plugin on start (developer mode), or a
    /// signed package for the プラグイン page to install.
    #[cfg_attr(not(feature = "js"), allow(dead_code))]
    pub install_plugin: Option<PathBuf>,
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--mirakurun" => out.mirakurun = Some(value()?),
            "--service" => out.service = Some(value()?),
            "--out" => out.out = Some(value()?.into()),
            "--file" => out.file = Some(value()?.into()),
            "--kit" => out.mode = Mode::Kit,
            "--settings" => out.settings = Some(value()?),
            "--filters" => out.filters = Some(value()?.into()),
            "--install-plugin" => out.install_plugin = Some(value()?.into()),
            "--bars" => out.mode = Mode::Bars(value()?),
            #[cfg(feature = "legacy-plugins")]
            "--plugins" => out.mode = Mode::Plugins(value()?),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => out.file = Some(arg.into()),
        }
    }
    Ok(out)
}

#[cfg(any(target_os = "macos", windows))]
pub use decide::*;

#[cfg(any(target_os = "macos", windows))]
mod decide {
    use std::time::Instant;

    use marin_player_core::player::Live;
    use marin_player_core::state::Settings;

    use super::Args;
    use crate::core::Origin;

    /// What the app opens first.
    pub enum Start {
        Play(Origin),
        /// No source on the command line and none saved, or the saved Mirakurun did not answer
        /// (the error).
        Setup(Option<String>),
    }

    /// A source given on the command line must open; a failure there ends the run, so check
    /// scripts fail fast. A saved Mirakurun that fails opens the setup window instead.
    pub fn start(args: &Args, settings: &Settings, launched: Instant) -> Result<Start, String> {
        if let Some(url) = &args.mirakurun {
            let live = Live::connect(url, args.service.as_deref(), launched)?;
            return Ok(Start::Play(Origin::Mirakurun(Box::new(live))));
        }
        if let Some(file) = &args.file {
            return Ok(Start::Play(Origin::File(file.clone())));
        }
        let Some(url) = &settings.mirakurun else { return Ok(Start::Setup(None)) };
        Ok(match Live::connect(url, args.service.as_deref(), launched) {
            Ok(live) => Start::Play(Origin::Mirakurun(Box::new(live))),
            Err(e) => {
                eprintln!("marin: {url}: {e}");
                Start::Setup(Some(format!("保存されている {url} に接続できませんでした: {e}")))
            }
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn start_opens_setup_when_no_source_is_configured() {
            assert!(matches!(start(&Args::default(), &Settings::default(), Instant::now()), Ok(Start::Setup(None))));
        }

        #[test]
        fn a_file_on_the_command_line_plays() {
            let args = Args { file: Some("a.ts".into()), ..Args::default() };
            assert!(matches!(start(&args, &Settings::default(), Instant::now()), Ok(Start::Play(Origin::File(_)))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Args, String> {
        parse(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn a_file_is_given_with_or_without_the_flag() {
        assert_eq!(args(&["a.ts"]).unwrap().file, Some("a.ts".into()));
        assert_eq!(args(&["--file", "b.ts"]).unwrap().file, Some("b.ts".into()));
    }

    #[test]
    fn options_need_values_and_unknown_ones_fail() {
        assert!(args(&["--mirakurun"]).is_err());
        assert!(args(&["--plugins", "x"]).is_err());
        let a = args(&["--mirakurun", "http://h:40772", "--service", "NHK", "--kit"]).unwrap();
        assert_eq!(a.mirakurun.as_deref(), Some("http://h:40772"));
        assert_eq!(a.service.as_deref(), Some("NHK"));
        assert_eq!(a.mode, Mode::Kit);
        assert_eq!(args(&["--settings", "keyboard"]).unwrap().settings.as_deref(), Some("keyboard"));
        assert_eq!(args(&["--filters", "f.json", "a.ts"]).unwrap().filters, Some("f.json".into()));
    }
}
