use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{CommandFactory, Parser, Subcommand};

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Parser)]
#[command(
    name = "overmind",
    version,
    about = "Overmind master CLI",
    long_about = None,
    disable_help_subcommand = true
)]
struct Cli {
    /// Path to the master config file
    #[arg(
        long,
        value_name = "PATH",
        default_value = overmind::config::DEFAULT_CONFIG_PATH,
        global = true,
    )]
    config: std::path::PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the master daemon (Slice 1 stub: idle until SIGTERM)
    Master,
    /// Load and validate the config, then print it as YAML
    Status,
    /// Publish a test job to the named worker and wait for the reply
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
    },
    /// Bootstrap an Ubuntu worker over SSH (idempotent). Resolves the
    /// worker from --config, scps the worker binary and rendered systemd
    /// unit, and runs scripts/worker-bootstrap.sh remotely.
    BootstrapWorker {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,
        /// Override the SSH private key path. Default: the `overmind`
        /// system user's ~/.ssh/id_ed25519 (resolved via `getent passwd`).
        #[arg(long = "ssh-identity", value_name = "PATH")]
        ssh_identity: Option<std::path::PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap prints errors to stderr and version/help to stdout.
            // Its exit_code mirrors that distinction: 0 for --help/--version,
            // 2 for everything else.
            let code = if e.use_stderr() { 2 } else { 0 };
            e.print().ok();
            return ExitCode::from(code);
        }
    };

    match cli.command {
        None => {
            // Mirror Slice 1/2 behavior: no args → print help, exit 0.
            let mut cmd = Cli::command();
            cmd.print_help().ok();
            println!();
            ExitCode::SUCCESS
        }
        Some(Commands::Master) => run_master(),
        Some(Commands::Status) => run_status(&cli.config),
        Some(Commands::SubmitTestJob { worker_id }) => {
            run_submit_test_job(&cli.config, &worker_id)
        }
        Some(Commands::BootstrapWorker { worker_id, ssh_identity }) => {
            run_bootstrap_worker(&cli.config, &worker_id, ssh_identity.as_deref())
        }
    }
}

fn run_status(path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    match serde_yml::to_string(&cfg) {
        Ok(s) => {
            print!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: failed to serialize config: {e}");
            ExitCode::from(2)
        }
    }
}

fn run_submit_test_job(config_path: &std::path::Path, worker_id: &str) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::submit::submit_test_job(&cfg, worker_id, config_path))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}

fn run_master() -> ExitCode {
    eprintln!("[overmind master] starting (Slice 1 stub, version {VERSION})");
    install_signal_handlers();
    while !STOP.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1000));
    }
    eprintln!("[overmind master] received shutdown signal, exiting cleanly");
    let _ = io::stderr().flush();
    ExitCode::SUCCESS
}

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
    }
}

fn run_bootstrap_worker(
    config_path: &std::path::Path,
    worker_id: &str,
    ssh_identity: Option<&std::path::Path>,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = writeln!(io::stderr(), "overmind: tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };
    rt.block_on(overmind::bootstrap::run_bootstrap(
        &cfg,
        worker_id,
        config_path,
        ssh_identity,
    ))
}
