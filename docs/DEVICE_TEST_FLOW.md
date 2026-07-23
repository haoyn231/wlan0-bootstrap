# RK3576 设备验证流程

本文档用于在 ADB 连接的 RK3576 Buildroot 设备上验证当前 v2 实现。
密码、upload token 和其他现场凭据不应写入测试报告。

## 1. 前提

主机需要：

```bash
adb
curl
cargo
rustup
```

设备需要：

```sh
wpa_supplicant
hostapd
dnsmasq
ip
iw
udhcpc
```

确认只连接一台设备：

```bash
adb devices -l
```

## 2. 构建与部署

```bash
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release

file target/aarch64-unknown-linux-musl/release/wlan0-bootstrap

REMOTE_BIN=/usr/bin/wlan0-bootstrap \
INSTALL_INIT=1 \
STOP_EXISTING=1 \
START_AFTER=0 \
  buildroot/deploy-adb.sh

adb shell /etc/init.d/S45wlan0-bootstrap start
```

部署脚本默认保留已有 `/userdata/wlan0-bootstrap/config.toml`。
只有明确需要覆盖现场配置时才使用 `OVERWRITE_CONFIG=1`。

## 3. userdata 与开机启动

```bash
adb shell cat /proc/mounts
adb shell ls -ld /userdata/wlan0-bootstrap
adb shell ls -l /userdata/wlan0-bootstrap
adb shell cat /userdata/wlan0-bootstrap/.schema-version
adb shell ps -ef
```

通过标准：

- `/userdata` 由真实持久分区挂载。
- 应用目录权限为 `0700`，配置和持久状态为 `0600`。
- daemon 使用 `--config /userdata/wlan0-bootstrap/config.toml`。
- `/usr/share/wlan0-bootstrap/defaults/config.toml` 只是首次启动模板。
- 已有 userdata 配置不会被重启或重新部署覆盖。

迁移和烧录边界见 [`USERDATA_PERSISTENCE.md`](USERDATA_PERSISTENCE.md)。

## 4. Web 与 v2 API

通过 ADB 转发设备端口 80：

```bash
adb forward tcp:18080 tcp:80
curl -fsS http://127.0.0.1:18080/
curl -fsS http://127.0.0.1:18080/api/v2/overview
curl -fsS http://127.0.0.1:18080/api/v2/network
curl -fsS http://127.0.0.1:18080/api/v2/access
```

即使 `wlan0` 不存在、驱动尚未加载或 backend 报错，静态页面和 v2 API 仍应可访问。
网络异常通过 `network.observed.backend` 和 `network.observed.last_error` 报告。

测试完成后清理转发：

```bash
adb forward --remove tcp:18080
```

## 5. STA 扫描与配网

刷新扫描：

```bash
curl -fsS -X POST http://127.0.0.1:18080/api/v2/network/scan
```

提交凭据：

```bash
curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>","password":"<PASSWORD>"}' \
  http://127.0.0.1:18080/api/v2/network/connect
```

连接请求返回 `202 Accepted` 后，继续读取：

```bash
curl -fsS http://127.0.0.1:18080/api/v2/network
adb shell ip -brief address show wlan0
```

通过标准：

- `network.observed.phase` 为 `Connected`。
- `network.observed.station.state` 为 `connected`。
- station SSID 和 IPv4 地址正确。
- 配网 AP 按策略退出，不污染 station 观测字段。
- `/userdata/wlan0-bootstrap/networks.toml` 保存凭据，文件权限为 `0600`。

## 6. 服务入口与 OTA 管理界面

```bash
curl -fsS http://127.0.0.1:18080/api/v2/access
adb shell ss -ltnp
adb shell curl -fsS http://127.0.0.1:18081/ui/
```

默认配置声明 `device-ota` 服务，端口为 `18081`，页面和健康检查路径均为 `/ui/`。
当 `usb0=192.168.100.1` 且服务返回 2xx/3xx 时，`access.services[]` 中应出现：

```text
http://192.168.100.1:18081/ui/
```

如果 `18081` 未监听或 `/ui/` 返回失败状态，候选应保留但标记为 `unhealthy`，
`preferred_url` 不应选中该候选。

## 7. 重启与 WLAN 延迟加载

```bash
adb reboot
adb wait-for-device
adb shell cat /run/wlan0-bootstrap/status.json
adb shell ip -brief address show wlan0
```

通过标准：

- init 不等待 `/sys/class/net/wlan0` 即启动 daemon。
- 驱动尚未创建 `wlan0` 时，Web 和控制 socket 已可用。
- actor 会串行重试 backend 初始化，不会永久停在 `interface_missing`。
- 接口就绪后自动连接已知 Wi-Fi。

## 8. 控制 socket

```bash
adb shell ls -l /run/wlan0-bootstrap/control.sock
adb shell /usr/bin/wlan0-bootstrap network status
adb shell /usr/bin/wlan0-bootstrap -i
```

`control.sock` 应为 `0660`，组由 `[control].group` 指定。
AP/STA 运维开关只通过本地 CLI/socket 提供，不放入未鉴权 Web API。

## 9. 失败路径

至少覆盖：

- 错误 Wi-Fi 密码：报告结构化错误，配网入口可再次使用。
- 目标 SSID 消失：不破坏已保存的其他已知网络。
- 外部 owner 占用 `wlan0`：报告 `interface_busy`，不误杀外部进程。
- DHCP 失败：不把无 IPv4 的关联误报为 `Connected`。
- 业务服务停止：只降级对应服务候选，管理页与其他候选保持。

## 10. 交付前检查

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

实机最终记录应包含：

- 主机和设备二进制 SHA-256。
- `status.json` 中的 network/provisioning/access v2 状态。
- STA 地址、userdata 文件权限和重启后自动连接结果。
- 每个服务的 `preferred_url`、候选列表和实际健康结果。
