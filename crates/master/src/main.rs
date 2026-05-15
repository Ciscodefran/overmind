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
    /// Print the workers table from the master state DB.
    Status {
        /// Emit JSON instead of the default text table.
        #[arg(long)]
        json: bool,
    },
    /// Load and validate the config, then print it as YAML.
    ///
    /// Pre-Slice-7 `overmind status` did this; in Slice 7 `status` was
    /// rewritten to query the state DB, and this verb preserves the
    /// old behaviour for callers that want a config-validation echo.
    ConfigShow,
    /// Publish a test job to the named worker and wait for the reply.
    /// Three default-on assertions run after the reply arrives (slice 8);
    /// pass the corresponding --no-assert-* flag to opt out.
    SubmitTestJob {
        /// Worker id, must be present in the config's workers[]
        #[arg(value_name = "worker-id")]
        worker_id: String,

        /// Skip the heartbeat freshness check against the state DB.
        #[arg(long = "no-assert-heartbeat", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_heartbeat: bool,

        /// Skip the NFS marker round-trip check (pre/worker/post triple-compare).
        #[arg(long = "no-assert-nfs", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_nfs: bool,

        /// Skip the docker-registry prefix check on the worker-echoed image.
        #[arg(long = "no-assert-registry", action = clap::ArgAction::SetFalse, default_value_t = true)]
        assert_registry: bool,
    },
    /// Run submit-test-job with all assertions against each enabled
    /// worker; exit 0 iff every worker passes. Phase 1 exit criterion.
    #[command(name = "verify-phase-1")]
    VerifyPhase1 {
        /// Workers to verify. Default: all enabled workers in --config.
        #[arg(value_name = "worker-id")]
        worker_ids: Vec<String>,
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
        Some(Commands::Status { json }) => run_status(&cli.config, json),
        Some(Commands::ConfigShow) => run_config_show(&cli.config),
        Some(Commands::SubmitTestJob {
            worker_id,
            assert_heartbeat,
            assert_nfs,
            assert_registry,
        }) => run_submit_test_job(
            &cli.config,
            &worker_id,
            overmind::verify::AssertionOpts {
                heartbeat: assert_heartbeat,
                nfs: assert_nfs,
                registry: assert_registry,
            },
        ),
        Some(Commands::VerifyPhase1 { worker_ids }) => run_verify_phase_1(&cli.config, &worker_ids),
        Some(Commands::BootstrapWorker {
            worker_id,
            ssh_identity,
        }) => run_bootstrap_worker(&cli.config, &worker_id, ssh_identity.as_deref()),
        Some(Commands::ResetNfsMarker) => run_reset_nfs_marker(&cli.config),
        Some(Commands::BuildTracer { context }) => run_build_tracer(&cli.config, &context),
    }
}

fn run_config_show(path: &std::path::Path) -> ExitCode {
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

fn run_status(config_path: &std::path::Path, as_json: bool) -> ExitCode {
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
    rt.block_on(async move {
        let store =
            match overmind::state::StateStore::open_read_only(&cfg.master.database_url).await {
                Ok(s) => s,
                Err(overmind::state::StoreError::Missing { path }) => {
                    let _ = writeln!(
                        io::stderr(),
                        "error: state DB {} does not exist — has 'overmind master' run yet?",
                        path.display()
                    );
                    return ExitCode::from(2);
                }
                Err(overmind::state::StoreError::Other(e)) => {
                    let _ = writeln!(io::stderr(), "error: opening state DB: {e:#}");
                    return ExitCode::from(1);
                }
            };
        let rows = match store.list_workers().await {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(io::stderr(), "error: reading state DB: {e:#}");
                return ExitCode::from(1);
            }
        };
        if as_json {
            print_status_json(&rows)
        } else {
            print_status_table(&rows)
        }
    })
}

fn print_status_json(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    use serde_json::{json, Value};
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let payload: Value = serde_json::from_str(&r.last_payload).unwrap_or(Value::Null);
            json!({
                "id": r.id,
                "last_seen_at": r.last_seen_at,
                "stale": r.stale,
                "lanes": payload.get("lanes").cloned().unwrap_or(Value::Null),
                "host": payload.get("host").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    match serde_json::to_string(&Value::Array(out)) {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let _ = writeln!(io::stderr(), "error: encoding JSON: {e}");
            ExitCode::from(1)
        }
    }
}

fn print_status_table(rows: &[overmind::state::WorkerRow]) -> ExitCode {
    if rows.is_empty() {
        println!("(no workers have reported yet)");
        return ExitCode::SUCCESS;
    }
    println!(
        "{:<10}  {:<18}  {:<5}  {:<22}  {:<6}  {:<7}  {:<8}",
        "ID", "LAST_SEEN", "STALE", "LANES", "CPU%", "MEM_GB", "DISK_GB"
    );
    for r in rows {
        let payload: serde_json::Value =
            serde_json::from_str(&r.last_payload).unwrap_or(serde_json::Value::Null);
        let lanes_summary = lanes_short(&payload);
        let (cpu, mem, disk) = host_metrics_for_display(&payload);
        let last_seen = humanize_last_seen(&r.last_seen_at);
        let stale_str = if r.stale { "true" } else { "false" };
        println!(
            "{:<10}  {:<18}  {:<5}  {:<22}  {:<6.1}  {:<7.2}  {:<8.1}",
            r.id, last_seen, stale_str, lanes_summary, cpu, mem, disk
        );
    }
    ExitCode::SUCCESS
}

fn lanes_short(payload: &serde_json::Value) -> String {
    let lanes = match payload.get("lanes").and_then(|v| v.as_array()) {
        Some(l) => l,
        None => return "?".to_string(),
    };
    lanes
        .iter()
        .map(|l| {
            let id = l.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
            let state = l.get("state").and_then(|v| v.as_str()).unwrap_or("?");
            let job = l.get("job_id").and_then(|v| v.as_str());
            match job {
                Some(j) => format!("{id}:{state}({j})"),
                None => format!("{id}:{state}"),
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn host_metrics_for_display(payload: &serde_json::Value) -> (f64, f64, f64) {
    let host = payload.get("host");
    let cpu = host
        .and_then(|h| h.get("cpu_pct"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let mem = host
        .and_then(|h| h.get("mem_used_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let disk = host
        .and_then(|h| h.get("disk_free_gb"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    (cpu, mem, disk)
}

fn humanize_last_seen(rfc3339: &str) -> String {
    let parsed = match chrono::DateTime::parse_from_rfc3339(rfc3339) {
        Ok(dt) => dt.with_timezone(&chrono::Utc),
        Err(_) => return rfc3339.to_string(),
    };
    let now = chrono::Utc::now();
    let elapsed = now.signed_duration_since(parsed);
    let secs = elapsed.num_seconds();
    if (0..60).contains(&secs) {
        format!("{secs}s ago")
    } else if secs >= 60 && secs < 3600 {
        format!("{}m {}s ago", secs / 60, secs % 60)
    } else {
        rfc3339.to_string()
    }
}

fn run_submit_test_job(
    config_path: &std::path::Path,
    worker_id: &str,
    opts: overmind::verify::AssertionOpts,
) -> ExitCode {
    let cfg = match overmind::config::load_from_path(config_path) {
        Ok(c) => c,
        Err(e) => {
            let _ = writeln!(io::stderr(), "{e}");
            return ExitCode::from(2);
        }
    };
    // D14: CLI-layer exit-2 gate. MUST run before submit_with_assertions.
    match cfg.find_worker(worker_id) {
        None => {
            let _ = writeln!(
                io::stderr(),
                "error: unknown worker-id '{worker_id}' in {}",
                config_path.display()
            );
            return ExitCode::from(2);
        }
        Some(w) if !w.enabled => {
            let _ = writeln!(
                io::stderr(),
                "error: worker '{worker_id}' is disabled in {}",
                config_path.display()
            );
            return ExitCode::from(2);
        }
        Some(_) => {}
    }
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
    rt.block_on(async move {
        let report = overmind::verify::submit_with_assertions(&cfg, worker_id, opts).await;
        overmind::verify::render_one(&report);
        if report.passed() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        }
    })
}

fn run_verify_phase_1(config_path: &std::path::Path, worker_ids: &[String]) -> ExitCode {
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
    rt.block_on(overmind::verify::verify_phase_1(
        &cfg,
        worker_ids,
        config_path,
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
                overmind::registry::stop_and_remove(&docker).await;
                return ExitCode::from(1);
            }
        };
        let ingestor_channel = match client.open_channel_no_confirms().await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("opening ingestor channel: {e:#}");
                overmind::registry::stop_and_remove(&docker).await;
                return ExitCode::from(1);
            }
        };

        let store = match overmind::state::StateStore::open(&cfg.master.database_url).await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("opening state DB: {e:#}");
                overmind::registry::stop_and_remove(&docker).await;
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

        // Idle until SIGTERM OR the ingestor exits prematurely. If the
        // ingestor returns before shutdown is signaled (broker disconnect,
        // consumer stream None/Err) the daemon would otherwise keep
        // running with no observability into worker liveness — every
        // worker would silently go stale forever. Exit non-zero so
        // systemd's `Restart=on-failure` (already set in
        // overmind.service) restarts the whole master and re-runs the
        // AMQP+state bootstrap path.
        let mut ingestor_failed = false;
        loop {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            if ingestor_handle.is_finished() {
                tracing::error!(
                    "heartbeat ingestor exited unexpectedly (broker disconnect?); failing daemon for systemd restart"
                );
                ingestor_failed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(1000)).await;
        }
        let _ = shutdown_tx.send(true);

        eprintln!("[overmind master] received shutdown signal, awaiting tasks");
        let _ = tokio::time::timeout(Duration::from_secs(5), ingestor_handle).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), reaper_handle).await;

        eprintln!("[overmind master] stopping overmind-registry");
        overmind::registry::stop_and_remove(&docker).await;
        if ingestor_failed {
            eprintln!("[overmind master] exiting non-zero (ingestor failure) — systemd will restart");
            let _ = io::stderr().flush();
            ExitCode::from(1)
        } else {
            eprintln!("[overmind master] clean exit");
            let _ = io::stderr().flush();
            ExitCode::SUCCESS
        }
    })
}

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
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
