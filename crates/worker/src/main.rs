//! Overmind worker daemon — Slice 2 tracer bullet.

use clap::Parser;
use std::process::ExitCode;

mod docker;
mod execution;
mod heartbeat;
mod nfs_execution;
mod runtime;

#[derive(Debug, Parser)]
#[command(
    name = "overmind-worker",
    version,
    about = "Overmind worker daemon (Slice 2)",
    disable_help_subcommand = true
)]
struct Cli {
    /// Stable worker id, e.g. `worker-01`. Determines the AMQP queue
    /// name the worker consumes from.
    #[arg(long, value_name = "ID")]
    id: String,

    /// Master broker URL (AMQP). Falls back to the
    /// `OVERMIND_MASTER_AMQP` env var, then to `amqp://localhost:5672`.
    #[arg(long = "master-amqp", value_name = "URL")]
    master_amqp: Option<String>,

    /// Heartbeat publish interval in seconds. Default 10. Reads the
    /// `OVERMIND_HEARTBEAT_INTERVAL_SECS` env var as a fallback.
    #[arg(
        long = "heartbeat-interval-secs",
        value_name = "N",
        env = "OVERMIND_HEARTBEAT_INTERVAL_SECS",
        default_value_t = 10
    )]
    heartbeat_interval_secs: u64,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            e.print().ok();
            return ExitCode::from(if e.use_stderr() { 2 } else { 0 });
        }
    };

    init_tracing();

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async_main(cli))
}

async fn async_main(cli: Cli) -> ExitCode {
    let amqp_url = if let Some(u) = cli.master_amqp {
        u
    } else if let Ok(env_u) = std::env::var(overmind::amqp::MASTER_AMQP_ENV) {
        overmind::amqp::resolve_amqp_url(Some(&env_u))
    } else {
        overmind::amqp::DEFAULT_AMQP_URL.to_string()
    };

    let interval = std::time::Duration::from_secs(cli.heartbeat_interval_secs.max(1));

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url, interval).await {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            tracing::error!("worker exited with error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
