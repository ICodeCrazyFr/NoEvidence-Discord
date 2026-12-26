use std::env;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Context, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub token: String,
    pub prefix: String,
    pub rules_path: PathBuf,
    pub scan_limit_per_channel: Option<usize>,
    pub channel_delay: Duration,
    pub delete_delay: Duration,
    pub keep_alive_port: Option<u16>,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let get = |key: &str| env::var(key).ok();
        Self::from_lookup(get)
    }

    pub fn from_lookup<F>(lookup: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let token = lookup("DISCORD_BOT_TOKEN")
            .or_else(|| lookup("TOKEN"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .context("Set DISCORD_BOT_TOKEN (or TOKEN) environment variable or in .env file")?;

        let prefix = lookup("BOT_PREFIX")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "$".to_string());

        let rules_path = lookup("DETECTION_RULES_PATH")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("detection_rules.json"));

        let scan_limit_per_channel = match lookup("SCAN_LIMIT_PER_CHANNEL")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            Some(raw) => {
                let limit: usize = raw
                    .parse()
                    .with_context(|| format!("Invalid SCAN_LIMIT_PER_CHANNEL value: '{raw}'"))?;
                if limit == 0 {
                    bail!("SCAN_LIMIT_PER_CHANNEL must be greater than 0");
                }
                Some(limit)
            }
            None => None,
        };

        let channel_delay = parse_duration_secs(
            lookup("CHANNEL_DELAY").as_deref(),
            0.8,
            "CHANNEL_DELAY",
        )?;

        let delete_delay = parse_duration_secs(
            lookup("DELETE_DELAY").as_deref(),
            0.2,
            "DELETE_DELAY",
        )?;

        let keep_alive_port = parse_keep_alive_port(&lookup)?;

        Ok(Self {
            token,
            prefix,
            rules_path,
            scan_limit_per_channel,
            channel_delay,
            delete_delay,
            keep_alive_port,
        })
    }
}

fn parse_duration_secs(raw: Option<&str>, default_secs: f64, var_name: &str) -> Result<Duration> {
    let secs = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => {
            let parsed: f64 = value
                .parse()
                .with_context(|| format!("Invalid {var_name} value: '{value}'"))?;
            if !parsed.is_finite() || parsed < 0.0 {
                bail!("{var_name} must be a non-negative finite number, got '{value}'");
            }
            parsed
        }
        None => default_secs,
    };
    Ok(Duration::from_secs_f64(secs))
}

fn parse_keep_alive_port<F>(lookup: &F) -> Result<Option<u16>>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(raw) = lookup("KEEP_ALIVE_PORT")
        .or_else(|| lookup("PORT"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let port: u16 = raw
            .parse()
            .with_context(|| format!("Invalid KEEP_ALIVE_PORT/PORT value: '{raw}'"))?;
        if port == 0 {
            bail!("KEEP_ALIVE_PORT/PORT must be between 1 and 65535");
        }
        return Ok(Some(port));
    }

    let enabled = lookup("KEEP_ALIVE_ENABLED")
        .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);

    if enabled {
        Ok(Some(8080))
    } else {
        Ok(None)
    }
}
