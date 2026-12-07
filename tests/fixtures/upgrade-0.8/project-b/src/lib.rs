//! Upgrade fixture: a small crate whose okf-rs 0.8.0 bundle is the starting
//! point of the OKF 0.3 upgrade tests.

pub mod config;

use config::Config;

/// Parses the configuration in `text` and checks it.
pub fn run(text: &str) -> Result<Config, String> {
    let config = config::parse_config(text)?;
    config.validate()?;
    Ok(config)
}
