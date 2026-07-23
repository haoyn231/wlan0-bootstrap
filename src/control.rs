use crate::config::{AppConfig, CliCommand};
use crate::network::{NetworkHandle, NetworkRequest, NetworkResponse};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;

const CONTROL_VERSION: u8 = 2;

#[derive(Debug, Deserialize, Serialize)]
struct ControlRequest {
    version: u8,
    #[serde(flatten)]
    request: NetworkRequest,
}

#[derive(Debug, Deserialize, Serialize)]
struct ControlResponse {
    version: u8,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<NetworkResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub async fn start_control_server(
    path: PathBuf,
    group: String,
    network: NetworkHandle,
) -> Result<JoinHandle<Result<()>>> {
    remove_socket_if_present(&path).await?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let listener = UnixListener::bind(&path)
        .with_context(|| format!("failed to bind control socket {}", path.display()))?;
    set_socket_permissions(&path, &group).await?;

    Ok(tokio::spawn(async move {
        loop {
            let (stream, _) = listener
                .accept()
                .await
                .context("control socket accept failed")?;
            let network = network.clone();
            tokio::spawn(async move {
                if let Err(err) = handle_client(stream, network).await {
                    tracing::warn!("control client failed: {err}");
                }
            });
        }
    }))
}

async fn handle_client(stream: UnixStream, network: NetworkHandle) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines
        .next_line()
        .await
        .context("failed to read control request")?
    {
        let response = match serde_json::from_str::<ControlRequest>(&line) {
            Ok(request) if request.version == CONTROL_VERSION => {
                match network.request(request.request).await {
                    Ok(data) => ControlResponse {
                        version: CONTROL_VERSION,
                        ok: true,
                        data: Some(data),
                        error: None,
                    },
                    Err(err) => ControlResponse {
                        version: CONTROL_VERSION,
                        ok: false,
                        data: None,
                        error: Some(err.to_string()),
                    },
                }
            }
            Ok(request) => ControlResponse {
                version: CONTROL_VERSION,
                ok: false,
                data: None,
                error: Some(format!("unsupported control version {}", request.version)),
            },
            Err(err) => ControlResponse {
                version: CONTROL_VERSION,
                ok: false,
                data: None,
                error: Some(format!("invalid NDJSON request: {err}")),
            },
        };
        let line = serde_json::to_vec(&response).context("failed to serialize control response")?;
        writer
            .write_all(&line)
            .await
            .context("failed to write control response")?;
        writer
            .write_all(b"\n")
            .await
            .context("failed to terminate control response")?;
    }
    Ok(())
}

pub async fn run_cli(config: &AppConfig, command: CliCommand) -> Result<()> {
    let request = match command {
        CliCommand::NetworkStatus => NetworkRequest::Status,
        CliCommand::BusinessAp { enabled, persist } => {
            NetworkRequest::SetBusinessAp { enabled, persist }
        }
        CliCommand::Provisioning { enabled } => {
            if enabled {
                NetworkRequest::StartProvisioning
            } else {
                NetworkRequest::StopProvisioning
            }
        }
        CliCommand::Sta { enabled, persist } => NetworkRequest::SetSta { enabled, persist },
        CliCommand::LeaseAcquire {
            purpose,
            ttl_seconds,
        } => NetworkRequest::LeaseAcquire {
            purpose,
            ttl_seconds,
        },
        CliCommand::LeaseRenew {
            lease_id,
            ttl_seconds,
        } => NetworkRequest::LeaseRenew {
            lease_id,
            ttl_seconds,
        },
        CliCommand::LeaseRelease { lease_id } => NetworkRequest::LeaseRelease { lease_id },
        _ => return Err(anyhow!("command is not a control-socket operation")),
    };

    let mut stream = UnixStream::connect(config.control_socket_path())
        .await
        .with_context(|| {
            format!(
                "failed to connect to {}; is wlan0-bootstrap running?",
                config.control_socket_path().display()
            )
        })?;
    let envelope = ControlRequest {
        version: CONTROL_VERSION,
        request,
    };
    let line = serde_json::to_vec(&envelope).context("failed to serialize control request")?;
    stream.write_all(&line).await?;
    stream.write_all(b"\n").await?;
    let mut response = String::new();
    BufReader::new(stream)
        .read_line(&mut response)
        .await
        .context("failed to read control response")?;
    let response: ControlResponse =
        serde_json::from_str(&response).context("invalid control response")?;
    if !response.ok {
        return Err(anyhow!(
            "control command failed: {}",
            response
                .error
                .unwrap_or_else(|| "unknown error".to_string())
        ));
    }
    if let Some(data) = response.data {
        println!(
            "{}",
            serde_json::to_string_pretty(&data).context("failed to render response")?
        );
    }
    Ok(())
}

async fn set_socket_permissions(path: &Path, group: &str) -> Result<()> {
    fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))
        .await
        .with_context(|| format!("failed to chmod {}", path.display()))?;
    let path = path.to_path_buf();
    let group = group.to_string();
    tokio::task::spawn_blocking(move || set_socket_group(&path, &group))
        .await
        .context("socket group task failed")??;
    Ok(())
}

fn set_socket_group(path: &Path, group: &str) -> Result<()> {
    let group = CString::new(group).context("control group contains NUL")?;
    // SAFETY: group 是有效 NUL 结尾字符串；getgrnam 返回的静态条目只在本调用中读取。
    let entry = unsafe { libc::getgrnam(group.as_ptr()) };
    if entry.is_null() {
        return Err(anyhow!("control group does not exist"));
    }
    // SAFETY: entry 已判空，gr_gid 是纯值字段。
    let gid = unsafe { (*entry).gr_gid };
    // SAFETY: geteuid/getegid 无参数且无额外前置条件。
    let current_gid = unsafe { libc::getegid() };
    if gid == current_gid {
        return Ok(());
    }
    let path = CString::new(path.as_os_str().as_bytes()).context("control path contains NUL")?;
    // SAFETY: path 是有效 NUL 结尾路径；uid=-1 表示保持当前 owner，只修改已解析的 gid。
    if unsafe { libc::chown(path.as_ptr(), u32::MAX, gid) } != 0 {
        return Err(std::io::Error::last_os_error()).context("failed to chgrp control socket");
    }
    Ok(())
}

async fn remove_socket_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("failed to remove {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_protocol_is_versioned_ndjson_payload() {
        let request = ControlRequest {
            version: 2,
            request: NetworkRequest::Status,
        };
        let json = serde_json::to_string(&request).expect("request should serialize");
        assert!(json.contains("\"version\":2"));
        assert!(json.contains("\"command\":\"status\""));
    }
}
