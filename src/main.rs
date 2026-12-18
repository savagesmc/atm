use anyhow::Result;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use atm::cli::{run, Cli};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    // Only log to stderr for non-interactive CLI subcommands; the TUI configures
    // file-only logging to ~/.cache/atm/atm.log so stdout/stderr stay clean.
    if cli.command.is_some() {
        tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .init();
    }

    run(cli).await
}
