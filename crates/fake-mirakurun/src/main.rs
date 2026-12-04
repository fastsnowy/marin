use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use fake_mirakurun::{Config, TsSource};

/// Fake Mirakurun for testing marin without a tuner.
#[derive(Parser)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:40772")]
    listen: SocketAddr,
    /// TOML config with services, tuners and the program schedule. Defaults to the bundled one.
    #[arg(long)]
    config: Option<PathBuf>,
    /// TS file looped by every /stream endpoint.
    #[arg(long, default_value = "fixtures/sample.ts")]
    ts: PathBuf,
    /// Pace at this bitrate (bits/s) instead of the rate measured from the file's PCR.
    #[arg(long)]
    bitrate: Option<f64>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let config = match &args.config {
        Some(path) => Config::parse(&std::fs::read_to_string(path)?)?,
        None => Config::default_config(),
    };
    let data = std::fs::read(&args.ts).map_err(|e| format!("{}: {e}", args.ts.display()))?;
    let ts = match args.bitrate {
        Some(bps) => TsSource::with_bitrate(data, bps)?,
        None => TsSource::from_pcr(data)?,
    };
    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    eprintln!(
        "fake-mirakurun on http://{} streaming {} at {:.2} Mbit/s",
        listener.local_addr()?,
        args.ts.display(),
        ts.bytes_per_sec() * 8.0 / 1e6
    );
    fake_mirakurun::serve(listener, fake_mirakurun::router(config, ts)).await?;
    Ok(())
}
