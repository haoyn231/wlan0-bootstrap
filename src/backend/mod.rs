use crate::adapter::{AdapterContext, AdapterMatch, ProvisioningPlan, WifiAdapter, WifiMode};
use crate::config::AppConfig;
use crate::device_profile::DeviceProfile;
use crate::structs::{ConnectionRequest, Network};
use crate::{Error, Result};
use async_trait::async_trait;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::fs;
use tokio::process::{Child, Command};
use wpa_ctrl::{WpaControlReq, WpaController, WpaControllerBuilder};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: String,
    pub stderr: String,
}

#[async_trait]
pub trait SystemOperations: Send + Sync {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput>;
    async fn interface_exists(&self, interface: &str) -> bool;
    async fn sleep(&self, duration: Duration);
}

#[derive(Debug, Default)]
pub struct CommandSystem;

#[async_trait]
impl SystemOperations for CommandSystem {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
        let output = Command::new(program)
            .args(args)
            .output()
            .await
            .map_err(|err| Error::System(format!("failed to run {program}: {err}")))?;
        let result = CommandOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        };
        if !output.status.success() {
            return Err(Error::System(format!(
                "{program} {} failed: {}",
                args.join(" "),
                result.stderr.trim()
            )));
        }
        Ok(result)
    }

    async fn interface_exists(&self, interface: &str) -> bool {
        fs::metadata(Path::new("/sys/class/net").join(interface))
            .await
            .is_ok()
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

#[derive(Debug, Clone)]
pub struct BackendPreparation {
    pub profile: DeviceProfile,
    pub adapter_match: AdapterMatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedInfo {
    pub ssid: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningAp {
    pub interface: String,
    pub concurrent: bool,
}

#[async_trait]
pub trait WifiBackend: Send + Sync {
    async fn prepare(&self) -> Result<BackendPreparation>;
    async fn scan(&self) -> Result<Vec<Network>>;
    async fn start_provisioning(&self, plan: &ProvisioningPlan) -> Result<RunningAp>;
    async fn stop_provisioning(&self) -> Result<()>;
    async fn connect(&self, request: &ConnectionRequest, from: WifiMode) -> Result<ConnectedInfo>;
    async fn station_connected(&self) -> Result<bool>;
    async fn interface_addresses(&self, interfaces: &[String]) -> Result<Vec<(String, String)>>;
    async fn shutdown(&self);
}

pub struct WpaCtrlBackend {
    config: Arc<AppConfig>,
    adapter: Arc<dyn WifiAdapter>,
    system: Arc<dyn SystemOperations>,
    wpa_supplicant: tokio::sync::Mutex<Option<Child>>,
    hostapd: tokio::sync::Mutex<Option<Child>>,
    dnsmasq: tokio::sync::Mutex<Option<Child>>,
    controller: Arc<Mutex<Option<WpaController>>>,
    profile: tokio::sync::RwLock<Option<DeviceProfile>>,
    ap_interface: tokio::sync::Mutex<Option<String>>,
    interface_owned: AtomicBool,
}

impl WpaCtrlBackend {
    pub fn new(
        config: Arc<AppConfig>,
        adapter: Arc<dyn WifiAdapter>,
        system: Arc<dyn SystemOperations>,
    ) -> Self {
        Self {
            config,
            adapter,
            system,
            wpa_supplicant: tokio::sync::Mutex::new(None),
            hostapd: tokio::sync::Mutex::new(None),
            dnsmasq: tokio::sync::Mutex::new(None),
            controller: Arc::new(Mutex::new(None)),
            profile: tokio::sync::RwLock::new(None),
            ap_interface: tokio::sync::Mutex::new(None),
            interface_owned: AtomicBool::new(false),
        }
    }

    fn adapter_context(&self, profile: DeviceProfile) -> AdapterContext {
        AdapterContext {
            primary_interface: self.config.interface.name.clone(),
            ap_interface: self.config.interface.ap_name.clone(),
            commands: self.config.commands.clone(),
            platform: self.config.platform.clone(),
            profile,
            system: self.system.clone(),
        }
    }

    async fn ensure_station_daemon(&self, clean: bool) -> Result<()> {
        if clean {
            self.stop_station_daemon().await;
        }
        let controller_ready = self
            .controller
            .lock()
            .map(|controller| controller.is_some())
            .unwrap_or(false);
        if self.wpa_supplicant.lock().await.is_some() && controller_ready {
            return Ok(());
        }

        self.check_interface_owner().await?;
        if let Some(parent) = self.config.paths.wpa_config.parent() {
            fs::create_dir_all(parent).await.map_err(storage_error)?;
        }
        fs::create_dir_all(&self.config.paths.wpa_ctrl)
            .await
            .map_err(storage_error)?;
        let update = u8::from(self.config.ownership.wpa_update_config);
        let content = format!(
            "ctrl_interface=DIR={} GROUP={}\nupdate_config={}\n",
            self.config.paths.wpa_ctrl.display(),
            self.config.ownership.wpa_group,
            update
        );
        fs::write(&self.config.paths.wpa_config, content)
            .await
            .map_err(storage_error)?;
        self.system
            .run(
                &self.config.commands.ip,
                &["link", "set", &self.config.interface.name, "up"],
            )
            .await?;

        let child = Command::new(&self.config.commands.wpa_supplicant)
            .arg("-i")
            .arg(&self.config.interface.name)
            .arg("-c")
            .arg(&self.config.paths.wpa_config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| Error::System(format!("failed to start wpa_supplicant: {err}")))?;
        *self.wpa_supplicant.lock().await = Some(child);
        self.system.sleep(Duration::from_secs(2)).await;
        let controller = match WpaControllerBuilder::new().open(&self.config.interface.name) {
            Ok(controller) => controller,
            Err(err) => {
                self.stop_station_daemon().await;
                return Err(Error::System(format!(
                    "failed to open wpa control socket: {err}"
                )));
            }
        };
        *self
            .controller
            .lock()
            .map_err(|_| Error::System("wpa controller lock poisoned".to_string()))? =
            Some(controller);
        Ok(())
    }

    async fn stop_station_daemon(&self) {
        if let Ok(mut controller) = self.controller.lock() {
            *controller = None;
        }
        let child = self.wpa_supplicant.lock().await.take();
        if let Some(mut child) = child {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let socket = self.config.paths.wpa_ctrl.join(&self.config.interface.name);
            let _ = fs::remove_file(socket).await;
        }
    }

    async fn check_interface_owner(&self) -> Result<()> {
        let socket = self.config.paths.wpa_ctrl.join(&self.config.interface.name);
        if (fs::metadata(&socket).await.is_ok()
            || external_owner(&self.config.interface.name).await?)
            && !self.config.ownership.force_takeover
        {
            return Err(Error::System(format!(
                "interface {} is managed by an external wpa_supplicant, NetworkManager, connman, or dhcpcd",
                self.config.interface.name
            )));
        }
        if self.config.ownership.force_takeover {
            let _ = fs::remove_file(socket).await;
        }
        Ok(())
    }

    async fn send_wpa(&self, command: &str) -> Result<String> {
        let command = command.to_string();
        let controller = self.controller.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = controller
                .lock()
                .map_err(|_| Error::System("wpa controller lock poisoned".to_string()))?;
            let ctrl = guard
                .as_mut()
                .ok_or_else(|| Error::System("wpa controller unavailable".to_string()))?;
            ctrl.request(WpaControlReq::raw(&command))
                .map_err(|err| Error::System(format!("wpa request failed: {err}")))?;
            loop {
                match ctrl.recv() {
                    Ok(Some(message)) if message.is_unsolicited() => continue,
                    Ok(Some(message)) if message.as_fail().is_some() => {
                        return Err(Error::Network(format!(
                            "wpa command failed: {}",
                            message.raw
                        )));
                    }
                    Ok(Some(message)) => return Ok(message.raw.to_string()),
                    Ok(None) => {
                        return Err(Error::Network(
                            "wpa command returned no response".to_string(),
                        ))
                    }
                    Err(err) => {
                        return Err(Error::System(format!(
                            "failed to receive wpa response: {err}"
                        )))
                    }
                }
            }
        })
        .await
        .map_err(|err| Error::System(format!("wpa worker failed: {err}")))?
    }

    async fn configure_network(&self, request: &ConnectionRequest) -> Result<u32> {
        let id = self
            .send_wpa("ADD_NETWORK")
            .await?
            .trim()
            .parse::<u32>()
            .map_err(|err| Error::Network(format!("invalid ADD_NETWORK response: {err}")))?;
        let ssid = hex::encode(request.ssid.as_bytes());
        self.send_wpa(&format!("SET_NETWORK {id} ssid {ssid}"))
            .await?;
        if request.password.is_empty() {
            self.send_wpa(&format!("SET_NETWORK {id} key_mgmt NONE"))
                .await?;
        } else {
            self.send_wpa(&format!("SET_NETWORK {id} key_mgmt WPA-PSK"))
                .await?;
            self.send_wpa(&format!(
                "SET_NETWORK {id} psk {}",
                format_psk(&request.password)
            ))
            .await?;
        }
        self.send_wpa(&format!("ENABLE_NETWORK {id}")).await?;
        Ok(id)
    }

    async fn wait_connected(&self, request: &ConnectionRequest, id: u32) -> Result<ConnectedInfo> {
        let started = tokio::time::Instant::now();
        let timeout = Duration::from_secs(self.config.timeouts.connect_seconds);
        loop {
            if started.elapsed() >= timeout {
                let _ = self.send_wpa(&format!("REMOVE_NETWORK {id}")).await;
                return Err(Error::Network("association_timeout".to_string()));
            }
            self.system.sleep(Duration::from_secs(2)).await;
            let status = self.send_wpa("STATUS").await?;
            match field(&status, "wpa_state") {
                Some("COMPLETED") => {
                    let address = self.run_dhcp().await?;
                    return Ok(ConnectedInfo {
                        ssid: request.ssid.clone(),
                        address,
                    });
                }
                Some("DISCONNECTED" | "INACTIVE" | "INTERFACE_DISABLED")
                    if started.elapsed() > Duration::from_secs(5) =>
                {
                    let _ = self.send_wpa(&format!("REMOVE_NETWORK {id}")).await;
                    return Err(Error::Network(
                        "network_not_found_or_wrong_password".to_string(),
                    ));
                }
                _ => {}
            }
        }
    }

    async fn run_dhcp(&self) -> Result<String> {
        let interface = &self.config.interface.name;
        self.system
            .run(
                &self.config.commands.ip,
                &["-4", "addr", "flush", "dev", interface],
            )
            .await?;
        let mut child = Command::new(&self.config.commands.udhcpc)
            .arg("-i")
            .arg(interface)
            .arg("-q")
            .arg("-n")
            .spawn()
            .map_err(|err| Error::System(format!("failed to start udhcpc: {err}")))?;
        let status = match tokio::time::timeout(
            Duration::from_secs(self.config.timeouts.dhcp_seconds),
            child.wait(),
        )
        .await
        {
            Ok(result) => {
                result.map_err(|err| Error::System(format!("failed to wait for udhcpc: {err}")))?
            }
            Err(_) => {
                let _ = child.kill().await;
                return Err(Error::Network("dhcp_timeout".to_string()));
            }
        };
        if !status.success() {
            return Err(Error::Network("dhcp_failed".to_string()));
        }
        let addresses = self
            .interface_addresses(std::slice::from_ref(interface))
            .await?;
        if addresses.len() != 1 {
            return Err(Error::Network(
                if addresses.is_empty() {
                    "dhcp_no_address"
                } else {
                    "multiple_ipv4_addresses_after_dhcp"
                }
                .to_string(),
            ));
        }
        Ok(addresses[0].1.clone())
    }

    async fn write_hostapd_config(&self, interface: &str) -> Result<()> {
        let ap = &self.config.ap;
        let content = format!(
            "interface={interface}\nssid={}\nhw_mode={}\nchannel={}\nwpa={}\nwpa_passphrase={}\nwpa_key_mgmt={}\nwpa_pairwise={}\nrsn_pairwise={}\n",
            self.config.ap_ssid(), ap.hw_mode, ap.channel, ap.wpa, ap.password,
            ap.wpa_key_mgmt, ap.wpa_pairwise, ap.rsn_pairwise
        );
        fs::write(&self.config.paths.hostapd_config, content)
            .await
            .map_err(storage_error)
    }

    async fn start_ap_processes(&self, interface: &str) -> Result<()> {
        self.write_hostapd_config(interface).await?;
        self.system
            .run(&self.config.commands.ip, &["link", "set", interface, "up"])
            .await?;
        self.system
            .run(
                &self.config.commands.ip,
                &["-4", "addr", "flush", "dev", interface],
            )
            .await?;
        self.system
            .run(
                &self.config.commands.ip,
                &[
                    "addr",
                    "add",
                    &self.config.ap.gateway_cidr,
                    "dev",
                    interface,
                ],
            )
            .await?;
        let hostapd = Command::new(&self.config.commands.hostapd)
            .arg(&self.config.paths.hostapd_config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| Error::System(format!("failed to start hostapd: {err}")))?;
        *self.hostapd.lock().await = Some(hostapd);
        self.system.sleep(Duration::from_millis(300)).await;
        if let Some(status) = self
            .hostapd
            .lock()
            .await
            .as_mut()
            .and_then(|child| child.try_wait().ok())
            .flatten()
        {
            return Err(Error::Network(format!("hostapd exited early: {status}")));
        }
        let dnsmasq = Command::new(&self.config.commands.dnsmasq)
            .arg("--keep-in-foreground")
            .arg("--bind-interfaces")
            .arg(format!("--interface={interface}"))
            .arg(format!("--dhcp-range={}", self.config.ap.dhcp_range))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| Error::System(format!("failed to start dnsmasq: {err}")))?;
        *self.dnsmasq.lock().await = Some(dnsmasq);
        Ok(())
    }

    async fn stop_ap_processes(&self) {
        if let Some(mut child) = self.dnsmasq.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        if let Some(mut child) = self.hostapd.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

#[async_trait]
impl WifiBackend for WpaCtrlBackend {
    async fn prepare(&self) -> Result<BackendPreparation> {
        fs::create_dir_all(&self.config.paths.run_dir)
            .await
            .map_err(storage_error)?;
        fs::create_dir_all(&self.config.paths.data_dir)
            .await
            .map_err(storage_error)?;
        for command in [
            &self.config.commands.wpa_supplicant,
            &self.config.commands.hostapd,
            &self.config.commands.dnsmasq,
            &self.config.commands.ip,
            &self.config.commands.iw,
            &self.config.commands.udhcpc,
        ] {
            if !command_exists(command).await {
                return Err(Error::System(format!(
                    "required command not found: {command}"
                )));
            }
        }
        if !self
            .system
            .interface_exists(&self.config.interface.name)
            .await
        {
            return Err(Error::System(format!(
                "interface {} not found",
                self.config.interface.name
            )));
        }
        let profile = DeviceProfile::collect(&self.config.interface.name).await;
        let adapter_match = self.adapter.validate_profile(&profile);
        if adapter_match == AdapterMatch::Mismatch {
            tracing::warn!(
                "selected adapter {} does not match detected profile; continuing",
                self.adapter.metadata().id
            );
        }
        // 适配器 prepare 会修改接口类型，必须先确认没有外部 owner。
        self.check_interface_owner().await?;
        self.adapter
            .prepare(&self.adapter_context(profile.clone()))
            .await?;
        self.interface_owned.store(true, Ordering::Release);
        *self.profile.write().await = Some(profile.clone());
        self.ensure_station_daemon(false).await?;
        Ok(BackendPreparation {
            profile,
            adapter_match,
        })
    }

    async fn scan(&self) -> Result<Vec<Network>> {
        self.ensure_station_daemon(false).await?;
        self.send_wpa("SCAN").await?;
        let started = tokio::time::Instant::now();
        let timeout = Duration::from_secs(self.config.timeouts.scan_seconds);
        loop {
            self.system.sleep(Duration::from_secs(1)).await;
            let networks = parse_scan_results(&self.send_wpa("SCAN_RESULTS").await?)?;
            if !networks.is_empty() || started.elapsed() >= timeout {
                return Ok(networks);
            }
        }
    }

    async fn start_provisioning(&self, plan: &ProvisioningPlan) -> Result<RunningAp> {
        let profile = self.profile.read().await.clone().unwrap_or_default();
        let context = self.adapter_context(profile);
        let concurrent = matches!(plan, ProvisioningPlan::ConcurrentVirtualInterface { .. });
        if !concurrent {
            self.stop_station_daemon().await;
            self.adapter
                .before_transition(&context, WifiMode::Station, WifiMode::ProvisioningAp)
                .await?;
        }
        let interface = self.adapter.ensure_ap_interface(&context, plan).await?;
        if let Err(err) = self.start_ap_processes(&interface).await {
            self.stop_ap_processes().await;
            let _ = self
                .adapter
                .cleanup_ap_interface(&context, &interface)
                .await;
            return Err(err);
        }
        *self.ap_interface.lock().await = Some(interface.clone());
        Ok(RunningAp {
            interface,
            concurrent,
        })
    }

    async fn stop_provisioning(&self) -> Result<()> {
        self.stop_ap_processes().await;
        let Some(interface) = self.ap_interface.lock().await.take() else {
            return Ok(());
        };
        let _ = self
            .system
            .run(
                &self.config.commands.ip,
                &["-4", "addr", "flush", "dev", &interface],
            )
            .await;
        let profile = self.profile.read().await.clone().unwrap_or_default();
        self.adapter
            .cleanup_ap_interface(&self.adapter_context(profile), &interface)
            .await
    }

    async fn connect(&self, request: &ConnectionRequest, from: WifiMode) -> Result<ConnectedInfo> {
        if from == WifiMode::ProvisioningAp {
            self.stop_provisioning().await?;
            let profile = self.profile.read().await.clone().unwrap_or_default();
            self.adapter
                .before_transition(&self.adapter_context(profile), from, WifiMode::Station)
                .await?;
        }
        // 新凭据连接总是重启干净的 wpa_supplicant，避免旧 network block 干扰改密重配。
        self.ensure_station_daemon(true).await?;
        let id = self.configure_network(request).await?;
        match self.wait_connected(request, id).await {
            Ok(info) => Ok(info),
            Err(err) => {
                let _ = self.send_wpa("DISCONNECT").await;
                let _ = self.send_wpa(&format!("REMOVE_NETWORK {id}")).await;
                Err(err)
            }
        }
    }

    async fn station_connected(&self) -> Result<bool> {
        if self.wpa_supplicant.lock().await.is_none() {
            return Ok(false);
        }
        Ok(field(&self.send_wpa("STATUS").await?, "wpa_state") == Some("COMPLETED"))
    }

    async fn interface_addresses(&self, interfaces: &[String]) -> Result<Vec<(String, String)>> {
        let mut result = Vec::new();
        for interface in interfaces {
            if !self.system.interface_exists(interface).await {
                continue;
            }
            let output = match self
                .system
                .run(
                    &self.config.commands.ip,
                    &["-4", "-o", "addr", "show", "dev", interface],
                )
                .await
            {
                Ok(output) => output,
                Err(err) => {
                    tracing::debug!(
                        "interface {interface} disappeared while reading addresses: {err}"
                    );
                    continue;
                }
            };
            result.extend(parse_addresses(interface, &output.stdout));
        }
        Ok(result)
    }

    async fn shutdown(&self) {
        let _ = self.stop_provisioning().await;
        self.stop_station_daemon().await;
        if self.interface_owned.swap(false, Ordering::AcqRel) {
            let _ = self
                .system
                .run(
                    &self.config.commands.ip,
                    &["-4", "addr", "flush", "dev", &self.config.interface.name],
                )
                .await;
        }
    }
}

async fn external_owner(interface: &str) -> Result<bool> {
    let output = Command::new("ps")
        .arg("-ef")
        .output()
        .await
        .map_err(|err| Error::System(format!("failed to inspect network owners: {err}")))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let direct_owner = text.lines().any(|line| {
        (line.contains("wpa_supplicant") && process_argument_selects_interface(line, interface))
            || line.contains("NetworkManager")
            || line.contains("connmand")
            || (line.contains("dhcpcd:")
                && line
                    .split_whitespace()
                    .any(|argument| argument == interface))
    });
    if direct_owner {
        return Ok(true);
    }
    let dhcpcd_running = text.lines().any(|line| line.contains("dhcpcd"));
    if !dhcpcd_running {
        return Ok(false);
    }
    let config = fs::read_to_string("/etc/dhcpcd.conf")
        .await
        .unwrap_or_default();
    Ok(!dhcpcd_excludes(&config, interface))
}

async fn command_exists(command: &str) -> bool {
    let path = Path::new(command);
    if path.components().count() > 1 {
        return fs::metadata(path).await.is_ok();
    }
    let directories = env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<PathBuf>>())
        .collect::<Vec<_>>();
    for directory in directories {
        if fs::metadata(directory.join(command)).await.is_ok() {
            return true;
        }
    }
    false
}

fn dhcpcd_excludes(config: &str, interface: &str) -> bool {
    config.lines().any(|line| {
        let line = line.split('#').next().unwrap_or_default();
        let mut fields = line.split_whitespace();
        fields.next() == Some("denyinterfaces")
            && fields.any(|value| value == interface || value == "*")
    })
}

fn process_argument_selects_interface(line: &str, interface: &str) -> bool {
    let arguments = line.split_whitespace().collect::<Vec<_>>();
    arguments
        .windows(2)
        .any(|pair| matches!(pair[0], "-i" | "--interface") && pair[1] == interface)
        || arguments.iter().any(|argument| {
            *argument == format!("-i{interface}") || *argument == format!("--interface={interface}")
        })
}

fn parse_scan_results(output: &str) -> Result<Vec<Network>> {
    let mut networks = Vec::new();
    for line in output.lines().skip(1) {
        let columns = line.split('\t').collect::<Vec<_>>();
        if columns.len() < 5 || columns[4].is_empty() {
            continue;
        }
        let signal = columns[2].parse::<i16>().unwrap_or(-100).clamp(-100, 0);
        networks.push(Network {
            ssid: columns[4].to_string(),
            signal: (signal + 100) as u8,
            security: if columns[3].contains("WPA") {
                "WPA"
            } else {
                "OPEN"
            }
            .to_string(),
        });
    }
    networks.sort_by_key(|network| std::cmp::Reverse(network.signal));
    networks.dedup_by(|left, right| left.ssid == right.ssid);
    Ok(networks)
}

fn parse_addresses(interface: &str, output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            while let Some(field) = fields.next() {
                if field == "inet" {
                    return fields.next().map(|cidr| {
                        (
                            interface.to_string(),
                            cidr.split('/').next().unwrap_or(cidr).to_string(),
                        )
                    });
                }
            }
            None
        })
        .collect()
}

fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        line.split_once('=')
            .and_then(|(key, value)| (key == name).then_some(value))
    })
}

fn format_psk(value: &str) -> String {
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return value.to_string();
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn storage_error(error: std::io::Error) -> Error {
    Error::Storage(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selected_adapter;
    use async_trait::async_trait;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[derive(Default)]
    struct RecordingSystem {
        commands: Mutex<Vec<Vec<String>>>,
    }

    #[async_trait]
    impl SystemOperations for RecordingSystem {
        async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            let mut command = vec![program.to_string()];
            command.extend(args.iter().map(|arg| (*arg).to_string()));
            self.commands.lock().expect("commands").push(command);
            Ok(CommandOutput::default())
        }

        async fn interface_exists(&self, _interface: &str) -> bool {
            true
        }

        async fn sleep(&self, _duration: Duration) {}
    }

    #[test]
    fn parses_scan_and_ipv4_output() {
        let scan =
            "bssid / frequency / signal level / flags / ssid\n00:11\t2412\t-42\t[WPA2]\tHome\n";
        assert_eq!(parse_scan_results(scan).expect("scan")[0].ssid, "Home");
        let addresses = parse_addresses(
            "usb0",
            "7: usb0 inet 192.168.100.1/24 brd 192.168.100.255\n",
        );
        assert_eq!(
            addresses,
            vec![("usb0".to_string(), "192.168.100.1".to_string())]
        );
    }

    #[test]
    fn psk_format_preserves_raw_key() {
        let raw = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert_eq!(format_psk(raw), raw);
        assert_eq!(format_psk("plain\"pass"), "\"plain\\\"pass\"");
    }

    #[test]
    fn dhcpcd_owner_requires_explicit_interface_exclusion() {
        assert!(dhcpcd_excludes("denyinterfaces wlan0\n", "wlan0"));
        assert!(dhcpcd_excludes("denyinterfaces eth0 *\n", "wlan0"));
        assert!(!dhcpcd_excludes("denyinterfaces eth0\n", "wlan0"));
    }

    #[test]
    fn interface_owner_matching_does_not_confuse_virtual_ap_suffix() {
        assert!(process_argument_selects_interface(
            "root 1 0 wpa_supplicant -i wlan0 -c /run/wpa.conf",
            "wlan0"
        ));
        assert!(!process_argument_selects_interface(
            "root 1 0 wpa_supplicant -i wlan0_ap -c /run/wpa.conf",
            "wlan0"
        ));
        assert!(!"dhcpcd: [BPF BOOTP] wlan0_ap"
            .split_whitespace()
            .any(|argument| argument == "wlan0"));
    }

    #[tokio::test]
    async fn unclaimed_backend_shutdown_preserves_external_owner_state() {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let test_dir = std::env::temp_dir().join(format!(
            "wlan0-bootstrap-owner-shutdown-{}-{suffix}",
            std::process::id()
        ));
        let ctrl_dir = test_dir.join("ctrl");
        fs::create_dir_all(&ctrl_dir).await.expect("ctrl directory");
        let external_socket = ctrl_dir.join("wlan0");
        fs::write(&external_socket, b"external")
            .await
            .expect("external socket marker");

        let mut config =
            AppConfig::load_from_str(include_str!("../../configs.toml")).expect("built-in config");
        config.paths.wpa_ctrl = ctrl_dir;
        let system = Arc::new(RecordingSystem::default());
        let backend = WpaCtrlBackend::new(Arc::new(config), selected_adapter(), system.clone());

        backend.shutdown().await;

        assert!(fs::metadata(&external_socket).await.is_ok());
        assert!(system.commands.lock().expect("commands").is_empty());
        fs::remove_dir_all(test_dir).await.expect("test cleanup");
    }
}
