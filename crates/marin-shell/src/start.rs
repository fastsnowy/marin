//! The command line and what the app opens first.

use std::path::PathBuf;

use marin_player_core::library::RecordingSource;

#[derive(Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Play,
    Kit,
    /// Checks the video shader's colours on the file's first frame.
    Bars(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub mode: Mode,
    pub mirakurun: Option<String>,
    pub service: Option<String>,
    pub out: Option<PathBuf>,
    pub file: Option<PathBuf>,
    /// A recorder's recording by id (`--recording epgstation:12`).
    pub recording: Option<(RecordingSource, String)>,
    pub settings: Option<String>,
    /// Native filters as `FilterSpec[]` JSON (`--filters delogo.json`).
    pub filters: Option<PathBuf>,
    /// Built plugin folder (developer mode) or GitHub repository (`owner/repo`).
    #[cfg_attr(not(feature = "js"), allow(dead_code))]
    pub install_plugin: Option<PathBuf>,
    /// Safe mode: start without loading or running plugins (`--no-plugins`).
    #[cfg_attr(not(feature = "js"), allow(dead_code))]
    pub no_plugins: bool,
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
            "--recording" => out.recording = Some(parse_recording(&value()?)?),
            "--kit" => out.mode = Mode::Kit,
            "--settings" => out.settings = Some(value()?),
            "--filters" => out.filters = Some(value()?.into()),
            "--install-plugin" => out.install_plugin = Some(value()?.into()),
            "--no-plugins" => out.no_plugins = true,
            "--bars" => out.mode = Mode::Bars(value()?),
            _ if arg.starts_with("--") => return Err(format!("unknown option {arg}")),
            _ => out.file = Some(arg.into()),
        }
    }
    Ok(out)
}

fn parse_recording(value: &str) -> Result<(RecordingSource, String), String> {
    let invalid = || format!("--recording {value}: expected epgstation:ID or konomitv:ID");
    let (source, id) = value.split_once(':').ok_or_else(invalid)?;
    let source = match source {
        "epgstation" => RecordingSource::EpgStation,
        "konomitv" => RecordingSource::KonomiTv,
        _ => return Err(invalid()),
    };
    if id.is_empty() {
        return Err(invalid());
    }
    Ok((source, id.to_owned()))
}

/// The arguments that make a new marin process play a library recording: a local file by path,
/// a recorder's by its id.
pub fn recording_args(source: RecordingSource, id: &str, out: Option<PathBuf>) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    if let Some(out) = out {
        args.extend(["--out".into(), out.into()]);
    }
    match source {
        RecordingSource::Local => args.extend(["--file".into(), id.into()]),
        RecordingSource::EpgStation => args.extend(["--recording".into(), format!("epgstation:{id}").into()]),
        RecordingSource::KonomiTv => args.extend(["--recording".into(), format!("konomitv:{id}").into()]),
    }
    args
}

/// Environment variable set on child processes spawned by [`play_in_new_process`].
pub const CHILD_PROCESS_ENV: &str = "MARIN_CHILD_PROCESS";

/// Whether this process plays a library recording for another marin process.
pub fn is_child_process() -> bool {
    std::env::var_os(CHILD_PROCESS_ENV).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Starts another marin process that plays a library recording in a player window of its own.
pub fn play_in_new_process(source: RecordingSource, id: &str, out: Option<PathBuf>) -> std::io::Result<()> {
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args(recording_args(source, id, out))
        // Do not inherit the parent's log-tee pipes, or the parent blocks on exit waiting for EOF.
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .env(CHILD_PROCESS_ENV, "1")
        .spawn()?;
    // Reaped so it does not linger as a zombie on macOS after it exits.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
pub use decide::*;

#[cfg(any(target_os = "macos", windows))]
mod decide {
    use std::time::Instant;

    use marin_player_core::library::RecordingSource;
    use marin_player_core::player::Live;
    use marin_player_core::state::Settings;

    use super::Args;
    use crate::core::Origin;

    pub enum Start {
        Play(Origin),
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
        if let Some((source, id)) = &args.recording {
            return recorded(settings, *source, id).map(|program| Start::Play(Origin::Recorded(Box::new(program))));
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

    fn recorded(settings: &Settings, source: RecordingSource, id: &str) -> Result<marin_source::RecordedProgram, String> {
        let client = match source {
            RecordingSource::EpgStation => settings.epgstation_client(),
            RecordingSource::KonomiTv => settings.konomitv_client(),
            RecordingSource::Local => None,
        }
        .ok_or_else(|| format!("{} が設定されていません", source.label()))?;
        let program = marin_player_core::tokio_runtime().block_on(client.recorded_program(id)).map_err(|e| format!("{} {id}: {e}", source.label()))?;
        if !program.is_mpeg_ts || program.stream_url.is_empty() {
            return Err(format!("{} {id}: marin で再生できない形式です", source.label()));
        }
        Ok(program)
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

        #[test]
        fn a_recording_needs_its_server_set_up() {
            let args = Args { recording: Some((RecordingSource::EpgStation, "12".into())), ..Args::default() };
            assert!(start(&args, &Settings::default(), Instant::now()).is_err());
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

    #[test]
    fn a_recording_is_named_by_server_and_id() {
        assert_eq!(args(&["--recording", "konomitv:3"]).unwrap().recording, Some((RecordingSource::KonomiTv, "3".into())));
        assert_eq!(args(&["--recording", "epgstation:a:b"]).unwrap().recording, Some((RecordingSource::EpgStation, "a:b".into())));
        assert!(args(&["--recording", "local:a.ts"]).is_err());
        assert!(args(&["--recording", "konomitv:"]).is_err());
        assert!(args(&["--recording", "12"]).is_err());
    }

    #[test]
    fn recording_args_parse_back_to_the_same_recording() {
        for (source, id) in [(RecordingSource::Local, "C:/rec/a.ts"), (RecordingSource::EpgStation, "12"), (RecordingSource::KonomiTv, "3")] {
            let list = recording_args(source, id, Some("cap".into()));
            let parsed = parse(list.into_iter().map(|a| a.into_string().unwrap())).unwrap();
            assert_eq!(parsed.out, Some("cap".into()));
            match source {
                RecordingSource::Local => assert_eq!(parsed.file, Some(id.into())),
                _ => assert_eq!(parsed.recording, Some((source, id.to_owned()))),
            }
        }
    }

    #[test]
    fn no_plugins_flag_enables_safe_mode() {
        assert!(!args(&[]).unwrap().no_plugins);
        let a = args(&["--no-plugins", "a.ts"]).unwrap();
        assert!(a.no_plugins);
        assert_eq!(a.file, Some("a.ts".into()));
    }
}
