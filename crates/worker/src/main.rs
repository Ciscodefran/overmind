//! Overmind worker daemon — Slice 2 tracer bullet.
//!
//! Subsequent tasks add `runtime.rs` and `docker.rs`; this file holds
//! the CLI, tokio entry point, and signal-driven shutdown.

use clap::Parser;
use std::process::ExitCode;

mod docker;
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

    /// Override the AMQP URL. Falls back to the `OVERMIND_RABBITMQ_URL`
    /// env var, then to `amqp://localhost:5672`.
    #[arg(long, value_name = "URL")]
    rabbitmq_url: Option<String>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap writes its own usage/help to the right stream and
            // chooses the right exit code (0 for --help/--version, 2
            // for parse errors).
            e.print().ok();
            return ExitCode::from(match e.exit_code() {
                0 => 0,
                _ => 2,
            });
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
    let amqp_url = overmind::amqp::resolve_amqp_url(
        cli.rabbitmq_url
            .as_deref()
            .or_else(|| std::env::var(overmind::amqp::AMQP_URL_ENV).ok().as_deref().map(|_| ""))
            .or(None),
    );
    // The `or_else(...).map(...)` dance above is awkward because env
    // ownership outlives the call only when we keep the String around.
    // Resolve the env explicitly to keep things readable:
    let amqp_url = {
        if let Some(u) = cli.rabbitmq_url {
            u
        } else if let Ok(env_u) = std::env::var(overmind::amqp::AMQP_URL_ENV) {
            overmind::amqp::resolve_amqp_url(Some(&env_u))
        } else {
            overmind::amqp::DEFAULT_AMQP_URL.to_string()
        }
    };
    // Silence the unused-binding warning from the failed first attempt
    // (we keep the explicit block for readability and clarity).
    let _ = amqp_url.is_empty();

    match runtime::WorkerRuntime::run(&cli.id, &amqp_url).await {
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
