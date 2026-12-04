//! Start-up logging kept for older callers. State B deletes this file.

/// Prints a start banner for `name`.
pub fn log_start(name: &str) {
    println!("{}", banner(name));
}

fn banner(name: &str) -> String {
    format!("starting {name}")
}
