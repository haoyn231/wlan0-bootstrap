use crate::backend::SystemOperations;
use crate::config::{CommandConfig, PlatformConfig, WifiPolicy};
use crate::device_profile::DeviceProfile;
#[cfg(test)]
use crate::Error;
use crate::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
#[cfg(any(feature = "wifi-ap6256", test))]
use std::time::Duration;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
pub struct WifiCapabilities {
    pub concurrent_ap_sta: bool,
    pub scan_during_ap: bool,
    pub retain_ap_after_connected: bool,
    pub virtual_ap_interface: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProvisioningPlan {
    TdmPrimaryInterface,
    ConcurrentVirtualInterface { interface: String },
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WifiMode {
    Down,
    Station,
    ProvisioningAp,
    ConcurrentApSta,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub struct AdapterMetadata {
    pub id: &'static str,
    pub module: &'static str,
    pub expected_drivers: &'static [&'static str],
    pub expected_kernel_modules: &'static [&'static str],
    pub verified_platforms: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AdapterMatch {
    Matched,
    Unknown,
    Mismatch,
}

#[derive(Clone)]
pub struct AdapterContext {
    pub primary_interface: String,
    pub ap_interface: String,
    pub commands: CommandConfig,
    pub platform: PlatformConfig,
    pub profile: DeviceProfile,
    pub system: Arc<dyn SystemOperations>,
}

#[async_trait]
pub trait WifiAdapter: Send + Sync {
    fn metadata(&self) -> &'static AdapterMetadata;
    fn capabilities(&self) -> WifiCapabilities;
    fn validate_profile(&self, profile: &DeviceProfile) -> AdapterMatch;
    fn provisioning_plan(&self, policy: &WifiPolicy) -> ProvisioningPlan;

    async fn prepare(&self, ctx: &AdapterContext) -> Result<()>;
    async fn before_transition(
        &self,
        ctx: &AdapterContext,
        from: WifiMode,
        to: WifiMode,
    ) -> Result<()>;
    async fn ensure_ap_interface(
        &self,
        ctx: &AdapterContext,
        plan: &ProvisioningPlan,
    ) -> Result<String>;
    async fn cleanup_ap_interface(&self, ctx: &AdapterContext, interface: &str) -> Result<()>;
}

#[cfg(all(feature = "wifi-rtl8723bs", not(feature = "wifi-ap6256")))]
pub fn selected_adapter() -> Arc<dyn WifiAdapter> {
    Arc::new(Rtl8723bsAdapter)
}

#[cfg(all(feature = "wifi-ap6256", not(feature = "wifi-rtl8723bs")))]
pub fn selected_adapter() -> Arc<dyn WifiAdapter> {
    Arc::new(Ap6256Adapter)
}

#[cfg(feature = "wifi-rtl8723bs")]
#[derive(Debug)]
struct Rtl8723bsAdapter;

#[cfg(feature = "wifi-rtl8723bs")]
static RTL8723BS_METADATA: AdapterMetadata = AdapterMetadata {
    id: "rtl8723bs",
    module: "RTL8723BS",
    expected_drivers: &["rtl8723bs"],
    expected_kernel_modules: &["8723bs", "rtl8723bs"],
    verified_platforms: &["ssc338q_lite", "sigmastar-infinity6e"],
};

#[cfg(feature = "wifi-rtl8723bs")]
#[async_trait]
impl WifiAdapter for Rtl8723bsAdapter {
    fn metadata(&self) -> &'static AdapterMetadata {
        &RTL8723BS_METADATA
    }

    fn capabilities(&self) -> WifiCapabilities {
        WifiCapabilities {
            concurrent_ap_sta: false,
            scan_during_ap: false,
            retain_ap_after_connected: false,
            virtual_ap_interface: false,
        }
    }

    fn validate_profile(&self, profile: &DeviceProfile) -> AdapterMatch {
        match_profile(profile, self.metadata())
    }

    fn provisioning_plan(&self, _policy: &WifiPolicy) -> ProvisioningPlan {
        ProvisioningPlan::TdmPrimaryInterface
    }

    async fn prepare(&self, ctx: &AdapterContext) -> Result<()> {
        set_primary_managed(ctx).await
    }

    async fn before_transition(
        &self,
        _ctx: &AdapterContext,
        _from: WifiMode,
        _to: WifiMode,
    ) -> Result<()> {
        Ok(())
    }

    async fn ensure_ap_interface(
        &self,
        ctx: &AdapterContext,
        _plan: &ProvisioningPlan,
    ) -> Result<String> {
        Ok(ctx.primary_interface.clone())
    }

    async fn cleanup_ap_interface(&self, ctx: &AdapterContext, interface: &str) -> Result<()> {
        if interface == ctx.primary_interface {
            return set_primary_managed(ctx).await;
        }
        Ok(())
    }
}

#[cfg(feature = "wifi-ap6256")]
#[derive(Debug)]
struct Ap6256Adapter;

#[cfg(feature = "wifi-ap6256")]
static AP6256_METADATA: AdapterMetadata = AdapterMetadata {
    id: "ap6256",
    module: "AP6256",
    expected_drivers: &["bcmdhd", "bcmsdh_sdmmc"],
    expected_kernel_modules: &["bcmdhd", "dhd_static_buf"],
    verified_platforms: &["rockchip-rk3576"],
};

#[cfg(feature = "wifi-ap6256")]
#[async_trait]
impl WifiAdapter for Ap6256Adapter {
    fn metadata(&self) -> &'static AdapterMetadata {
        &AP6256_METADATA
    }

    fn capabilities(&self) -> WifiCapabilities {
        WifiCapabilities {
            concurrent_ap_sta: true,
            scan_during_ap: true,
            retain_ap_after_connected: true,
            virtual_ap_interface: true,
        }
    }

    fn validate_profile(&self, profile: &DeviceProfile) -> AdapterMatch {
        match_profile(profile, self.metadata())
    }

    fn provisioning_plan(&self, policy: &WifiPolicy) -> ProvisioningPlan {
        if policy.prefer_concurrent {
            ProvisioningPlan::ConcurrentVirtualInterface {
                interface: "wlan0_ap".to_string(),
            }
        } else {
            ProvisioningPlan::TdmPrimaryInterface
        }
    }

    async fn prepare(&self, ctx: &AdapterContext) -> Result<()> {
        set_primary_managed(ctx).await
    }

    async fn before_transition(
        &self,
        ctx: &AdapterContext,
        from: WifiMode,
        to: WifiMode,
    ) -> Result<()> {
        let tdm_switch = matches!(from, WifiMode::ProvisioningAp)
            && matches!(to, WifiMode::Station)
            || matches!(from, WifiMode::Station) && matches!(to, WifiMode::ProvisioningAp);
        if !tdm_switch
            || !ctx.platform.auto_driver_quirks
            || !ctx.profile.has_quirk("rockchip_bcmdhd_ap_mode_reset")
        {
            return Ok(());
        }

        // bcmdhd 在 Rockchip 上从 AP/STA 复用同一接口时可能保留固件状态；
        // down/up 间隔只用于 TDM 路径，并且失败必须向上返回给 actor。
        ctx.system
            .run(
                &ctx.commands.ip,
                &["link", "set", &ctx.primary_interface, "down"],
            )
            .await?;
        ctx.system
            .sleep(Duration::from_millis(ctx.platform.ap_mode_reset_delay_ms))
            .await;
        ctx.system
            .run(
                &ctx.commands.ip,
                &["link", "set", &ctx.primary_interface, "up"],
            )
            .await?;
        ctx.system
            .sleep(Duration::from_millis(ctx.platform.ap_mode_reset_delay_ms))
            .await;
        Ok(())
    }

    async fn ensure_ap_interface(
        &self,
        ctx: &AdapterContext,
        plan: &ProvisioningPlan,
    ) -> Result<String> {
        match plan {
            ProvisioningPlan::TdmPrimaryInterface => Ok(ctx.primary_interface.clone()),
            ProvisioningPlan::ConcurrentVirtualInterface { interface } => {
                let interface = if interface == "wlan0_ap" {
                    &ctx.ap_interface
                } else {
                    interface
                };
                if !ctx.system.interface_exists(interface).await {
                    ctx.system
                        .run(
                            &ctx.commands.iw,
                            &[
                                "dev",
                                &ctx.primary_interface,
                                "interface",
                                "add",
                                interface,
                                "type",
                                "__ap",
                            ],
                        )
                        .await?;
                }
                Ok(interface.clone())
            }
        }
    }

    async fn cleanup_ap_interface(&self, ctx: &AdapterContext, interface: &str) -> Result<()> {
        if interface == ctx.primary_interface {
            return set_primary_managed(ctx).await;
        }
        if !ctx.system.interface_exists(interface).await {
            return Ok(());
        }
        ctx.system
            .run(&ctx.commands.iw, &["dev", interface, "del"])
            .await?;
        Ok(())
    }
}

async fn set_primary_managed(ctx: &AdapterContext) -> Result<()> {
    // hostapd 在部分 bcmdhd/RTL 驱动上退出后不会恢复接口类型；显式切回 managed，
    // 防止下一次 wpa_supplicant 在残留 AP 类型上启动。
    ctx.system
        .run(
            &ctx.commands.ip,
            &["link", "set", &ctx.primary_interface, "down"],
        )
        .await?;
    ctx.system
        .run(
            &ctx.commands.iw,
            &["dev", &ctx.primary_interface, "set", "type", "managed"],
        )
        .await?;
    ctx.system
        .run(
            &ctx.commands.ip,
            &["link", "set", &ctx.primary_interface, "up"],
        )
        .await?;
    Ok(())
}

fn match_profile(profile: &DeviceProfile, metadata: &AdapterMetadata) -> AdapterMatch {
    let driver = profile.interface.driver.as_deref();
    let driver_match = driver.is_some_and(|value| {
        metadata
            .expected_drivers
            .iter()
            .any(|expected| value.contains(expected))
    });
    let module_match = profile.interface.modules.iter().any(|value| {
        metadata
            .expected_kernel_modules
            .iter()
            .any(|expected| value.contains(expected))
    });
    if driver_match || module_match {
        AdapterMatch::Matched
    } else if driver.is_none() && profile.interface.modules.is_empty() {
        AdapterMatch::Unknown
    } else {
        AdapterMatch::Mismatch
    }
}

#[cfg(test)]
fn system_error(message: impl Into<String>) -> Error {
    Error::System(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CommandOutput;
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakeSystem {
        commands: Mutex<Vec<Vec<String>>>,
        virtual_interface_exists: Mutex<bool>,
    }

    #[async_trait]
    impl SystemOperations for FakeSystem {
        async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            let mut command = vec![program.to_string()];
            command.extend(args.iter().map(|arg| (*arg).to_string()));
            self.commands
                .lock()
                .map_err(|_| system_error("fake lock poisoned"))?
                .push(command);
            if args.windows(2).any(|pair| pair == ["interface", "add"]) {
                *self
                    .virtual_interface_exists
                    .lock()
                    .map_err(|_| system_error("fake interface lock poisoned"))? = true;
            }
            if args.last() == Some(&"del") {
                *self
                    .virtual_interface_exists
                    .lock()
                    .map_err(|_| system_error("fake interface lock poisoned"))? = false;
            }
            Ok(CommandOutput::default())
        }
        async fn interface_exists(&self, interface: &str) -> bool {
            interface != "wlan0_ap"
                || self
                    .virtual_interface_exists
                    .lock()
                    .map(|value| *value)
                    .unwrap_or(false)
        }
        async fn sleep(&self, _duration: Duration) {}
    }

    fn context(system: Arc<dyn SystemOperations>) -> AdapterContext {
        AdapterContext {
            primary_interface: "wlan0".to_string(),
            ap_interface: "wlan0_ap".to_string(),
            commands: CommandConfig {
                wpa_supplicant: "wpa_supplicant".to_string(),
                hostapd: "hostapd".to_string(),
                dnsmasq: "dnsmasq".to_string(),
                ip: "ip".to_string(),
                iw: "iw".to_string(),
                udhcpc: "udhcpc".to_string(),
            },
            platform: PlatformConfig::default(),
            profile: DeviceProfile::default(),
            system,
        }
    }

    #[cfg(feature = "wifi-rtl8723bs")]
    #[tokio::test]
    async fn rtl_always_uses_primary_interface_without_commands() {
        let system = Arc::new(FakeSystem::default());
        let ctx = context(system.clone());
        let adapter = selected_adapter();
        assert_eq!(
            adapter.provisioning_plan(&WifiPolicy::default()),
            ProvisioningPlan::TdmPrimaryInterface
        );
        assert_eq!(
            adapter
                .ensure_ap_interface(&ctx, &ProvisioningPlan::TdmPrimaryInterface)
                .await
                .expect("interface"),
            "wlan0"
        );
        assert!(system.commands.lock().expect("commands").is_empty());
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_creates_and_cleans_virtual_interface() {
        let system = Arc::new(FakeSystem::default());
        let ctx = context(system.clone());
        let adapter = selected_adapter();
        let plan = adapter.provisioning_plan(&WifiPolicy::default());
        assert_eq!(
            adapter
                .ensure_ap_interface(&ctx, &plan)
                .await
                .expect("interface"),
            "wlan0_ap"
        );
        adapter
            .cleanup_ap_interface(&ctx, "wlan0_ap")
            .await
            .expect("cleanup");
        let commands = system.commands.lock().expect("commands");
        assert_eq!(
            commands[0],
            vec![
                "iw",
                "dev",
                "wlan0",
                "interface",
                "add",
                "wlan0_ap",
                "type",
                "__ap"
            ]
        );
        assert_eq!(commands[1], vec!["iw", "dev", "wlan0_ap", "del"]);
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_ap_to_sta_tdm_applies_broadcom_reset() {
        let system = Arc::new(FakeSystem::default());
        let mut ctx = context(system.clone());
        ctx.profile.quirks = vec!["rockchip_bcmdhd_ap_mode_reset".to_string()];
        selected_adapter()
            .before_transition(&ctx, WifiMode::ProvisioningAp, WifiMode::Station)
            .await
            .expect("reset");
        let commands = system.commands.lock().expect("commands");
        assert_eq!(commands[0], vec!["ip", "link", "set", "wlan0", "down"]);
        assert_eq!(commands[1], vec!["ip", "link", "set", "wlan0", "up"]);
    }

    #[cfg(feature = "wifi-ap6256")]
    #[tokio::test]
    async fn ap6256_primary_ap_cleanup_restores_managed_type() {
        let system = Arc::new(FakeSystem::default());
        let ctx = context(system.clone());
        selected_adapter()
            .cleanup_ap_interface(&ctx, "wlan0")
            .await
            .expect("cleanup primary AP");
        let commands = system.commands.lock().expect("commands");
        assert_eq!(
            commands.as_slice(),
            [
                vec!["ip", "link", "set", "wlan0", "down"],
                vec!["iw", "dev", "wlan0", "set", "type", "managed"],
                vec!["ip", "link", "set", "wlan0", "up"]
            ]
        );
    }

    #[test]
    fn profile_mismatch_is_diagnostic_not_a_constructor_error() {
        let profile = DeviceProfile {
            interface: crate::device_profile::InterfaceProfile {
                driver: Some("unrelated_wifi_driver".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            selected_adapter().validate_profile(&profile),
            AdapterMatch::Mismatch
        );
    }
}
