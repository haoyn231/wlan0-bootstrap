#[cfg(all(feature = "wifi-rtl8723bs", feature = "wifi-ap6256"))]
compile_error!("enable exactly one Wi-Fi adapter feature: wifi-rtl8723bs or wifi-ap6256");

#[cfg(not(any(feature = "wifi-rtl8723bs", feature = "wifi-ap6256")))]
compile_error!("enable exactly one Wi-Fi adapter feature: wifi-rtl8723bs or wifi-ap6256");

pub mod access;
pub mod adapter;
pub mod backend;
pub mod config;
pub mod device_profile;
mod embed;
pub mod network;
pub mod networks;
pub mod persistence;
pub mod status;
pub mod structs;
mod traits;
pub mod web_server;

#[cfg(any(
    all(feature = "wifi-rtl8723bs", not(feature = "wifi-ap6256")),
    all(feature = "wifi-ap6256", not(feature = "wifi-rtl8723bs"))
))]
pub use adapter::selected_adapter;
pub use adapter::WifiAdapter;
pub use backend::{CommandSystem, SystemOperations, WifiBackend, WpaCtrlBackend};
pub use config::{AppConfig, CliOptions};
pub use network::{start_network_actor, NetworkHandle};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("system operation failed: {0}")]
    System(String),
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("network operation failed: {0}")]
    Network(String),
    #[error("storage operation failed: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, Error>;
