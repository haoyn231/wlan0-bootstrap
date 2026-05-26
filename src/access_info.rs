use crate::status::ServiceAccess;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs as std_fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::fs;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PersistedAccessInfo {
    pub updated_at: u64,
    pub ssid: String,
    pub address: Option<String>,
    pub hostname: Option<String>,
    pub access_urls: Vec<ServiceAccess>,
}

impl PersistedAccessInfo {
    pub fn new(
        ssid: String,
        address: Option<String>,
        hostname: Option<String>,
        access_urls: Vec<ServiceAccess>,
    ) -> Self {
        Self {
            updated_at: unix_timestamp(),
            ssid,
            address,
            hostname,
            access_urls,
        }
    }
}

pub async fn persist_access_info(
    json_path: &Path,
    text_path: &Path,
    info: &PersistedAccessInfo,
) -> Result<()> {
    // 访问入口需要放在 data_dir 下持久化。
    // 首次配网后的 Web 成功页只出现一次，后续自动联网时终端脚本依赖这里的文件输出入口。
    if let Some(parent) = json_path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    if let Some(parent) = text_path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }

    let json = serde_json::to_vec_pretty(info).context("failed to serialize access info")?;
    atomic_write(json_path, &json).await?;
    atomic_write(text_path, render_access_text(info).as_bytes()).await?;
    Ok(())
}

pub fn read_access_text(path: &Path) -> Result<String> {
    // 该函数服务于 `wlan0-bootstrap -i`。
    // CLI 查询不应启动 tokio runtime 之外的网络流程，只读取上次成功联网留下的持久化文本。
    match std_fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(anyhow::anyhow!(
            "no persisted access information found at {}; connect the device to Wi-Fi once, then run `wlan0-bootstrap -i` again",
            path.display()
        )),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn render_access_text(info: &PersistedAccessInfo) -> String {
    let mut out = String::new();
    out.push_str("wlan0-bootstrap access information\n");
    out.push_str(&format!("Updated: {}\n", info.updated_at));
    out.push_str(&format!("SSID: {}\n", info.ssid));
    if let Some(address) = &info.address {
        out.push_str(&format!("IP: {}\n", address));
    }
    if let Some(hostname) = &info.hostname {
        out.push_str(&format!("Hostname: {}\n", hostname));
    }

    if info.access_urls.is_empty() {
        out.push_str("\nServices:\n");
        match (&info.address, &info.hostname) {
            (Some(address), _) => {
                out.push_str(&format!("- Diagnostic: http://{}/\n", address));
            }
            (None, Some(hostname)) => {
                out.push_str(&format!(
                    "- Diagnostic: http://{}/\n",
                    hostname.trim_end_matches('.')
                ));
            }
            (None, None) => {
                out.push_str("- No service URL is available yet.\n");
            }
        }
        return out;
    }

    out.push_str("\nServices:\n");
    for service in &info.access_urls {
        out.push_str(&format!(
            "- {} ({}){}\n",
            service.name,
            service.id,
            if service.primary { " [primary]" } else { "" }
        ));
        if let Some(ip) = &service.urls.ip {
            out.push_str(&format!("  IP: {}\n", ip));
        }
        if let Some(mdns) = &service.urls.mdns {
            out.push_str(&format!("  mDNS: {}\n", mdns));
        }
    }
    out
}

async fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp_path = path.with_extension("tmp");
    fs::write(&temp_path, bytes)
        .await
        .with_context(|| format!("failed to write {}", temp_path.display()))?;
    fs::rename(&temp_path, path)
        .await
        .with_context(|| format!("failed to replace {}", path.display()))?;
    Ok(())
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{ServiceAccess, ServiceAccessUrls};

    #[test]
    fn renders_service_access_text() {
        let info = PersistedAccessInfo {
            updated_at: 42,
            ssid: "Home".to_string(),
            address: Some("192.168.1.8".to_string()),
            hostname: Some("wlan-bootstrap-a1b2c3.local".to_string()),
            access_urls: vec![ServiceAccess {
                id: "camera".to_string(),
                name: "Camera".to_string(),
                primary: true,
                urls: ServiceAccessUrls {
                    ip: Some("http://192.168.1.8:1080/".to_string()),
                    mdns: Some("http://wlan-bootstrap-a1b2c3.local:1080/".to_string()),
                },
            }],
        };

        let text = render_access_text(&info);

        assert!(text.contains("SSID: Home"));
        assert!(text.contains("- Camera (camera) [primary]"));
        assert!(text.contains("IP: http://192.168.1.8:1080/"));
        assert!(text.contains("mDNS: http://wlan-bootstrap-a1b2c3.local:1080/"));
    }
}
