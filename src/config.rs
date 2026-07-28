use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

const DEFAULT_CONFIG_PATH: &str = "/etc/wlan0-bootstrap/config.toml";
const BUILTIN_CONFIG_TOML: &str = include_str!("../configs.toml");

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AppConfig {
    pub interface: InterfaceConfig,
    pub paths: PathsConfig,
    pub ap: ApConfig,
    #[serde(default)]
    pub wifi: WifiPolicy,
    #[serde(default)]
    pub web: WebConfig,
    pub timeouts: TimeoutConfig,
    pub commands: CommandConfig,
    pub ownership: OwnershipConfig,
    #[serde(default)]
    pub platform: PlatformConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InterfaceConfig {
    pub name: String,
    #[serde(default = "default_ap_name")]
    pub ap_name: String,
    #[serde(default = "default_ethernet")]
    pub ethernet: Vec<String>,
    #[serde(default = "default_usb")]
    pub usb: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PathsConfig {
    pub data_dir: PathBuf,
    pub run_dir: PathBuf,
    pub wpa_config: PathBuf,
    pub wpa_ctrl: PathBuf,
    pub hostapd_config: PathBuf,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ApConfig {
    pub ssid_prefix: String,
    pub password: String,
    pub gateway_cidr: String,
    pub bind_addr: String,
    pub dhcp_range: String,
    pub hw_mode: String,
    pub channel: u8,
    pub wpa: u8,
    pub wpa_key_mgmt: String,
    pub wpa_pairwise: String,
    pub rsn_pairwise: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WifiPolicy {
    #[serde(default = "default_true")]
    pub prefer_concurrent: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct WebConfig {
    pub bind_addr: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TimeoutConfig {
    pub scan_seconds: u64,
    pub connect_seconds: u64,
    pub dhcp_seconds: u64,
    pub provisioning_idle_seconds: u64,
    #[serde(default = "default_ap_retain_seconds")]
    pub retain_ap_after_connected_seconds: u64,
    #[serde(default = "default_interface_retry_seconds")]
    pub interface_retry_seconds: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CommandConfig {
    pub wpa_supplicant: String,
    pub hostapd: String,
    pub dnsmasq: String,
    pub ip: String,
    #[serde(default = "default_iw")]
    pub iw: String,
    pub udhcpc: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OwnershipConfig {
    pub force_takeover: bool,
    pub wpa_group: String,
    pub wpa_update_config: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlatformConfig {
    #[serde(default = "default_true")]
    pub auto_driver_quirks: bool,
    #[serde(default = "default_reset_delay_ms")]
    pub ap_mode_reset_delay_ms: u64,
}

fn default_true() -> bool {
    true
}
fn default_ap_name() -> String {
    "wlan0_ap".to_string()
}
fn default_ethernet() -> Vec<String> {
    vec!["eth0".to_string()]
}
fn default_usb() -> Vec<String> {
    vec!["usb0".to_string()]
}
fn default_iw() -> String {
    "iw".to_string()
}
fn default_ap_retain_seconds() -> u64 {
    90
}
fn default_interface_retry_seconds() -> u64 {
    5
}
fn default_reset_delay_ms() -> u64 {
    600
}

impl Default for WifiPolicy {
    fn default() -> Self {
        Self {
            prefer_concurrent: true,
        }
    }
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            auto_driver_quirks: true,
            ap_mode_reset_delay_ms: default_reset_delay_ms(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub config_path: Option<PathBuf>,
}

impl CliOptions {
    pub fn parse() -> Result<Self> {
        let mut args = env::args_os().skip(1);
        let mut config_path = None;
        while let Some(arg) = args.next() {
            if arg == "--config" {
                config_path = Some(PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow!("--config requires a path"))?,
                ));
            } else if arg == "--help" || arg == "-h" {
                println!("usage: wlan0-bootstrap [--config /path/to/config.toml]");
                std::process::exit(0);
            } else if arg == "--version" || arg == "-V" {
                println!("wlan0-bootstrap {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            } else {
                return Err(anyhow!("unknown argument: {:?}", arg));
            }
        }
        Ok(Self { config_path })
    }
}

impl AppConfig {
    pub fn load(options: &CliOptions) -> Result<Self> {
        let config = match &options.config_path {
            Some(path) => Self::load_from_path(path)?,
            None => match Self::load_from_path(Path::new(DEFAULT_CONFIG_PATH)) {
                Ok(config) => config,
                Err(err) if is_not_found(&err) => {
                    tracing::warn!(
                        "config {DEFAULT_CONFIG_PATH} not found; using built-in defaults"
                    );
                    Self::load_from_str(BUILTIN_CONFIG_TOML)?
                }
                Err(err) => return Err(err),
            },
        };
        config.validate()?;
        Ok(config)
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        Self::load_from_str(&content)
            .with_context(|| format!("failed to parse config {}", path.display()))
    }

    pub fn load_from_str(content: &str) -> Result<Self> {
        toml::from_str(content).context("invalid TOML config")
    }

    pub fn web_bind_addr(&self) -> Result<SocketAddr> {
        let value = self.web.bind_addr.as_deref().unwrap_or("0.0.0.0:80");
        SocketAddr::from_str(value).with_context(|| format!("invalid web bind address {value}"))
    }

    pub fn networks_path(&self) -> PathBuf {
        self.paths.data_dir.join("networks.toml")
    }
    pub fn status_path(&self) -> PathBuf {
        self.paths.run_dir.join("status.json")
    }
    pub fn ap_ssid(&self) -> String {
        self.ap.ssid_prefix.clone()
    }

    fn validate(&self) -> Result<()> {
        if self.interface.name.trim().is_empty() {
            return Err(anyhow!("interface.name must not be empty"));
        }
        if self.interface.ap_name.trim().is_empty() {
            return Err(anyhow!("interface.ap_name must not be empty"));
        }
        if self.ap.password.len() < 8 {
            return Err(anyhow!("ap.password must contain at least 8 characters"));
        }
        if self.timeouts.scan_seconds == 0
            || self.timeouts.connect_seconds == 0
            || self.timeouts.dhcp_seconds == 0
            || self.timeouts.provisioning_idle_seconds == 0
            || self.timeouts.interface_retry_seconds == 0
        {
            return Err(anyhow!("all runtime timeouts must be greater than zero"));
        }
        self.web_bind_addr()?;
        Ok(())
    }
}

fn is_not_found(err: &anyhow::Error) -> bool {
    err.chain().any(|source| {
        source
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::NotFound)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_config_defaults_to_concurrent() {
        let config = AppConfig::load_from_str(include_str!("../configs.toml"))
            .expect("built-in config should parse");
        assert!(config.wifi.prefer_concurrent);
        assert_eq!(config.interface.ap_name, "wlan0_ap");
    }
}
