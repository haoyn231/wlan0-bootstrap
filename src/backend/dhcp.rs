use super::WpaCtrlBackend;
use anyhow::{anyhow, Context, Result};
use std::time::Duration;
use tokio::process::Command;

impl WpaCtrlBackend {
    pub(super) async fn run_dhcp(&self) -> Result<Option<String>> {
        tracing::info!(
            "starting DHCP client: interface={}",
            self.config.interface.name
        );
        self.flush_interface_ipv4().await.with_context(|| {
            format!(
                "failed to clear stale IPv4 addresses before DHCP on {}",
                self.config.interface.name
            )
        })?;

        let mut child = Command::new(&self.config.commands.udhcpc)
            .arg("-i")
            .arg(&self.config.interface.name)
            .arg("-q")
            .arg("-n")
            .spawn()
            .context("failed to start udhcpc")?;

        let status = match tokio::time::timeout(
            Duration::from_secs(self.config.timeouts.dhcp_seconds),
            child.wait(),
        )
        .await
        {
            Ok(result) => result.context("failed to wait for udhcpc")?,
            Err(_) => {
                let _ = child.kill().await;
                tracing::warn!(
                    "DHCP timed out: interface={} timeout={}s",
                    self.config.interface.name,
                    self.config.timeouts.dhcp_seconds
                );
                return Err(anyhow!("dhcp_timeout"));
            }
        };

        if !status.success() {
            tracing::warn!(
                "DHCP failed: interface={} status={}",
                self.config.interface.name,
                status
            );
            return Err(anyhow!("dhcp_failed"));
        }

        let addresses = self.read_interface_ipv4_addresses().await?;
        if addresses.len() > 1 {
            tracing::warn!(
                "DHCP completed but {} has multiple IPv4 addresses: {:?}",
                self.config.interface.name,
                addresses
            );
            return Err(anyhow!("multiple_ipv4_addresses_after_dhcp"));
        }

        let ip = addresses
            .first()
            .map(|addr| addr.address.clone())
            .ok_or_else(|| anyhow!("dhcp_no_address"))?;
        tracing::info!(
            "DHCP completed: interface={} ip={:?}",
            self.config.interface.name,
            ip
        );
        Ok(Some(ip))
    }

    async fn read_interface_ipv4_addresses(&self) -> Result<Vec<Ipv4Address>> {
        // DHCP 客户端成功后，再用系统 ip 命令读取接口地址。
        // udhcpc 的脚本行为在不同 Buildroot 产品上可能不同，直接解析 stdout 不稳。
        let output = Command::new(&self.config.commands.ip)
            .arg("-4")
            .arg("-o")
            .arg("addr")
            .arg("show")
            .arg("dev")
            .arg(&self.config.interface.name)
            .output()
            .await
            .context("failed to read interface IPv4 address")?;

        if !output.status.success() {
            tracing::warn!(
                "failed to read IPv4 address: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(Vec::new());
        }

        Ok(parse_ipv4_addresses(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ipv4Address {
    address: String,
    secondary: bool,
    dynamic: bool,
}

fn parse_ipv4_addresses(output: &str) -> Vec<Ipv4Address> {
    output.lines().filter_map(parse_ipv4_address_line).collect()
}

fn parse_ipv4_address_line(line: &str) -> Option<Ipv4Address> {
    let mut parts = line.split_whitespace();
    while let Some(part) = parts.next() {
        if part != "inet" {
            continue;
        }

        let cidr = parts.next()?;
        let flags = parts.collect::<Vec<_>>();
        return Some(Ipv4Address {
            address: cidr
                .split_once('/')
                .map_or(cidr, |(address, _)| address)
                .to_string(),
            secondary: flags.contains(&"secondary"),
            dynamic: flags.contains(&"dynamic"),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_ipv4_addr_extracts_cidr_address() {
        let output = "2: wlan0    inet 192.168.1.24/24 brd 192.168.1.255 scope global wlan0\n";

        assert_eq!(
            parse_ipv4_addresses(output),
            vec![Ipv4Address {
                address: "192.168.1.24".to_string(),
                secondary: false,
                dynamic: false,
            }]
        );
    }

    #[test]
    fn parse_ipv4_addresses_preserves_multiple_address_flags() {
        let output = "\
7: wlan0    inet 192.168.110.26/24 brd 192.168.110.255 scope global noprefixroute wlan0
7: wlan0    inet 192.168.110.154/24 brd 192.168.110.255 scope global secondary dynamic noprefixroute wlan0
";

        assert_eq!(
            parse_ipv4_addresses(output),
            vec![
                Ipv4Address {
                    address: "192.168.110.26".to_string(),
                    secondary: false,
                    dynamic: false,
                },
                Ipv4Address {
                    address: "192.168.110.154".to_string(),
                    secondary: true,
                    dynamic: true,
                }
            ]
        );
    }
}
