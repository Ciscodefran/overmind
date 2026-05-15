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
        /// When set, the worker reads /mnt/overmind/test-marker.txt and
        /// the master compares its content against the local
        /// /srv/overmind copy. Slice 5.
        #[arg(long)]
        assert_nfs: bool,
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
    /// Overwrite <nfs_export>/test-marker.txt with a fresh
    /// "overmind-master-<unix-ts>\n" body and chown 1000:1000 + chmod 0644.
    /// Use this to recover after `rm`ing the marker for an --assert-nfs
    /// test, or any time you want a fresh ts.
    ResetNfsMarker,
    /// Build docker/tracer/Dockerfile and push to
    /// <docker_registry>/overmind/tracer:latest. Run once after install
    /// (install.sh step 11.5 does this automatically) or any time you
    /// want to refresh the tracer image.
    BuildTracer {
        /// Path to the build context (must contain Dockerfile).
        #[arg(long, value_name = "PATH", default_value = "./docker/tracer")]
        context: std::path::PathBuf,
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
        Some(Commands::Master) => run_master(&cli.config),
        Some(Commands::Status) => run_status(&cli.config),
        Some(Commands::SubmitTestJob { worker_id, assert_nfs }) => {
            run_submit_test_job(&cli.config, &worker_id, assert_nfs)
        }
        Some(Commands::BootstrapWorker { worker_id, ssh_identity }) => {
            run_bootstrap_worker(&cli.config, &worker_id, ssh_identity.as_deref())
        }
        Some(Commands::ResetNfsMarker) => run_reset_nfs_marker(&cli.config),
        Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),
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

fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    assert_nfs: bool,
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
    rt.block_on(overmind::submit::submit_test_job(
        &cfg,
        worker_id,
        config_path,
        assert_nfs,
    ))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .try_init();
}

fn run_master(config_path: &std::path::Path) -> ExitCode {
    eprintln!("[overmind master] starting (version {VERSION})");

    // Slice 6 didn't load the config here. Slice 7 needs database_url
    // + rabbitmq_url + heartbeat.*, so we now load + validate up-front
    // and fail with exit 2 on a bad config (matches every other CLI verb).
    // This happens BEFORE init_tracing / signal handlers / tokio runtime
    // so a config error short-circuits cheaply.
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[overmind master] {e}");
            return ExitCode::from(2);
        }
    };
    let hb_cfg = cfg.master.heartbeat.clone().unwrap_or_default();

    init_tracing();
    install_signal_handlers();

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[overmind master] tokio runtime build failed: {e}");
            return ExitCode::from(1);
        }
    };

    rt.block_on(async move {
        let docker = match bollard::Docker::connect_with_unix_defaults() {
            Ok(d) => d,
            Err(e) => {
                tracing::error!("docker engine unreachable on startup: {e:#}");
                return ExitCode::from(1);
            }
        };
        if let Err(e) = overmind::registry::ensure_running(&docker).await {
            tracing::error!("ensuring overmind-registry: {e:#}");
            return ExitCode::from(1);
        }

        let client = match overmind::amqp::AmqpClient::connect(&cfg.master.rabbitmq_url).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("connecting to broker: {e:#}");
                return ExitCode::from(1);
            }
        };
        let ingestor_channel = match client.open_channel().await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("opening ingestor channel: {e:#}");
                return ExitCode::from(1);
            }
        };

        let store = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("opening state DB: {e:#}");
                return ExitCode::from(1);
            }
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

        // Bridge the C-signal-driven STOP atomic onto the watch channel
        // so async tasks can observe shutdown via `changed().await`.
        let shutdown_tx_for_bridge = shutdown_tx.clone();
        tokio::spawn(async move {
            while !STOP.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let _ = shutdown_tx_for_bridge.send(true);
        });

        let ingestor_handle = tokio::spawn(overmind::heartbeat::run_ingestor(
            ingestor_channel,
            store.clone(),
            shutdown_rx.clone(),
        ));
        let reaper_handle = tokio::spawn(overmind::heartbeat::run_reaper(
            store.clone(),
            Duration::from_secs(hb_cfg.reaper_interval_seconds),
            hb_cfg.stale_threshold_seconds,
            shutdown_rx.clone(),
        ));

        eprintln!(
            "[overmind master] heartbeat ingestor + reaper started (interval={}s, threshold={}s); idling until SIGTERM",
            hb_cfg.reaper_interval_seconds, hb_cfg.stale_threshold_seconds
        );
        let _ = io::stderr().flush();

        while !STOP.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let _ = shutdown_tx.send(true);

        eprintln!("[overmind master] received shutdown signal, awaiting tasks");
        let _ = tokio::time::timeout(Duration::from_secs(5), ingestor_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;

        eprintln!("[overmind master] stopping overmind-registry");
        overmind::registry::stop_and_remove(&docker).await;
        eprintln!("[overmind master] clean exit");
        let _ = io::stderr().flush();
        ExitCode::SUCCESS
    })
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

fn run_build_tracer(config_path: &std::path::Path, context: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    init_tracing();
    match overmind::tracer::build_and_push(&cfg, context) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: build-tracer failed: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run_reset_nfs_marker(config_path: &std::path::Path) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    let set_perms = std::env::var("OVERMIND_SKIP_PERMS").is_err();
    match overmind::nfs::reset_marker(&cfg, set_perms) {
        Ok(()) => {
            eprintln!(
                "[overmind] wrote {}",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(
                io::stderr(),
                "error: reset-nfs-marker failed for {}: {e} (need root, or set OVERMIND_SKIP_PERMS=1 to skip chown)",
                overmind::nfs::marker_path(&cfg).display()
            );
            ExitCode::from(1)
        }
    }
}
