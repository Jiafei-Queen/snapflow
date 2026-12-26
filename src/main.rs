mod cli;

use std::time::Instant;

fn main() {
    let process_started = Instant::now();
    if let Err(error) = cli::run(process_started) {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}
