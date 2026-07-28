use crate::backend::WifiBackend;
use crate::config::AppConfig;
use crate::status::StatusPublisher;
use crate::{Error, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccessChannelKind {
    ProvisioningAp,
    Station,
    Ethernet,
    Usb,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccessEndpoint {
    pub channel: String,
    pub kind: AccessChannelKind,
    pub interface: String,
    pub address: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccessEntry {
    pub extension: String,
    pub channel: String,
    pub kind: AccessChannelKind,
    pub interface: String,
    pub address: String,
    pub url: String,
}

#[derive(Clone)]
pub struct AccessContext {
    pub config: Arc<AppConfig>,
    pub status: Arc<StatusPublisher>,
    pub backend: Arc<dyn WifiBackend>,
}

#[async_trait]
pub trait AccessChannelProvider: Send + Sync {
    fn id(&self) -> &str;
    async fn endpoints(&self, context: &AccessContext) -> Result<Vec<AccessEndpoint>>;
}

#[async_trait]
pub trait AccessExtension: Send + Sync {
    async fn entries(&self, channels: &[AccessEndpoint]) -> Result<Vec<AccessEntry>>;
}

pub struct AccessRegistry {
    context: AccessContext,
    providers: Vec<Arc<dyn AccessChannelProvider>>,
    extensions: Vec<Arc<dyn AccessExtension>>,
}

impl AccessRegistry {
    pub fn core(context: AccessContext) -> Self {
        let port = context
            .config
            .web_bind_addr()
            .map(|address| address.port())
            .unwrap_or(80);
        Self {
            context,
            providers: vec![
                Arc::new(StatusChannelProvider {
                    id: "provisioning_ap",
                    kind: AccessChannelKind::ProvisioningAp,
                }),
                Arc::new(StatusChannelProvider {
                    id: "station",
                    kind: AccessChannelKind::Station,
                }),
                Arc::new(ObservedInterfacesProvider {
                    id: "ethernet",
                    kind: AccessChannelKind::Ethernet,
                }),
                Arc::new(ObservedInterfacesProvider {
                    id: "usb",
                    kind: AccessChannelKind::Usb,
                }),
            ],
            extensions: vec![Arc::new(WebAccessExtension { port })],
        }
    }

    pub fn register_provider(&mut self, provider: Arc<dyn AccessChannelProvider>) {
        self.providers.push(provider);
    }

    pub fn register_extension(&mut self, extension: Arc<dyn AccessExtension>) {
        self.extensions.push(extension);
    }

    pub async fn entries(&self) -> Result<Vec<AccessEntry>> {
        let mut channels = Vec::new();
        for provider in &self.providers {
            channels.extend(provider.endpoints(&self.context).await?);
        }
        channels.sort_by(|left, right| {
            left.channel
                .cmp(&right.channel)
                .then_with(|| left.address.cmp(&right.address))
        });
        channels.dedup();

        let mut entries = Vec::new();
        for extension in &self.extensions {
            entries.extend(extension.entries(&channels).await?);
        }
        Ok(entries)
    }
}

struct StatusChannelProvider {
    id: &'static str,
    kind: AccessChannelKind,
}

#[async_trait]
impl AccessChannelProvider for StatusChannelProvider {
    fn id(&self) -> &str {
        self.id
    }

    async fn endpoints(&self, context: &AccessContext) -> Result<Vec<AccessEndpoint>> {
        let snapshot = context.status.snapshot().await;
        let endpoint = match self.kind {
            AccessChannelKind::ProvisioningAp if snapshot.provisioning.active => {
                let address = context
                    .config
                    .ap
                    .gateway_cidr
                    .split('/')
                    .next()
                    .unwrap_or_default();
                snapshot
                    .provisioning
                    .interface
                    .map(|interface| AccessEndpoint {
                        channel: self.id.to_string(),
                        kind: self.kind,
                        interface,
                        address: address.to_string(),
                    })
            }
            AccessChannelKind::Station if snapshot.address.is_some() => Some(AccessEndpoint {
                channel: self.id.to_string(),
                kind: self.kind,
                interface: context.config.interface.name.clone(),
                address: snapshot.address.unwrap_or_default(),
            }),
            _ => None,
        };
        Ok(endpoint.into_iter().collect())
    }
}

struct ObservedInterfacesProvider {
    id: &'static str,
    kind: AccessChannelKind,
}

#[async_trait]
impl AccessChannelProvider for ObservedInterfacesProvider {
    fn id(&self) -> &str {
        self.id
    }

    async fn endpoints(&self, context: &AccessContext) -> Result<Vec<AccessEndpoint>> {
        let interfaces = match self.kind {
            AccessChannelKind::Ethernet => &context.config.interface.ethernet,
            AccessChannelKind::Usb => &context.config.interface.usb,
            _ => {
                return Err(Error::Network(
                    "invalid observed interface provider".to_string(),
                ))
            }
        };
        Ok(context
            .backend
            .interface_addresses(interfaces)
            .await?
            .into_iter()
            .map(|(interface, address)| AccessEndpoint {
                channel: self.id.to_string(),
                kind: self.kind,
                interface,
                address,
            })
            .collect())
    }
}

struct WebAccessExtension {
    port: u16,
}

#[async_trait]
impl AccessExtension for WebAccessExtension {
    async fn entries(&self, channels: &[AccessEndpoint]) -> Result<Vec<AccessEntry>> {
        Ok(channels
            .iter()
            .map(|endpoint| {
                let authority = if self.port == 80 {
                    endpoint.address.clone()
                } else {
                    format!("{}:{}", endpoint.address, self.port)
                };
                AccessEntry {
                    extension: "wlan0-bootstrap-web".to_string(),
                    channel: endpoint.channel.clone(),
                    kind: endpoint.kind,
                    interface: endpoint.interface.clone(),
                    address: endpoint.address.clone(),
                    url: format!("http://{authority}/"),
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::ProvisioningPlan;
    use crate::backend::{BackendPreparation, ConnectedInfo, RunningAp};
    use crate::status::AdapterStatus;
    use crate::structs::{ConnectionRequest, Network};
    use async_trait::async_trait;
    use std::sync::Mutex;

    struct AddressBackend {
        addresses: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl WifiBackend for AddressBackend {
        async fn prepare(&self) -> Result<BackendPreparation> {
            Err(Error::Network("unused".to_string()))
        }
        async fn scan(&self) -> Result<Vec<Network>> {
            Ok(Vec::new())
        }
        async fn start_provisioning(&self, _plan: &ProvisioningPlan) -> Result<RunningAp> {
            Err(Error::Network("unused".to_string()))
        }
        async fn stop_provisioning(&self) -> Result<()> {
            Ok(())
        }
        async fn connect(
            &self,
            _request: &ConnectionRequest,
            _from: crate::adapter::WifiMode,
        ) -> Result<ConnectedInfo> {
            Err(Error::Network("unused".to_string()))
        }
        async fn station_connected(&self) -> Result<bool> {
            Ok(false)
        }
        async fn interface_addresses(
            &self,
            interfaces: &[String],
        ) -> Result<Vec<(String, String)>> {
            Ok(self
                .addresses
                .lock()
                .expect("addresses")
                .iter()
                .filter(|(interface, _)| interfaces.contains(interface))
                .cloned()
                .collect())
        }
        async fn shutdown(&self) {}
    }

    #[tokio::test]
    async fn web_extension_maps_every_channel() {
        let channels = vec![AccessEndpoint {
            channel: "usb".to_string(),
            kind: AccessChannelKind::Usb,
            interface: "usb0".to_string(),
            address: "192.168.100.1".to_string(),
        }];
        let entries = WebAccessExtension { port: 8080 }
            .entries(&channels)
            .await
            .expect("entries");
        assert_eq!(entries[0].url, "http://192.168.100.1:8080/");
    }

    #[tokio::test]
    async fn registry_reflects_interface_hotplug_on_each_request() {
        let config =
            Arc::new(AppConfig::load_from_str(include_str!("../configs.toml")).expect("config"));
        let adapter = crate::selected_adapter();
        let status = StatusPublisher::new(
            std::env::temp_dir().join(format!("wlan0-access-status-{}.json", std::process::id())),
            AdapterStatus::new(adapter.metadata(), adapter.capabilities()),
        )
        .await
        .expect("status");
        let backend = Arc::new(AddressBackend {
            addresses: Mutex::new(Vec::new()),
        });
        let registry = AccessRegistry::core(AccessContext {
            config,
            status,
            backend: backend.clone(),
        });
        assert!(registry.entries().await.expect("empty entries").is_empty());
        backend
            .addresses
            .lock()
            .expect("addresses")
            .push(("usb0".to_string(), "192.168.100.1".to_string()));
        let entries = registry.entries().await.expect("hotplug entries");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, AccessChannelKind::Usb);
    }
}
