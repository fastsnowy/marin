//! Writes a copy of a TS with one ARIB TOT per second, so tests can check broadcast time.
//!
//! cargo run -p marin-ts --example inject_tot -- IN OUT START_JST
//!
//! START_JST (like 2026-12-05T21:00:00.25) is when the first video picture is shown.

use std::process::ExitCode;

use jiff::civil::DateTime;
use jiff::tz::Offset;
use marin_ts::{TsEvent, TsParser};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, start] = args.as_slice() else {
        eprintln!("usage: inject_tot IN OUT START_JST");
        return ExitCode::FAILURE;
    };
    match run(input, output, start) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("inject_tot: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(input: &str, output: &str, start: &str) -> Result<(), Box<dyn std::error::Error>> {
    let jst = Offset::constant(9);
    let at = jst.to_timestamp(start.parse::<DateTime>()?)?;
    let ts = std::fs::read(input)?;
    let events = parse(&ts);
    let video = events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pmt(pmt) => pmt.video_pid(),
            _ => None,
        })
        .ok_or("no video stream in the PMT")?;
    let first_pts = events
        .iter()
        .find_map(|e| match e {
            TsEvent::Pes(p) if p.pid == video => p.pts,
            _ => None,
        })
        .ok_or("no video PTS")?;
    let out = marin_ts::fixture::inject_tot(&ts, first_pts, at).ok_or("fewer than two PCRs")?;
    std::fs::write(output, &out)?;

    let tots: Vec<_> = parse(&out)
        .into_iter()
        .filter_map(|e| match e {
            TsEvent::Tot(t) => Some(jst.to_datetime(t.time)),
            _ => None,
        })
        .collect();
    let (first, last) = (
        tots.first().ok_or("no TOT in the output")?,
        tots.last().unwrap(),
    );
    println!(
        "{output}: first picture PTS {} at {} JST, {} TOTs from {} to {}",
        first_pts.ticks(),
        jst.to_datetime(at),
        tots.len(),
        first,
        last
    );
    Ok(())
}

fn parse(ts: &[u8]) -> Vec<TsEvent> {
    let mut events = Vec::new();
    TsParser::new().feed(ts, &mut events);
    events
}
