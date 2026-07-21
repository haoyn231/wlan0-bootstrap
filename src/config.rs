use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::env;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;

const DEFAULT_CONFIG_PATH: &str = "/persist/wlan0-bootstrap/config.toml";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AppConfig {
    pub interface: InterfaceConfig,
    pub paths: PathsConfig,
    pub ap: ApConfig,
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
}

fn default_ap_interface_name() -> String {
    "wlan0_ap".to_string()
}

fn default_service_path() -> String {
    "/".to_string()
}

fn default_iw_command() -> String {
    "iw".to_string()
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

#[derive(Debug, Clone)]
pub struct CliOptions {
    pub config_path: Option<PathBuf>,
    pub command: CliCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliCommand {
    Run,
    Help,
    Version,
    AccessInfo,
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
        let mut command = CliCommand::Run;
        let mut args = args.into_iter().map(Into::into);

        while let Some(arg) = args.next() {
            if arg == "--config" {
                let value = args
                    .next()
                    .ok_or_else(|| anyhow!("--config requires a path"))?;
                config_path = Some(PathBuf::from(value));
                continue;
            }

            if arg == "--help" || arg == "-h" {
                command = set_command(command, CliCommand::Help)?;
                continue;
            }

            if arg == "--version" || arg == "-v" {
                command = set_command(command, CliCommand::Version)?;
                continue;
            }

            if arg == "--info" || arg == "-i" {
                command = set_command(command, CliCommand::AccessInfo)?;
                continue;
            }

            return Err(anyhow!("unknown argument: {:?}", arg));
        }

        Ok(Self {
            config_path,
            command,
        })
    }

    pub fn print_help() {
        println!(
            "usage: wlan0-bootstrap [OPTIONS]\n\n  -h, --help                 Show this help\n  -v, --version              Show version\n  -i, --info                 Print persisted service access information\n      --config <PATH>        Use config file"
        );
    }
}

fn set_command(current: CliCommand, next: CliCommand) -> Result<CliCommand> {
    if current != CliCommand::Run && current != next {
        return Err(anyhow!("only one command flag can be used at a time"));
    }
    Ok(next)
}

impl AppConfig {
    pub fn load(options: &CliOptions) -> Result<Self> {
        // 量产配置必须来自独立 persist 分区。缺失或损坏时直接失败，
        // 避免服务在未挂载 persist 时静默使用另一份默认配置。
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
                .with_context(|| format!("invalid web bind address {}", bind_addr));
        }

        let ap_addr = self.bind_addr()?;
        Ok(SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            ap_addr.port(),
        ))
    }

    pub fn networks_path(&self) -> PathBuf {
        // 已知网络属于持久化数据，放在 data_dir 下，适配只读 rootfs 的 Buildroot 设备。
        self.paths.data_dir.join("networks.toml")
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

    fn validate(&self) -> Result<()> {
        // 配置校验只检查会导致启动失败或死循环的硬约束。
        // 具体命令是否存在、接口是否存在由 preflight 在运行环境中检查。
        if self.interface.name.trim().is_empty() {
            return Err(anyhow!("interface.name must not be empty"));
        }
        if self.interface.ap_name.trim().is_empty() {
            return Err(anyhow!("interface.ap_name must not be empty"));
        }
        if self.ap.password.len() < 8 {
            return Err(anyhow!("ap.password must contain at least 8 characters"));
        }
        if self.timeouts.scan_seconds == 0 {
            return Err(anyhow!("timeouts.scan_seconds must be greater than zero"));
        }
        if self.timeouts.connect_seconds == 0 {
            return Err(anyhow!(
                "timeouts.connect_seconds must be greater than zero"
            ));
        }
        if self.timeouts.dhcp_seconds == 0 {
            return Err(anyhow!("timeouts.dhcp_seconds must be greater than zero"));
        }
        if self.timeouts.provisioning_idle_seconds == 0 {
            return Err(anyhow!(
                "timeouts.provisioning_idle_seconds must be greater than zero"
            ));
        }
        if self.discovery.mdns_enabled && self.discovery.hostname_prefix.trim().is_empty() {
            return Err(anyhow!("discovery.hostname_prefix must not be empty"));
        }
        if !self.discovery.device_id.trim().is_empty()
            && !self
                .discovery
                .device_id
                .chars()
                .any(|ch| ch.is_ascii_alphanumeric())
        {
            return Err(anyhow!(
                "discovery.device_id must contain at least one ASCII letter or digit"
            ));
        }
        if self.discovery.http_service_enabled
            && !self.discovery.http_service_type.ends_with(".local.")
        {
            return Err(anyhow!(
                "discovery.http_service_type must be a fully qualified .local. service type"
            ));
        }
        let primary_services = self
            .services
            .iter()
            .filter(|service| service.primary)
            .count();
        if primary_services > 1 {
            return Err(anyhow!(
                "only one [[services]] entry can set primary = true"
            ));
        }
        for service in &self.services {
            if service.id.trim().is_empty() {
                return Err(anyhow!("services.id must not be empty"));
            }
            if service.name.trim().is_empty() {
                return Err(anyhow!("services.name must not be empty"));
            }
            if service.port == 0 {
                return Err(anyhow!("services.port must be greater than zero"));
            }
            if !service.path.starts_with('/') {
                return Err(anyhow!("services.path must start with '/'"));
            }
        }
        self.bind_addr()?;
        let web_addr = self.web_bind_addr()?;
        if web_addr.port() == 0 {
            return Err(anyhow!("web.bind_addr port must be greater than zero"));
        }
        if !web_addr.ip().is_unspecified() {
            return Err(anyhow!(
                "web.bind_addr must use a wildcard address for process-lifetime access"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_config() -> AppConfig {
        AppConfig::load_from_str(
            r#"
[interface]
name = "wlan0"

[paths]
data_dir = "/persist/wlan0-bootstrap"
run_dir = "/run/wlan0-bootstrap"
wpa_config = "/run/wlan0-bootstrap/wpa_supplicant.conf"
wpa_ctrl = "/run/wpa_supplicant"
hostapd_config = "/run/wlan0-bootstrap/hostapd.conf"

[ap]
ssid_prefix = "wlan0-bootstrap"
password = "change-me"
gateway_cidr = "192.168.4.1/24"
bind_addr = "192.168.4.1:80"
dhcp_range = "192.168.4.100,192.168.4.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"

[timeouts]
scan_seconds = 10
connect_seconds = 30
dhcp_seconds = 20
provisioning_idle_seconds = 600

[commands]
wpa_supplicant = "wpa_supplicant"
hostapd = "hostapd"
dnsmasq = "dnsmasq"
ip = "ip"
iw = "iw"
udhcpc = "udhcpc"

[ownership]
force_takeover = false
wpa_group = "netdev"
wpa_update_config = false

[discovery]
mdns_enabled = true
hostname_prefix = "wlan-bootstrap"
hostname = ""
device_id = ""
http_service_enabled = true
http_service_type = "_http._tcp.local."
http_service_name = "wlan bootstrap"
"#,
        )
        .expect("test config should parse")
    }

    #[test]
    fn old_configs_derive_wildcard_web_bind_from_ap_port() {
        let config = valid_config();

        assert_eq!(
            config.web_bind_addr().unwrap(),
            SocketAddr::from_str("0.0.0.0:80").unwrap()
        );
    }

    #[test]
    fn explicit_web_bind_addr_is_used() {
        let mut config = valid_config();
        config.web.bind_addr = Some("[::]:8080".to_string());

        assert_eq!(
            config.web_bind_addr().unwrap(),
            SocketAddr::from_str("[::]:8080").unwrap()
        );
    }

    #[test]
    fn validate_rejects_invalid_zero_or_non_wildcard_web_bind_addr() {
        let mut config = valid_config();
        config.web.bind_addr = Some("not-an-address".to_string());
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config.web.bind_addr = Some("0.0.0.0:0".to_string());
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config.web.bind_addr = Some("192.168.100.1:80".to_string());
        assert!(config.validate().is_err());
    }

    #[test]
    fn validate_rejects_zero_runtime_timeouts() {
        let mut config = valid_config();
        config.timeouts.dhcp_seconds = 0;
        assert!(config.validate().is_err());

        let mut config = valid_config();
        config.timeouts.provisioning_idle_seconds = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn derived_paths_use_configured_directories() {
        let config = valid_config();

        assert_eq!(
            config.networks_path(),
            PathBuf::from("/persist/wlan0-bootstrap/networks.toml")
        );
        assert_eq!(
            config.access_info_path(),
            PathBuf::from("/persist/wlan0-bootstrap/access.json")
        );
        assert_eq!(
            config.access_text_path(),
            PathBuf::from("/persist/wlan0-bootstrap/access.txt")
        );
        assert_eq!(
            config.status_path(),
            PathBuf::from("/run/wlan0-bootstrap/status.json")
        );
        assert_eq!(
            config.event_socket_path(),
            PathBuf::from("/run/wlan0-bootstrap/events.sock")
        );
    }

    #[test]
    fn discovery_defaults_are_enabled() {
        let config = AppConfig::load_from_str(
            r#"
[interface]
name = "wlan0"

[paths]
data_dir = "/persist/wlan0-bootstrap"
run_dir = "/run/wlan0-bootstrap"
wpa_config = "/run/wlan0-bootstrap/wpa_supplicant.conf"
wpa_ctrl = "/run/wpa_supplicant"
hostapd_config = "/run/wlan0-bootstrap/hostapd.conf"

[ap]
ssid_prefix = "wlan0-bootstrap"
password = "change-me"
gateway_cidr = "192.168.4.1/24"
bind_addr = "192.168.4.1:80"
dhcp_range = "192.168.4.100,192.168.4.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"

[timeouts]
scan_seconds = 10
connect_seconds = 30
dhcp_seconds = 20
provisioning_idle_seconds = 600

[commands]
wpa_supplicant = "wpa_supplicant"
hostapd = "hostapd"
dnsmasq = "dnsmasq"
ip = "ip"
iw = "iw"
udhcpc = "udhcpc"

[ownership]
force_takeover = false
wpa_group = "netdev"
wpa_update_config = false
"#,
        )
        .expect("config without discovery should parse");

        assert!(config.discovery.mdns_enabled);
        assert_eq!(config.discovery.hostname_prefix, "wlan-bootstrap");
        assert_eq!(config.discovery.device_id, "");
        assert_eq!(config.discovery.http_service_type, "_http._tcp.local.");
    }

    #[test]
    fn old_configs_get_concurrent_ap_defaults() {
        let config = valid_config();

        assert_eq!(config.interface.ap_name, "wlan0_ap");
        assert!(config.provisioning.concurrent_ap_sta_enabled);
        assert_eq!(config.provisioning.retain_ap_after_connected_seconds, 90);
        assert!(config.services.is_empty());
    }

    #[test]
    fn service_config_supports_optional_query() {
        let toml_str = r#"
[interface]
name = "wlan0"
ap_name = "wlan0_ap"

[paths]
data_dir = "/persist/wlan0-bootstrap"
run_dir = "/run/wlan0-bootstrap"
wpa_config = "/run/wlan0-bootstrap/wpa_supplicant.conf"
wpa_ctrl = "/run/wpa_supplicant"
hostapd_config = "/run/wlan0-bootstrap/hostapd.conf"

[ap]
ssid_prefix = "wlan0-bootstrap"
password = "change-me"
gateway_cidr = "192.168.4.1/24"
bind_addr = "192.168.4.1:80"
dhcp_range = "192.168.4.100,192.168.4.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"

[timeouts]
scan_seconds = 10
connect_seconds = 30
dhcp_seconds = 20
provisioning_idle_seconds = 600

[commands]
wpa_supplicant = "wpa_supplicant"
hostapd = "hostapd"
dnsmasq = "dnsmasq"
ip = "ip"
iw = "iw"
udhcpc = "udhcpc"

[ownership]
force_takeover = false
wpa_group = "netdev"
wpa_update_config = false

[[services]]
id = "ego"
name = "上传"
port = 8000
path = "/"
query = "token={device_token}"
"#;
        let cfg: AppConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(
            cfg.services[0].query.as_deref(),
            Some("token={device_token}")
        );
    }

    #[test]
    fn cli_parses_info_command_with_config() {
        let options = CliOptions::parse_from(["--config", "/tmp/wlan0-bootstrap.toml", "-i"])
            .expect("cli should parse");

        assert_eq!(options.command, CliCommand::AccessInfo);
        assert_eq!(
            options.config_path.as_deref(),
            Some(Path::new("/tmp/wlan0-bootstrap.toml"))
        );
    }

    #[test]
    fn cli_rejects_multiple_command_flags() {
        let err = CliOptions::parse_from(["-v", "-i"]).expect_err("cli should reject commands");

        assert!(err.to_string().contains("only one command flag"));
    }

    #[test]
    fn services_parse_and_validate_primary_service() {
        let config = AppConfig::load_from_str(
            r#"
[interface]
name = "wlan0"
ap_name = "wlan0_ap"

[paths]
data_dir = "/persist/wlan0-bootstrap"
run_dir = "/run/wlan0-bootstrap"
wpa_config = "/run/wlan0-bootstrap/wpa_supplicant.conf"
wpa_ctrl = "/run/wpa_supplicant"
hostapd_config = "/run/wlan0-bootstrap/hostapd.conf"

[ap]
ssid_prefix = "wlan0-bootstrap"
password = "change-me"
gateway_cidr = "192.168.4.1/24"
bind_addr = "192.168.4.1:80"
dhcp_range = "192.168.4.100,192.168.4.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"

[timeouts]
scan_seconds = 10
connect_seconds = 30
dhcp_seconds = 20
provisioning_idle_seconds = 600

[commands]
wpa_supplicant = "wpa_supplicant"
hostapd = "hostapd"
dnsmasq = "dnsmasq"
ip = "ip"
iw = "iw"
udhcpc = "udhcpc"

[ownership]
force_takeover = false
wpa_group = "netdev"
wpa_update_config = false

[[services]]
id = "camera"
name = "Camera"
port = 1080
path = "/"
primary = true

[[services]]
id = "api"
name = "API"
port = 8080
path = "/v1"
"#,
        )
        .expect("config with services should parse");

        assert_eq!(config.services.len(), 2);
        assert_eq!(config.services[0].id, "camera");
        assert!(config.services[0].primary);
        assert_eq!(config.services[1].path, "/v1");
    }
}
