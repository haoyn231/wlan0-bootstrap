use crate::access_info::{persist_access_info, PersistedAccessInfo};
use crate::config::{AppConfig, HealthCheckKind, ServiceConfig};
use crate::discovery::{build_discovery_info, MdnsPublisher};
use crate::status::{
    unix_timestamp, AccessCandidate, AccessLinkKind, AccessService, AccessState, ApRole,
    CandidateHealth, MdnsState, ServiceHealth, StatusPublisher,
};
use anyhow::{anyhow, Context, Result};
use std::collections::HashMap;
use std::ffi::CStr;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceAddress {
    pub interface: String,
    pub address: IpAddr,
    pub kind: AccessLinkKind,
}

pub fn start_access_observer(
    config: Arc<AppConfig>,
    status: Arc<StatusPublisher>,
    upload_token: String,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut mdns = MdnsPublisher::new(config.discovery.clone());
        let mut published_addresses = Vec::new();
        let mut last_checks = HashMap::new();
        let mut last_address_key = String::new();
        loop {
            if let Err(err) = observe_once(
                &config,
                &status,
                &upload_token,
                &mut mdns,
                &mut published_addresses,
                &mut last_checks,
                &mut last_address_key,
            )
            .await
            {
                tracing::warn!("access observation failed: {err}");
            }
            sleep(Duration::from_secs(observation_interval(&config))).await;
        }
    })
}

async fn observe_once(
    config: &AppConfig,
    status: &StatusPublisher,
    upload_token: &str,
    mdns: &mut MdnsPublisher,
    published_addresses: &mut Vec<IpAddr>,
    last_checks: &mut HashMap<String, u64>,
    last_address_key: &mut String,
) -> Result<()> {
    let snapshot = status.snapshot().await;
    let addresses = collect_interface_addresses(config, &snapshot.network.observed.ap)?;
    let previous_success = snapshot
        .access
        .services
        .iter()
        .flat_map(|service| service.candidates.iter())
        .filter_map(|candidate| {
            candidate
                .last_success_at
                .map(|timestamp| (candidate.url.clone(), timestamp))
        })
        .collect::<HashMap<_, _>>();
    let hostname = crate::discovery::resolve_discovery_hostname(config)
        .await
        .ok();
    let address_key = addresses
        .iter()
        .map(|address| format!("{}={}", address.interface, address.address))
        .collect::<Vec<_>>()
        .join(",");
    let addresses_changed = address_key != *last_address_key;
    let previous_services = snapshot
        .access
        .services
        .into_iter()
        .map(|service| (service.id.clone(), service))
        .collect::<HashMap<_, _>>();
    let now = unix_timestamp();
    let mut services = Vec::with_capacity(config.services.len());
    for service in &config.services {
        let due = last_checks
            .get(&service.id)
            .map(|last| now.saturating_sub(*last) >= service.health.interval_seconds)
            .unwrap_or(true);
        if addresses_changed || due {
            services.push(
                observe_service(
                    config,
                    service,
                    &addresses,
                    hostname.as_deref(),
                    upload_token,
                    &previous_success,
                )
                .await,
            );
            last_checks.insert(service.id.clone(), now);
        } else if let Some(previous) = previous_services.get(&service.id) {
            services.push(previous.clone());
        } else {
            services.push(
                observe_service(
                    config,
                    service,
                    &addresses,
                    hostname.as_deref(),
                    upload_token,
                    &previous_success,
                )
                .await,
            );
            last_checks.insert(service.id.clone(), now);
        }
    }
    *last_address_key = address_key;

    let mdns_state = reconcile_mdns(config, status, mdns, published_addresses, &addresses).await;
    let access = AccessState {
        updated_at: unix_timestamp(),
        hostname,
        mdns: mdns_state.0,
        last_error: mdns_state.1,
        services,
    };
    status.set_access(access.clone()).await?;
    if let Err(err) = persist_access_info(
        &config.access_info_path(),
        &config.access_text_path(),
        &PersistedAccessInfo::new(access),
    )
    .await
    {
        tracing::warn!("failed to persist v2 access snapshot: {err}");
    }
    Ok(())
}

async fn observe_service(
    config: &AppConfig,
    service: &ServiceConfig,
    addresses: &[InterfaceAddress],
    hostname: Option<&str>,
    upload_token: &str,
    previous_success: &HashMap<String, u64>,
) -> AccessService {
    // 先验证服务是否在设备本机监听，再分别验证每个可访问地址；两者分开记录，
    // 避免把“进程存活”误当作所有链路都可达。
    let loopback_health = check_service(service, IpAddr::V4(Ipv4Addr::LOCALHOST)).await;
    let mut candidates = Vec::new();
    for address in addresses {
        let result = check_service(service, address.address).await;
        let url = build_url(
            address.address,
            service.port,
            &service.path,
            service.query.as_deref(),
            upload_token,
        );
        candidates.push(candidate_from_result(
            address.kind,
            Some(address.interface.clone()),
            Some(address.address.to_string()),
            url,
            result,
            previous_success,
        ));
    }
    candidates.sort_by_key(|candidate| candidate_priority(config, candidate.kind));

    let local_service_healthy = loopback_health.healthy
        || candidates
            .iter()
            .any(|candidate| candidate.health == CandidateHealth::Healthy);
    if let Some(hostname) = hostname {
        let url = build_named_url(
            hostname,
            service.port,
            &service.path,
            service.query.as_deref(),
            upload_token,
        );
        candidates.push(client_dependent_candidate(
            AccessLinkKind::Mdns,
            url,
            local_service_healthy,
            "mDNS resolution and client LAN reachability are verified by the client",
            previous_success,
        ));
    }
    if let Some(port) = service.adb_forward_port {
        let url = build_named_url(
            "127.0.0.1",
            port,
            &service.path,
            service.query.as_deref(),
            upload_token,
        );
        candidates.push(client_dependent_candidate(
            AccessLinkKind::Adb,
            url,
            local_service_healthy,
            "adb forward must be established by the deployment or test client",
            previous_success,
        ));
    }

    let health = aggregate_health(&candidates);
    let preferred_url = choose_preferred(&candidates, None);
    AccessService {
        id: service.id.clone(),
        name: service.name.clone(),
        primary: service.primary,
        preferred_url,
        health,
        candidates,
    }
}

async fn check_service(service: &ServiceConfig, address: IpAddr) -> HealthResult {
    let socket = SocketAddr::new(address, service.port);
    let started = Instant::now();
    let result = timeout(Duration::from_millis(service.health.timeout_ms), async {
        let mut stream = TcpStream::connect(socket)
            .await
            .with_context(|| format!("TCP connect to {socket} failed"))?;
        if matches!(service.health.kind, HealthCheckKind::Tcp) {
            return Ok(());
        }

        let host = format_host(address);
        let request = format!(
            "{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
            service.health.method.to_uppercase(),
            service.health.path,
            host,
            service.port
        );
        stream
            .write_all(request.as_bytes())
            .await
            .context("failed to write HTTP health request")?;
        let mut response = [0_u8; 512];
        let size = stream
            .read(&mut response)
            .await
            .context("failed to read HTTP health response")?;
        let status = parse_http_status(&response[..size])?;
        if status < service.health.success_status_min || status > service.health.success_status_max
        {
            return Err(anyhow!("HTTP health returned status {status}"));
        }
        Ok(())
    })
    .await;

    match result {
        Ok(Ok(())) => HealthResult {
            healthy: true,
            latency_ms: Some(started.elapsed().as_millis() as u64),
            error: None,
        },
        Ok(Err(err)) => HealthResult {
            healthy: false,
            latency_ms: None,
            error: Some(err.to_string()),
        },
        Err(_) => HealthResult {
            healthy: false,
            latency_ms: None,
            error: Some(format!(
                "health check timed out after {} ms",
                service.health.timeout_ms
            )),
        },
    }
}

#[derive(Debug)]
struct HealthResult {
    healthy: bool,
    latency_ms: Option<u64>,
    error: Option<String>,
}

fn candidate_from_result(
    kind: AccessLinkKind,
    interface: Option<String>,
    address: Option<String>,
    url: String,
    result: HealthResult,
    previous_success: &HashMap<String, u64>,
) -> AccessCandidate {
    let last_success_at = if result.healthy {
        Some(unix_timestamp())
    } else {
        previous_success.get(&url).copied()
    };
    AccessCandidate {
        kind,
        interface,
        address,
        url,
        health: if result.healthy {
            CandidateHealth::Healthy
        } else {
            CandidateHealth::Unhealthy
        },
        verified: true,
        latency_ms: result.latency_ms,
        last_success_at,
        error: result.error,
    }
}

fn client_dependent_candidate(
    kind: AccessLinkKind,
    url: String,
    local_service_healthy: bool,
    message: &str,
    previous_success: &HashMap<String, u64>,
) -> AccessCandidate {
    AccessCandidate {
        kind,
        interface: None,
        address: None,
        url: url.clone(),
        health: if local_service_healthy {
            CandidateHealth::ClientDependent
        } else {
            CandidateHealth::Unhealthy
        },
        verified: false,
        latency_ms: None,
        last_success_at: previous_success.get(&url).copied(),
        error: Some(message.to_string()),
    }
}

async fn reconcile_mdns(
    config: &AppConfig,
    status: &StatusPublisher,
    mdns: &mut MdnsPublisher,
    published_addresses: &mut Vec<IpAddr>,
    addresses: &[InterfaceAddress],
) -> (MdnsState, Option<String>) {
    if !config.discovery.mdns_enabled || !config.discovery.http_service_enabled {
        mdns.stop().await;
        published_addresses.clear();
        return (MdnsState::Disabled, None);
    }
    let selected = addresses
        .iter()
        .map(|address| address.address)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        mdns.stop().await;
        published_addresses.clear();
        return (MdnsState::Stopped, None);
    }
    if *published_addresses == selected {
        return (MdnsState::Published, None);
    }

    let info = match build_discovery_info(config, &selected).await {
        Ok(info) => info,
        Err(err) => return (MdnsState::Failed, Some(err.to_string())),
    };
    let _ = status
        .set_mdns_publishing(
            info.hostname.clone(),
            selected[0].to_string(),
            info.http_port,
        )
        .await;
    match mdns.publish(&info).await {
        Ok(()) => {
            *published_addresses = selected;
            (MdnsState::Published, None)
        }
        Err(err) => (MdnsState::Failed, Some(err.to_string())),
    }
}

pub fn access_for_request_host(access: &AccessState, host_header: Option<&str>) -> AccessState {
    let mut selected = access.clone();
    let host = host_header.and_then(normalize_host_header);
    for service in &mut selected.services {
        service.preferred_url = choose_preferred(&service.candidates, host.as_deref());
    }
    selected
}

fn choose_preferred(candidates: &[AccessCandidate], request_host: Option<&str>) -> Option<String> {
    if let Some(host) = request_host {
        if let Some(candidate) = candidates.iter().find(|candidate| {
            candidate.health == CandidateHealth::Healthy
                && url_host(&candidate.url).as_deref() == Some(host)
        }) {
            return Some(candidate.url.clone());
        }
    }
    candidates
        .iter()
        .find(|candidate| candidate.health == CandidateHealth::Healthy)
        .or_else(|| {
            candidates.iter().find(|candidate| {
                candidate.kind == AccessLinkKind::Mdns
                    && candidate.health == CandidateHealth::ClientDependent
            })
        })
        .or_else(|| {
            candidates
                .iter()
                .find(|candidate| candidate.health == CandidateHealth::ClientDependent)
        })
        .map(|candidate| candidate.url.clone())
}

fn aggregate_health(candidates: &[AccessCandidate]) -> ServiceHealth {
    if candidates
        .iter()
        .any(|candidate| candidate.health == CandidateHealth::Healthy)
    {
        ServiceHealth::Healthy
    } else if candidates
        .iter()
        .any(|candidate| candidate.health == CandidateHealth::ClientDependent)
    {
        ServiceHealth::Degraded
    } else if candidates.is_empty() {
        ServiceHealth::Unknown
    } else {
        ServiceHealth::Unhealthy
    }
}

fn observation_interval(config: &AppConfig) -> u64 {
    config.network_policy.observer_interval_seconds.max(1)
}

fn candidate_priority(config: &AppConfig, kind: AccessLinkKind) -> usize {
    let key = match kind {
        AccessLinkKind::BusinessAp => "business_ap",
        AccessLinkKind::ProvisioningAp => "provisioning_ap",
        AccessLinkKind::Station => "station",
        AccessLinkKind::Ethernet => "ethernet",
        AccessLinkKind::Usb => "usb",
        AccessLinkKind::Mdns => "mdns",
        AccessLinkKind::Adb => "adb",
    };
    config
        .network_policy
        .interface_priority
        .iter()
        .position(|value| value == key)
        .unwrap_or(usize::MAX)
}

fn build_url(
    address: IpAddr,
    port: u16,
    path: &str,
    query: Option<&str>,
    upload_token: &str,
) -> String {
    build_named_url(&format_host(address), port, path, query, upload_token)
}

fn build_named_url(
    host: &str,
    port: u16,
    path: &str,
    query: Option<&str>,
    upload_token: &str,
) -> String {
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let query = query
        .map(|value| value.replace("{device_token}", upload_token))
        .filter(|value| !value.is_empty())
        .map(|value| format!("?{value}"))
        .unwrap_or_default();
    format!("http://{host}:{port}{path}{query}")
}

fn format_host(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => format!("[{address}]"),
    }
}

fn normalize_host_header(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('[') {
        return rest.split_once(']').map(|(host, _)| host.to_string());
    }
    Some(value.split(':').next().unwrap_or(value).to_string())
}

fn url_host(url: &str) -> Option<String> {
    let authority = url.split_once("//")?.1.split('/').next()?;
    normalize_host_header(authority)
}

fn parse_http_status(response: &[u8]) -> Result<u16> {
    let text = std::str::from_utf8(response).context("HTTP response is not UTF-8")?;
    let line = text
        .lines()
        .next()
        .ok_or_else(|| anyhow!("empty HTTP response"))?;
    let status = line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("missing HTTP status"))?;
    status.parse::<u16>().context("invalid HTTP status")
}

pub fn collect_interface_addresses(
    config: &AppConfig,
    ap: &crate::status::ApObservedState,
) -> Result<Vec<InterfaceAddress>> {
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs 在成功时返回由 libc 分配的链表；本函数只在链表有效期内读取，
    // 并在所有路径结束前调用 freeifaddrs。ifa_addr 仍会逐项判空。
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(std::io::Error::last_os_error()).context("getifaddrs failed");
    }
    let mut addresses = Vec::new();
    let mut current = head;
    while !current.is_null() {
        // SAFETY: current 来自 getifaddrs 链表且循环仅沿 ifa_next 前进；字段读取前已判空。
        let item = unsafe { &*current };
        if !item.ifa_addr.is_null() {
            // SAFETY: ifa_name 是由 getifaddrs 保证以 NUL 结尾的接口名。
            let interface = unsafe { CStr::from_ptr(item.ifa_name) }
                .to_string_lossy()
                .into_owned();
            if let Some(kind) = classify_interface(config, ap, &interface) {
                // SAFETY: sockaddr 的实际类型由 sa_family 标识，下面只按 AF_INET/AF_INET6 转型。
                let family = unsafe { (*item.ifa_addr).sa_family as i32 };
                let address = if family == libc::AF_INET {
                    // SAFETY: family 已确认是 AF_INET。
                    let sockaddr = unsafe { &*(item.ifa_addr as *const libc::sockaddr_in) };
                    Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(
                        sockaddr.sin_addr.s_addr,
                    ))))
                } else if family == libc::AF_INET6 {
                    // SAFETY: family 已确认是 AF_INET6。
                    let sockaddr = unsafe { &*(item.ifa_addr as *const libc::sockaddr_in6) };
                    Some(IpAddr::V6(Ipv6Addr::from(sockaddr.sin6_addr.s6_addr)))
                } else {
                    None
                };
                if let Some(address) = address.filter(is_usable_address) {
                    addresses.push(InterfaceAddress {
                        interface,
                        address,
                        kind,
                    });
                }
            }
        }
        current = item.ifa_next;
    }
    // SAFETY: head 是 getifaddrs 成功返回的原始链表头，且仅释放一次。
    unsafe { libc::freeifaddrs(head) };
    addresses.sort_by(|left, right| {
        candidate_priority(config, left.kind)
            .cmp(&candidate_priority(config, right.kind))
            .then_with(|| left.interface.cmp(&right.interface))
            .then_with(|| left.address.to_string().cmp(&right.address.to_string()))
    });
    addresses.dedup();
    Ok(addresses)
}

fn classify_interface(
    config: &AppConfig,
    ap: &crate::status::ApObservedState,
    interface: &str,
) -> Option<AccessLinkKind> {
    if ap.running && ap.interface.as_deref() == Some(interface) {
        return match ap.role {
            Some(ApRole::Business) => Some(AccessLinkKind::BusinessAp),
            Some(ApRole::Provisioning) => Some(AccessLinkKind::ProvisioningAp),
            None => None,
        };
    }
    if interface == config.interface.name {
        return Some(AccessLinkKind::Station);
    }
    if config
        .interface
        .ethernet
        .iter()
        .any(|name| name == interface)
    {
        return Some(AccessLinkKind::Ethernet);
    }
    if config.interface.usb.iter().any(|name| name == interface) {
        return Some(AccessLinkKind::Usb);
    }
    None
}

fn is_usable_address(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            !address.is_loopback() && !address.is_unspecified() && !address.is_multicast()
        }
        IpAddr::V6(address) => {
            !address.is_loopback()
                && !address.is_unspecified()
                && !address.is_multicast()
                && (address.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{ApObservedState, CandidateHealth};

    #[test]
    fn request_host_prefers_matching_healthy_candidate() {
        let access = AccessState {
            updated_at: 0,
            hostname: None,
            mdns: MdnsState::Stopped,
            last_error: None,
            services: vec![AccessService {
                id: "svc".to_string(),
                name: "Service".to_string(),
                primary: true,
                preferred_url: None,
                health: ServiceHealth::Healthy,
                candidates: vec![
                    healthy_candidate("http://10.0.0.2:80/"),
                    healthy_candidate("http://192.168.100.1:80/"),
                ],
            }],
        };
        let selected = access_for_request_host(&access, Some("192.168.100.1:8080"));
        assert_eq!(
            selected.services[0].preferred_url.as_deref(),
            Some("http://192.168.100.1:80/")
        );
    }

    #[test]
    fn interface_classification_respects_declared_names_and_ap_role() {
        let config =
            AppConfig::load_from_str(include_str!("../configs.toml")).expect("config should parse");
        let ap = ApObservedState {
            running: true,
            role: Some(ApRole::Business),
            interface: Some("wlan0_ap".to_string()),
            ssid: None,
            address: None,
            concurrent: true,
        };
        assert_eq!(
            classify_interface(&config, &ap, "wlan0_ap"),
            Some(AccessLinkKind::BusinessAp)
        );
        assert_eq!(
            classify_interface(&config, &ap, "usb0"),
            Some(AccessLinkKind::Usb)
        );
    }

    #[test]
    fn url_builder_brackets_ipv6_and_substitutes_token() {
        let url = build_url(
            "2001:db8::1".parse().expect("IPv6 should parse"),
            8000,
            "/upload",
            Some("token={device_token}"),
            "abc",
        );
        assert_eq!(url, "http://[2001:db8::1]:8000/upload?token=abc");
    }

    #[test]
    fn default_device_ota_service_builds_usb_url() {
        let config =
            AppConfig::load_from_str(include_str!("../configs.toml")).expect("config should parse");
        let service = config
            .services
            .iter()
            .find(|service| service.id == "device-ota")
            .expect("device OTA service should exist");
        let url = build_url(
            "192.168.100.1".parse().expect("USB IPv4 should parse"),
            service.port,
            &service.path,
            service.query.as_deref(),
            "",
        );

        assert_eq!(url, "http://192.168.100.1:18081/ui/");
    }

    fn healthy_candidate(url: &str) -> AccessCandidate {
        AccessCandidate {
            kind: AccessLinkKind::Ethernet,
            interface: Some("eth0".to_string()),
            address: None,
            url: url.to_string(),
            health: CandidateHealth::Healthy,
            verified: true,
            latency_ms: Some(1),
            last_success_at: Some(1),
            error: None,
        }
    }
}
