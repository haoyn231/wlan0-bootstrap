# wlan0 bootstrap

`wlan0-bootstrap` 是面向 RK3576 Buildroot 设备的常驻访问入口和轻量 Wi‑Fi 控制守护进程。它不是 NetworkManager 替代品：程序只接管配置声明的单个 Wi‑Fi 接口，但会只读观察以太网和 USB 网络地址，为业务服务生成持续更新的访问入口。

## 运行边界

- Web 管理页、状态发布、服务健康检查和访问入口不依赖 `wlan0` 或 STA 联网。
- Wi‑Fi 接口、驱动、系统命令或 owner 冲突只令网络功能降级，daemon 不因此退出。
- AP、STA 和配网由单一命令 actor 串行变更，未鉴权 Web API 不提供 AP/STA 运维开关。
- 业务 AP 和配网 AP 共用一套 `hostapd`/`dnsmasq` 资源，互斥切换；配网结束后按 desired state 恢复业务 AP。
- 有线和 USB 地址只观察，不修改 DHCP、路由或接口状态。

目标系统需要：

- `wpa_supplicant`
- `hostapd`
- `dnsmasq` 
- `ip`
- `iw`
- `udhcpc`

## 启动顺序

1. 加载配置、`networks.toml` 和 `desired-state.json`。
2. 启动 v2 状态文件与事件流。
3. 启动 Web 管理页、接口/健康观察器和本地控制 socket。
4. 异步初始化 Wi‑Fi backend，并按持久 desired state 协调业务 AP 和 STA。
5. 默认先连接已知 Wi‑Fi；失败时按策略进入配网 AP。

Buildroot init 不等待 `/sys/class/net/wlan0`。默认配置位于：

```text
/userdata/wlan0-bootstrap/config.toml
```

`/userdata` 是独立持久化分区。固件只把只读默认模板安装到：

```text
/usr/share/wlan0-bootstrap/defaults/config.toml
```

init 启动前先确认 `/userdata` 已挂载；运行时配置不存在时才从默认模板复制，
已有配置不会因 OTA 或开发烧录被覆盖。不要通过 rootfs overlay 直接向
`/userdata` 写入文件，否则挂载后这些文件会被真实分区遮住。
迁移、烧录和 OTA 行为详见 [`docs/USERDATA_PERSISTENCE.md`](docs/USERDATA_PERSISTENCE.md)。

## 配置

现有配置保持可读。新增主要配置段：

```toml
[business_ap]
ssid = "wlan0-business"
password = "12345678"
gateway_cidr = "192.168.5.1/24"
dhcp_range = "192.168.5.100,192.168.5.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"

[network_policy]
sta_enabled = true
business_ap_enabled = false
provision_on_sta_failure = true
allow_provisioning_tdm_fallback = true
lease_max_ttl_seconds = 3600
observer_interval_seconds = 5
interface_priority = ["business_ap", "provisioning_ap", "ethernet", "usb", "station"]

[control]
group = "root"
```

每个 `[[services]]` 支持 TCP 或 HTTP 健康检查，以及显式 ADB host forward 端口：

```toml
[[services]]
id = "camera"
name = "相机服务"
port = 1080
path = "/"
primary = true
adb_forward_port = 11080

[services.health]
kind = "http"
path = "/health"
method = "GET"
success_status_min = 200
success_status_max = 399
interval_seconds = 10
timeout_ms = 2000
```

未提供 `[business_ap]`、`[network_policy]`、`[control]` 或 `[services.health]` 时使用 serde 默认值；默认行为仍是持久启用 STA、关闭业务 AP、连接失败进入配网。

默认配置还声明了 OTA 客户端管理界面：

```toml
[[services]]
id = "device-ota"
name = "OTA 管理界面"
port = 18081
path = "/ui/"

[services.health]
kind = "http"
path = "/ui/"
method = "GET"
success_status_min = 200
success_status_max = 399
interval_seconds = 10
timeout_ms = 2000
```

当 `usb0` 地址为 `192.168.100.1` 且健康检查通过时，服务入口为
`http://192.168.100.1:18081/ui/`。

## v2 状态与访问入口

运行时文件：

```text
/run/wlan0-bootstrap/status.json
/run/wlan0-bootstrap/events.sock
/run/wlan0-bootstrap/control.sock
```

持久文件：

```text
/userdata/wlan0-bootstrap/networks.toml
/userdata/wlan0-bootstrap/desired-state.json
/userdata/wlan0-bootstrap/access.json
/userdata/wlan0-bootstrap/access.txt
```

`status.json` 和事件流直接发布 schema v2，顶层维度为：

```json
{
  "schema_version": 2,
  "network": {
    "desired": {},
    "observed": {}
  },
  "provisioning": {},
  "access": {
    "services": []
  }
}
```

每个服务包含 `preferred_url`、聚合健康状态和完整 `candidates`。IP 候选会在设备端做端到端 TCP/HTTP 检查；mDNS 和 ADB 候选明确标为客户端相关链路，不伪装为已完成客户端验证。

`access.json`、`access.txt` 和 `wlan0-bootstrap -i` 都表示持续更新的 v2 访问快照，不再表示“上一次 STA 成功结果”。

## Web API

旧 `/api/*` 接口不保留。当前接口：

- `GET /api/v2/overview`
- `GET /api/v2/access`
- `GET /api/v2/network`
- `GET|POST /api/v2/network/scan`
- `POST /api/v2/network/connect`
- `GET /api/v2/qr?url=...`

管理页默认展示“服务入口”，并提供独立的“网络管理”标签。浏览器请求的 `Host` 与某个健康候选匹配时，该候选优先成为 `preferred_url`。

## 本地 CLI 与控制 socket

`control.sock` 使用版本化 NDJSON，权限为 `0660`，组由 `[control].group` 指定。CLI 通过该 socket 操作：

```bash
wlan0-bootstrap network status
wlan0-bootstrap ap business start
wlan0-bootstrap ap business stop --temporary
wlan0-bootstrap ap provisioning start
wlan0-bootstrap ap provisioning stop
wlan0-bootstrap sta enable
wlan0-bootstrap sta disable
wlan0-bootstrap sta lease acquire ota 300
wlan0-bootstrap sta lease renew LEASE_ID 300
wlan0-bootstrap sta lease release LEASE_ID
wlan0-bootstrap -i
```

多个 STA lease 可并存，TTL 受配置上限约束；最后一个 lease 释放或过期后恢复持久 desired state。

## 开发验证

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" cargo build --target=aarch64-unknown-linux-musl --release
```

更多设备操作、持久化和历史问题文档见 [`docs/README.md`](docs/README.md)。

真实设备网络回归见 [docs/DEVICE_TEST_FLOW.md](docs/DEVICE_TEST_FLOW.md)。本次 RK3576 v2 部署和实机结果见 [docs/RK3576_V2_DEVICE_TEST_REPORT.md](docs/RK3576_V2_DEVICE_TEST_REPORT.md)。
