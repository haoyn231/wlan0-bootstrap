# wlan0 bootstrap

`wlan0-bootstrap` 是面向 RK3576 Buildroot 设备的常驻访问入口和轻量 Wi‑Fi 控制守护进程。它只管理配置声明的 Wi‑Fi 接口，同时只读观察以太网和 USB 地址，为业务服务持续生成访问入口。

## 运行边界

- `[ap]` 是唯一设备 AP，SSID 为 `wlan0-bootstrap[-设备编号]`，默认地址为 `192.168.4.1`。
- 后端就绪后先启动设备 AP，再加载和连接已知 STA 网络。设备 AP 只在 daemon 退出时停止。
- STA 扫描、连接、掉线、密码错误和 DHCP 失败不得停止 `hostapd`、`dnsmasq` 或移除 AP 地址。
- 优先使用 `wlan0_ap + wlan0` 并发。虚拟 AP 不可用时，`wlan0` 固定承载 AP，STA 报告并发不可用；不执行关闭 AP 的单接口时分回退。
- 没有 `networks.toml` 或没有已启用网络是正常空状态，不是全局错误。
- Web、状态发布、服务健康检查和访问入口不依赖 STA 联网。Wi‑Fi 后端失败只令网络功能降级，daemon 仍常驻。
- 有线和 USB 地址只观察，不修改其 DHCP、路由或接口状态。

目标系统需要：

```text
wpa_supplicant
hostapd
dnsmasq
ip
iw
udhcpc
```

## 启动顺序

1. 加载配置和兼容 desired state。
2. 启动 schema v2 状态文件、事件发布、Web、接口观察和控制 socket。
3. 异步准备 Wi‑Fi backend。
4. 启动常驻设备 AP。
5. 加载已知网络；列表为空时进入中性的未配置状态，否则尝试 STA。

STA 自动连接失败后按 `15、30、60、120、240、300` 秒退避，之后保持 300 秒上限。连接成功、手动连接或已知网络配置变更会重置退避。

## 持久文件

默认运行时配置：

```text
/userdata/wlan0-bootstrap/config.toml
```

固件只安装只读默认模板：

```text
/usr/share/wlan0-bootstrap/defaults/config.toml
```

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

`networks.toml` 保持现有 TOML 格式，通过原子替换写入并强制权限 `0600`。密码字符串和 64 位 raw PSK 均保持兼容。Web API 只返回脱敏后的已知网络元数据，不返回 `psk` 或密码。

迁移、烧录和 OTA 边界见 [`docs/USERDATA_PERSISTENCE.md`](docs/USERDATA_PERSISTENCE.md)。

## 配置

设备 AP 使用 `[ap]`：

```toml
[ap]
ssid_prefix = "wlan0-bootstrap"
password = "12345678"
gateway_cidr = "192.168.4.1/24"
bind_addr = "192.168.4.1:80"
dhcp_range = "192.168.4.100,192.168.4.200,12h"
hw_mode = "g"
channel = 6
wpa = 2
wpa_key_mgmt = "WPA-PSK"
wpa_pairwise = "CCMP"
rsn_pairwise = "CCMP"
```

下列旧字段仍允许解析，但不再影响 AP 生命周期或 STA 回退行为：

- `[business_ap]`
- `network_policy.business_ap_enabled`
- `network_policy.provision_on_sta_failure`
- `network_policy.allow_provisioning_tdm_fallback`
- `provisioning.concurrent_ap_sta_enabled`
- `provisioning.retain_ap_after_connected_seconds`
- 旧 desired state 中的 `business_ap_enabled`

旧 desired state 的 AP 开关会自动规范为 `true`。`network_policy.sta_enabled`、STA lease、接口观察间隔和服务优先级仍有效。

## schema v2 状态

状态顶层保持：

```json
{
  "schema_version": 2,
  "network": {
    "desired": {},
    "observed": {
      "backend": {},
      "ap": {},
      "station": {},
      "connection_attempt": {}
    }
  },
  "provisioning": {},
  "access": { "services": [] }
}
```

`network.observed.connection_attempt` 表示最新一次 STA 尝试，包含：

- `attempt_id`
- `ssid`
- `source`：`startup`、`retry`、`reconnect`、`manual` 或 `known_network`
- `state`：`queued`、`connecting`、`connected` 或 `failed`
- 当前尝试的局部错误
- `created_at`、`updated_at` 和 `next_retry_at`

新尝试会完整替换旧尝试，避免历史错误污染新的手动请求。STA 普通失败只写入此字段；AP、后端和存储故障才进入全局错误。

`provisioning`、业务 AP role 和旧 desired AP 字段仅为 schema v2 兼容保留。

## Web API

现有接口：

- `GET /api/v2/overview`
- `GET /api/v2/access`
- `GET /api/v2/network`
- `GET|POST /api/v2/network/scan`
- `POST /api/v2/network/connect`
- `GET /api/v2/qr?url=...`

网络管理接口：

- `GET /api/v2/network/known`
- `POST /api/v2/network/known/connect`
- `POST /api/v2/network/known/set-enabled`
- `POST /api/v2/network/known/forget`
- `GET /api/v2/events`

`POST /api/v2/network/connect` 和已知网络连接接口返回 `202 Accepted` 与 `attempt_id`。浏览器通过 SSE 接收完整状态事件；断线由 `EventSource` 自动重连，并保留低频轮询兜底。

示例：

```bash
curl -H 'Content-Type: application/json' \
  --data '{"ssid":"Home","password":"new-password"}' \
  http://192.168.4.1/api/v2/network/connect

curl http://192.168.4.1/api/v2/network/known

curl -H 'Content-Type: application/json' \
  --data '{"ssid":"Home","enabled":false}' \
  http://192.168.4.1/api/v2/network/known/set-enabled
```

新网络或修改密码只有在关联和 DHCP 实际成功后才写入 `networks.toml`；失败时保留原凭据。禁用或忘记当前网络会断开 STA，并立即调度其他已启用网络。

## 本地 CLI 与兼容命令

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

旧 AP `start` 命令是幂等的常驻设备 AP 启动别名。旧 AP `stop` 命令明确返回冲突：daemon 运行期间不能关闭永久设备 AP。

## 开发验证

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

真实设备回归见 [`docs/DEVICE_TEST_FLOW.md`](docs/DEVICE_TEST_FLOW.md)。
