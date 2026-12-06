//! `marin-plugin`: scaffold, validate, run, pack and dev-install marin plugins without the app.
//! It drives `marin-plugin-host` directly, so plugins run in the same QuickJS sandbox, with the
//! same permissions and limits, as inside marin.

mod args;
mod init;
mod install_dev;
mod load;
mod pack;
mod run;
mod util;
mod validate;

use std::process::ExitCode;

const HELP: &str = "\
marin-plugin: develop marin plugins without launching the app

Usage: marin-plugin <command> [options]

Commands:
  init <id>          Create a plugin project (esbuild + npm, or minimal)
  validate <path>    Load and start a plugin folder or .zip, list what it registered
  run <path>         Run one registered extension, or deliver player events
  pack <path>        Validate and package a plugin into an installable .zip
  install-dev <path> Validate and copy (or --link) a plugin into the app's plugins folder

Options:
  -h, --help         Show help (also: marin-plugin <command> --help)
  -V, --version      Show the version
";

/// Why a command stopped.
pub enum Failure {
    /// Bad command line: printed with a hint to `--help`, exit code 2.
    Usage(String),
    /// Printed as `error: ...`, exit code 1.
    Error(String),
    /// Already reported (for example as `--json`), exit code 1.
    Reported,
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Failure::Error(e)
    }
}

pub type Outcome = Result<(), Failure>;

pub fn usage(e: String) -> Failure {
    Failure::Usage(e)
}

pub fn print_json(value: &serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("JSON values serialize")
    );
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = argv.first().map(String::as_str) else {
        eprint!("{HELP}");
        return ExitCode::from(2);
    };
    let rest = &argv[1..];
    let wants_help = rest.iter().any(|a| a == "--help" || a == "-h");
    let (help, run): (&str, fn(&[String]) -> Outcome) = match command {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        "-V" | "--version" => {
            println!("marin-plugin {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        "init" => (init::HELP, init::main),
        "validate" => (validate::HELP, validate::main),
        "run" => (run::HELP, run::main),
        "pack" => (pack::HELP, pack::main),
        "install-dev" => (install_dev::HELP, install_dev::main),
        other => {
            eprintln!("error: unknown command {other:?}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    if wants_help {
        print!("{help}");
        return ExitCode::SUCCESS;
    }
    match run(rest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(e)) => {
            eprintln!("error: {e}\n\n{help}");
            ExitCode::from(2)
        }
        Err(Failure::Error(e)) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
        Err(Failure::Reported) => ExitCode::FAILURE,
    }
}
