//! Upgrade fixture: a small crate whose okf-rs 0.8.0 bundle is the starting
//! point of the OKF 0.3 upgrade tests.

pub mod config;
pub mod legacy;

use config::Config;

/// Parses the configuration in `text`, checks it, and logs the start.
pub fn run(text: &str) -> Result<Config, String> {
    let config = config::parse_config(text)?;
    config.validate()?;
    legacy::log_start(&config.name);
    Ok(config)
}
