use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

const DEFAULT_CONFIG_PATH: &str = "/userdata/wlan0-bootstrap/config.toml";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AppConfig {
    pub interface: InterfaceConfig,
    pub paths: PathsConfig,
    pub ap: ApConfig,
    #[serde(default)]
    pub business_ap: BusinessApConfig,
    #[serde(default)]
    pub network_policy: NetworkPolicyConfig,
    #[serde(default)]
    pub control: ControlConfig,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub provisioning: ProvisioningConfig,
    pub timeouts: TimeoutConfig,
    pub commands: CommandConfig,
    pub ownership: OwnershipConfig,
    #[serde(default)]
    pub platform: PlatformConfig,
    #[serde(default)]
    pub discovery: DiscoveryConfig,
    #[serde(default)]
    pub services: Vec<ServiceConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InterfaceConfig {
    pub name: String,
    #[serde(default = "default_ap_interface_name")]
    pub ap_name: String,
    #[serde(default = "default_ethernet_interfaces")]
    pub ethernet: Vec<String>,
    #[serde(default = "default_usb_interfaces")]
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
pub struct BusinessApConfig {
    pub ssid: String,
    pub password: String,
    pub gateway_cidr: String,
    pub dhcp_range: String,
    pub hw_mode: String,
    pub channel: u8,
    pub wpa: u8,
    pub wpa_key_mgmt: String,
    pub wpa_pairwise: String,
    pub rsn_pairwise: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NetworkPolicyConfig {
    pub sta_enabled: bool,
    pub business_ap_enabled: bool,
    pub provision_on_sta_failure: bool,
    pub allow_provisioning_tdm_fallback: bool,
    pub lease_max_ttl_seconds: u64,
    pub observer_interval_seconds: u64,
    pub interface_priority: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ControlConfig {
    pub group: String,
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
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CommandConfig {
    pub wpa_supplicant: String,
    pub hostapd: String,
    pub dnsmasq: String,
    pub ip: String,
    #[serde(default = "default_iw_command")]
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
pub struct ProvisioningConfig {
    pub concurrent_ap_sta_enabled: bool,
    pub retain_ap_after_connected_seconds: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PlatformConfig {
    pub auto_driver_quirks: bool,
    pub ap_mode_reset_delay_ms: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DiscoveryConfig {
    pub mdns_enabled: bool,
    pub hostname_prefix: String,
    pub hostname: String,
    #[serde(default)]
    pub device_id: String,
    pub http_service_enabled: bool,
    pub http_service_type: String,
    pub http_service_name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServiceConfig {
    pub id: String,
    pub name: String,
    pub port: u16,
    #[serde(default = "default_service_path")]
    pub path: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub adb_forward_port: Option<u16>,
    #[serde(default)]
    pub health: ServiceHealthConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthCheckKind {
    Http,
    Tcp,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ServiceHealthConfig {
    pub kind: HealthCheckKind,
    pub path: String,
    pub method: String,
    pub success_status_min: u16,
    pub success_status_max: u16,
    pub interval_seconds: u64,
    pub timeout_ms: u64,
}

fn default_ap_interface_name() -> String {
    "wlan0_ap".to_string()
}

fn default_ethernet_interfaces() -> Vec<String> {
    vec!["eth0".to_string()]
}

fn default_usb_interfaces() -> Vec<String> {
    vec!["usb0".to_string()]
}

fn default_service_path() -> String {
    "/".to_string()
}

fn default_iw_command() -> String {
    "iw".to_string()
}

impl Default for BusinessApConfig {
    fn default() -> Self {
        Self {
            ssid: "wlan0-business".to_string(),
            password: "12345678".to_string(),
            gateway_cidr: "192.168.5.1/24".to_string(),
            dhcp_range: "192.168.5.100,192.168.5.200,12h".to_string(),
            hw_mode: "g".to_string(),
            channel: 6,
            wpa: 2,
            wpa_key_mgmt: "WPA-PSK".to_string(),
            wpa_pairwise: "CCMP".to_string(),
            rsn_pairwise: "CCMP".to_string(),
        }
    }
}

impl Default for NetworkPolicyConfig {
    fn default() -> Self {
        Self {
            sta_enabled: true,
            business_ap_enabled: true,
            provision_on_sta_failure: true,
            allow_provisioning_tdm_fallback: true,
            lease_max_ttl_seconds: 3600,
            observer_interval_seconds: 5,
            interface_priority: vec![
                "business_ap".to_string(),
                "provisioning_ap".to_string(),
                "ethernet".to_string(),
                "usb".to_string(),
                "station".to_string(),
            ],
        }
    }
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            group: "root".to_string(),
        }
    }
}

impl Default for ProvisioningConfig {
    fn default() -> Self {
        Self {
            concurrent_ap_sta_enabled: true,
            retain_ap_after_connected_seconds: 90,
        }
    }
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            auto_driver_quirks: true,
            ap_mode_reset_delay_ms: 600,
        }
    }
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            mdns_enabled: true,
            hostname_prefix: "wlan-bootstrap".to_string(),
            hostname: String::new(),
            device_id: String::new(),
            http_service_enabled: true,
            http_service_type: "_http._tcp.local.".to_string(),
            http_service_name: "wlan bootstrap".to_string(),
        }
    }
}

impl Default for ServiceHealthConfig {
    fn default() -> Self {
        Self {
            kind: HealthCheckKind::Tcp,
            path: "/health".to_string(),
            method: "GET".to_string(),
            success_status_min: 200,
            success_status_max: 399,
            interval_seconds: 10,
            timeout_ms: 2000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub config_path: Option<PathBuf>,
    pub command: CliCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Run,
    Help,
    Version,
    AccessInfo,
    NetworkStatus,
    BusinessAp { enabled: bool, persist: bool },
    Provisioning { enabled: bool },
    Sta { enabled: bool, persist: bool },
    LeaseAcquire { purpose: String, ttl_seconds: u64 },
    LeaseRenew { lease_id: String, ttl_seconds: u64 },
    LeaseRelease { lease_id: String },
}

impl CliOptions {
    pub fn parse() -> Result<Self> {
        Self::parse_from(env::args_os().skip(1))
    }

    pub fn parse_from<I, S>(args: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        let mut config_path = None;
        let mut positional = Vec::new();
        let mut temporary = false;
        let mut args = args.into_iter().map(Into::into);

        while let Some(arg) = args.next() {
            if arg == "--config" {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--config requires a path"))?;
                config_path = Some(PathBuf::from(value));
            } else if arg == "--temporary" {
                temporary = true;
            } else {
                positional.push(arg.to_string_lossy().into_owned());
            }
        }

        let command = parse_command(&positional, temporary)?;
        Ok(Self {
            config_path,
            command,
        })
    }

    pub fn print_help() {
        println!(
            "usage: wlan0-bootstrap [--config PATH] [COMMAND]\n\n\
             Commands:\n\
               -i, --info                         Print continuously updated access information\n\
               network status                     Query desired/observed network state\n\
               ap business start|stop [--temporary]\n\
               ap provisioning start|stop\n\
               sta enable|disable [--temporary]\n\
               sta lease acquire PURPOSE TTL\n\
               sta lease renew LEASE_ID TTL\n\
               sta lease release LEASE_ID\n\
               -h, --help                         Show this help\n\
               -v, --version                      Show version"
        );
    }
}

fn parse_command(args: &[String], temporary: bool) -> Result<CliCommand> {
    match args {
        [] => Ok(CliCommand::Run),
        [flag] if flag == "-h" || flag == "--help" => Ok(CliCommand::Help),
        [flag] if flag == "-v" || flag == "--version" => Ok(CliCommand::Version),
        [flag] if flag == "-i" || flag == "--info" => Ok(CliCommand::AccessInfo),
        [network, status] if network == "network" && status == "status" => {
            Ok(CliCommand::NetworkStatus)
        }
        [ap, role, action] if ap == "ap" && role == "business" => Ok(CliCommand::BusinessAp {
            enabled: parse_start_stop(action)?,
            persist: !temporary,
        }),
        [ap, role, action] if ap == "ap" && role == "provisioning" => {
            Ok(CliCommand::Provisioning {
                enabled: parse_start_stop(action)?,
            })
        }
        [sta, action] if sta == "sta" && matches!(action.as_str(), "enable" | "disable") => {
            Ok(CliCommand::Sta {
                enabled: action == "enable",
                persist: !temporary,
            })
        }
        [sta, lease, action, purpose, ttl]
            if sta == "sta" && lease == "lease" && action == "acquire" =>
        {
            Ok(CliCommand::LeaseAcquire {
                purpose: purpose.clone(),
                ttl_seconds: parse_ttl(ttl)?,
            })
        }
        [sta, lease, action, lease_id, ttl]
            if sta == "sta" && lease == "lease" && action == "renew" =>
        {
            Ok(CliCommand::LeaseRenew {
                lease_id: lease_id.clone(),
                ttl_seconds: parse_ttl(ttl)?,
            })
        }
        [sta, lease, action, lease_id]
            if sta == "sta" && lease == "lease" && action == "release" =>
        {
            Ok(CliCommand::LeaseRelease {
                lease_id: lease_id.clone(),
            })
        }
        _ => Err(anyhow!("unknown command; run --help for usage")),
    }
}

fn parse_start_stop(value: &str) -> Result<bool> {
    match value {
        "start" => Ok(true),
        "stop" => Ok(false),
        _ => Err(anyhow!("expected start or stop")),
    }
}

fn parse_ttl(value: &str) -> Result<u64> {
    let ttl = value
        .parse::<u64>()
        .with_context(|| format!("invalid TTL {value}"))?;
    if ttl == 0 {
        return Err(anyhow!("TTL must be greater than zero"));
    }
    Ok(ttl)
}

impl AppConfig {
    pub fn load(options: &CliOptions) -> Result<Self> {
        let path = options
            .config_path
            .as_deref()
            .unwrap_or_else(|| Path::new(DEFAULT_CONFIG_PATH));
        let config = Self::load_from_path(path)?;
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

    pub fn bind_addr(&self) -> Result<SocketAddr> {
        SocketAddr::from_str(&self.ap.bind_addr)
            .with_context(|| format!("invalid AP bind address {}", self.ap.bind_addr))
    }

    pub fn web_bind_addr(&self) -> Result<SocketAddr> {
        if let Some(bind_addr) = self
            .web
            .bind_addr
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            return SocketAddr::from_str(bind_addr)
                .with_context(|| format!("invalid web bind address {bind_addr}"));
        }
        let ap_addr = self.bind_addr()?;
        Ok(SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            ap_addr.port(),
        ))
    }

    pub fn networks_path(&self) -> PathBuf {
        self.paths.data_dir.join("networks.toml")
    }

    pub fn desired_state_path(&self) -> PathBuf {
        self.paths.data_dir.join("desired-state.json")
    }

    pub fn access_info_path(&self) -> PathBuf {
        self.paths.data_dir.join("access.json")
    }

    pub fn access_text_path(&self) -> PathBuf {
        self.paths.data_dir.join("access.txt")
    }

    pub fn status_path(&self) -> PathBuf {
        self.paths.run_dir.join("status.json")
    }

    pub fn event_socket_path(&self) -> PathBuf {
        self.paths.run_dir.join("events.sock")
    }

    pub fn control_socket_path(&self) -> PathBuf {
        self.paths.run_dir.join("control.sock")
    }

    fn validate(&self) -> Result<()> {
        if self.interface.name.trim().is_empty() || self.interface.ap_name.trim().is_empty() {
            return Err(anyhow!("interface names must not be empty"));
        }
        if self.ap.password.len() < 8 {
            return Err(anyhow!("ap.password must contain at least 8 characters"));
        }
        if self.network_policy.lease_max_ttl_seconds == 0
            || self.network_policy.observer_interval_seconds == 0
        {
            return Err(anyhow!(
                "network policy intervals must be greater than zero"
            ));
        }
        if self.timeouts.scan_seconds == 0
            || self.timeouts.connect_seconds == 0
            || self.timeouts.dhcp_seconds == 0
        {
            return Err(anyhow!("timeouts must be greater than zero"));
        }
        if self.discovery.mdns_enabled && self.discovery.hostname_prefix.trim().is_empty() {
            return Err(anyhow!("discovery.hostname_prefix must not be empty"));
        }
        if self.discovery.http_service_enabled
            && !self.discovery.http_service_type.ends_with(".local.")
        {
            return Err(anyhow!(
                "discovery.http_service_type must be a fully qualified .local. service type"
            ));
        }
        if self
            .services
            .iter()
            .filter(|service| service.primary)
            .count()
            > 1
        {
            return Err(anyhow!(
                "only one [[services]] entry can set primary = true"
            ));
        }
        let mut service_ids = HashSet::new();
        for service in &self.services {
            if service.id.trim().is_empty() || service.name.trim().is_empty() || service.port == 0 {
                return Err(anyhow!("service id, name and port must be valid"));
            }
            if !service_ids.insert(service.id.as_str()) {
                return Err(anyhow!("services.id must be unique"));
            }
            if !service.path.starts_with('/') || !service.health.path.starts_with('/') {
                return Err(anyhow!("service and health paths must start with '/'"));
            }
            if service.health.interval_seconds == 0 || service.health.timeout_ms == 0 {
                return Err(anyhow!(
                    "service health intervals must be greater than zero"
                ));
            }
            if service.health.success_status_min > service.health.success_status_max {
                return Err(anyhow!("service health success status range is invalid"));
            }
        }
        self.bind_addr()?;
        let web_addr = self.web_bind_addr()?;
        if web_addr.port() == 0 || !web_addr.ip().is_unspecified() {
            return Err(anyhow!(
                "web.bind_addr must use a wildcard address and nonzero port"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> AppConfig {
        AppConfig::load_from_str(include_str!("../configs.toml")).expect("config should parse")
    }

    #[test]
    fn old_configs_keep_legacy_defaults() {
        let text = include_str!("../configs.toml")
            .replace("[business_ap]", "[unused_business_ap]")
            .replace("[network_policy]", "[unused_network_policy]")
            .replace("[control]", "[unused_control]");
        let config = AppConfig::load_from_str(&text).expect("old config should parse");

        assert_eq!(config.interface.ap_name, "wlan0_ap");
        assert!(config.network_policy.sta_enabled);
        assert!(config.network_policy.business_ap_enabled);
    }

    #[test]
    fn derived_paths_include_v2_control_and_desired_state() {
        let config = valid_config();
        assert_eq!(
            config.control_socket_path(),
            PathBuf::from("/run/wlan0-bootstrap/control.sock")
        );
        assert_eq!(
            config.desired_state_path(),
            PathBuf::from("/userdata/wlan0-bootstrap/desired-state.json")
        );
    }

    #[test]
    fn cli_parses_network_and_lease_commands() {
        let status = CliOptions::parse_from(["network", "status"]).expect("status parses");
        assert_eq!(status.command, CliCommand::NetworkStatus);

        let lease =
            CliOptions::parse_from(["sta", "lease", "acquire", "ota", "60"]).expect("lease parses");
        assert_eq!(
            lease.command,
            CliCommand::LeaseAcquire {
                purpose: "ota".to_string(),
                ttl_seconds: 60,
            }
        );
    }

    #[test]
    fn service_health_supports_http_configuration() {
        let mut config = valid_config();
        config.services[0].health.kind = HealthCheckKind::Http;
        config.services[0].health.path = "/ready".to_string();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn default_config_includes_device_ota_ui() {
        let config = valid_config();
        let service = config
            .services
            .iter()
            .find(|service| service.id == "device-ota")
            .expect("device OTA service should exist");

        assert_eq!(service.port, 18081);
        assert_eq!(service.path, "/ui/");
        assert!(matches!(service.health.kind, HealthCheckKind::Http));
        assert_eq!(service.health.path, "/ui/");
    }

    #[test]
    fn deprecated_ap_session_fields_do_not_reject_config() {
        let mut config = valid_config();
        config.business_ap.password = "x".to_string();
        config.timeouts.provisioning_idle_seconds = 0;
        config.network_policy.provision_on_sta_failure = true;
        config.network_policy.allow_provisioning_tdm_fallback = true;
        config.provisioning.retain_ap_after_connected_seconds = 999;

        assert!(config.validate().is_ok());
    }
}
