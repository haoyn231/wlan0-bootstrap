mod ap;
mod dhcp;
mod lifecycle;
mod provisioning;
mod scan;
mod station;
mod wpa;

use crate::config::AppConfig;
use crate::device_profile::DeviceProfile;
use crate::status::ApRole;
use crate::status::StatusPublisher;
use crate::structs::Network;
use std::sync::{Arc, Mutex};
use tokio::process::Child;
use tokio::sync::RwLock;
use wpa_ctrl::WpaController;

#[derive(Debug, Clone)]
pub struct ConnectedInfo {
    pub ssid: String,
    pub ip: Option<String>,
}

pub struct WpaCtrlBackend {
    pub(super) config: Arc<AppConfig>,
    pub(super) status: Arc<StatusPublisher>,
    pub(super) wpa_supplicant: tokio::sync::Mutex<Option<Child>>,
    pub(super) hostapd: tokio::sync::Mutex<Option<Child>>,
    pub(super) dnsmasq: tokio::sync::Mutex<Option<Child>>,
    pub(super) current_ap_interface: tokio::sync::Mutex<Option<String>>,
    pub(super) created_ap_interface: tokio::sync::Mutex<Option<String>>,
    pub(super) current_ap_gateway_cidr: tokio::sync::Mutex<Option<String>>,
    pub(super) current_ap_role: tokio::sync::Mutex<Option<ApRole>>,
    pub(super) cmd_ctrl: Arc<Mutex<Option<WpaController>>>,
    pub(super) device_profile: RwLock<Option<DeviceProfile>>,
    pub(super) scan_cache: RwLock<Vec<Network>>,
}

impl WpaCtrlBackend {
    pub fn new(config: Arc<AppConfig>, status: Arc<StatusPublisher>) -> Self {
        Self {
            config,
            status,
            wpa_supplicant: tokio::sync::Mutex::new(None),
            hostapd: tokio::sync::Mutex::new(None),
            dnsmasq: tokio::sync::Mutex::new(None),
            current_ap_interface: tokio::sync::Mutex::new(None),
            created_ap_interface: tokio::sync::Mutex::new(None),
            current_ap_gateway_cidr: tokio::sync::Mutex::new(None),
            current_ap_role: tokio::sync::Mutex::new(None),
            cmd_ctrl: Arc::new(Mutex::new(None)),
            device_profile: RwLock::new(None),
            scan_cache: RwLock::new(Vec::new()),
        }
    }
}
