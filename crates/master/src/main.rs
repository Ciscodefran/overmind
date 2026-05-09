use std::env;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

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
        Some("master") => {
            // Filled in in Task 3.
            eprintln!("[overmind master] not yet implemented (Task 3)");
            ExitCode::SUCCESS
        }
        Some(_other) => {
            // Filled in in Task 4.
            print_help();
            ExitCode::SUCCESS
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
