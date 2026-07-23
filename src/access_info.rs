use crate::status::{AccessState, CandidateHealth, SCHEMA_VERSION};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs as std_fs;
use std::path::Path;
use tokio::fs;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PersistedAccessInfo {
    pub schema_version: u8,
    pub access: AccessState,
}

impl PersistedAccessInfo {
    pub fn new(access: AccessState) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            access,
        }
    }
}

pub async fn persist_access_info(
    json_path: &Path,
    text_path: &Path,
    info: &PersistedAccessInfo,
) -> Result<()> {
    // access.json/access.txt 是持续更新的访问快照，不再代表某次 STA 成功的历史结果。
    if let Some(parent) = json_path.parent() {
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
    match std_fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(anyhow::anyhow!(
            "no access snapshot found at {}; ensure the daemon is running",
            path.display()
        )),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn render_access_text(info: &PersistedAccessInfo) -> String {
    let mut out = format!(
        "wlan0-bootstrap access information (schema v{})\nUpdated: {}\n",
        info.schema_version, info.access.updated_at
    );
    if let Some(hostname) = &info.access.hostname {
        out.push_str(&format!("mDNS hostname: {hostname}\n"));
    }
    out.push_str("\nServices:\n");
    if info.access.services.is_empty() {
        out.push_str("- No configured services.\n");
        return out;
    }

    for service in &info.access.services {
        out.push_str(&format!(
            "- {} ({}){} [{}]\n",
            service.name,
            service.id,
            if service.primary { " [primary]" } else { "" },
            format!("{:?}", service.health).to_lowercase()
        ));
        if let Some(url) = &service.preferred_url {
            out.push_str(&format!("  Preferred: {url}\n"));
        }
        for candidate in &service.candidates {
            let marker = match candidate.health {
                CandidateHealth::Healthy => "healthy",
                CandidateHealth::Unhealthy => "unhealthy",
                CandidateHealth::ClientDependent => "client-dependent",
                CandidateHealth::Unknown => "unknown",
            };
            out.push_str(&format!(
                "  - {:?} [{}]: {}\n",
                candidate.kind, marker, candidate.url
            ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{AccessService, MdnsState, ServiceHealth};

    #[test]
    fn renders_v2_access_text_without_sta_dependency() {
        let info = PersistedAccessInfo::new(AccessState {
            updated_at: 42,
            hostname: Some("device.local".to_string()),
            mdns: MdnsState::Published,
            last_error: None,
            services: vec![AccessService {
                id: "camera".to_string(),
                name: "Camera".to_string(),
                primary: true,
                preferred_url: Some("http://192.168.100.1:1080/".to_string()),
                health: ServiceHealth::Healthy,
                candidates: Vec::new(),
            }],
        });
        let text = render_access_text(&info);
        assert!(text.contains("schema v2"));
        assert!(text.contains("Preferred: http://192.168.100.1:1080/"));
    }
}
