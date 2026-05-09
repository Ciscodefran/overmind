use std::env;
use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") | Some("-V") => {
            println!("overmind {VERSION}");
            ExitCode::SUCCESS
        }
        Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("master") => run_master(),
        Some(other) => {
            let _ = writeln!(io::stderr(), "overmind: unknown subcommand '{other}'");
            print_help();
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "overmind {VERSION}\n\
         USAGE:\n\
         \x20   overmind master       Run the master daemon (Slice 1 stub: idle until SIGTERM)\n\
         \x20   overmind --version    Print version and exit\n\
         \x20   overmind --help       Print this help"
    );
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
