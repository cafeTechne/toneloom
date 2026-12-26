mod protocol;
mod tools;

use std::io::{self, BufReader, BufWriter};
use std::path::PathBuf;

use clap::Parser;
use protocol::{ServerContext, run_stdio_loop};

#[derive(Parser)]
#[command(
    name = "toneloom-mcp",
    version,
    about = "Model Context Protocol (MCP) stdio server for Toneloom"
)]
struct Args {
    /// Default SQLite catalog database path used when a tool call omits `db_path`
    /// (falls back to TONELOOM_DB env var, then `toneloom.db`)
    #[arg(long)]
    default_db: Option<PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let default_db = args
        .default_db
        .or_else(|| std::env::var_os("TONELOOM_DB").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("toneloom.db"));
    let ctx = ServerContext { default_db };

    let stdin = io::stdin();
    let stdout = io::stdout();
    run_stdio_loop(BufReader::new(stdin.lock()), BufWriter::new(stdout.lock()), &ctx)?;
    Ok(())
}
