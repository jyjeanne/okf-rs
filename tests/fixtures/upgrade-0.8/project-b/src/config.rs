//! Configuration parsing.

/// A parsed configuration.
pub struct Config {
    pub name: String,
    pub retries: u32,
}

impl Config {
    /// Checks that the configuration is usable.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() {
            return Err("name is empty".to_string());
        }
        Ok(())
    }
}

/// Parses `key = value` lines into a [`Config`].
pub fn parse_config(text: &str) -> Result<Config, String> {
    let mut name = String::new();
    let mut retries = 3;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "name" => name = value.trim().to_string(),
            "retries" => {
                retries = value
                    .trim()
                    .parse()
                    .map_err(|_| "bad retries".to_string())?
            }
            _ => {}
        }
    }
    Ok(Config { name, retries })
}

/// Parses the old single-line `name:retries` format.
pub fn parse_config_legacy(text: &str) -> Result<Config, String> {
    let (name, retries) = text.split_once(':').ok_or("missing ':'")?;
    parse_config(&format!("name = {name}\nretries = {retries}"))
}

/// Reads the configuration from the `APP_CONFIG` environment variable.
pub fn load_config_from_env() -> Result<Config, String> {
    let text = std::env::var("APP_CONFIG").map_err(|e| e.to_string())?;
    parse_config(&text)
}
