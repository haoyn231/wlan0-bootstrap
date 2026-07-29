# RK3576 常驻 AP 与 STA 管理验证流程

本文档用于在 ADB 连接的 RK3576 Buildroot 设备上验证 schema v2 实现。测试报告不得记录 Wi‑Fi 密码、raw PSK 或 upload token。

整个回归期间必须持续确认：`wlan0_ap`（或虚拟接口不可用时的 `wlan0`）、`hostapd`、`dnsmasq` 和 `192.168.4.1` 不因 STA 操作消失。

## 1. 前提与构建

主机需要 `adb`、`curl`、`cargo` 和 AArch64 musl target。设备需要：

```text
wpa_supplicant
hostapd
dnsmasq
ip
iw
udhcpc
```

确认只连接一台设备并构建：

```bash
adb devices -l
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
file target/aarch64-unknown-linux-musl/release/wlan0-bootstrap
```

部署：

```bash
REMOTE_BIN=/usr/bin/wlan0-bootstrap \
INSTALL_INIT=1 \
STOP_EXISTING=1 \
START_AFTER=0 \
  buildroot/deploy-adb.sh

adb shell /etc/init.d/S45wlan0-bootstrap start
```

部署脚本默认保留已有 `/userdata/wlan0-bootstrap/config.toml`。只有明确需要覆盖现场配置时才使用 `OVERWRITE_CONFIG=1`。

## 2. userdata 与开机启动

```bash
adb shell cat /proc/mounts
adb shell ls -ld /userdata/wlan0-bootstrap
adb shell ls -l /userdata/wlan0-bootstrap
adb shell cat /userdata/wlan0-bootstrap/.schema-version
adb shell ps -ef
```

通过标准：

- `/userdata` 是真实持久分区。
- 应用目录权限为 `0700`，配置和持久状态为 `0600`。
- daemon 使用 `/userdata/wlan0-bootstrap/config.toml`。
- 只读默认模板只用于首次初始化。
- 没有 `networks.toml` 时 daemon 正常启动，不报告 `NoKnownNetwork` 全局错误。

迁移和烧录边界见 [`USERDATA_PERSISTENCE.md`](USERDATA_PERSISTENCE.md)。

## 3. 管理面、SSE 与设备 AP

建立 ADB 转发：

```bash
adb forward tcp:18080 tcp:80
curl -fsS http://127.0.0.1:18080/
curl -fsS http://127.0.0.1:18080/api/v2/overview
curl -fsS http://127.0.0.1:18080/api/v2/network
curl -fsS http://127.0.0.1:18080/api/v2/network/known
curl -N http://127.0.0.1:18080/api/v2/events
```

另开终端检查 AP：

```bash
adb shell ip -brief address show
adb shell ps -ef | grep -E 'hostapd|dnsmasq|wpa_supplicant'
adb shell cat /run/wlan0-bootstrap/status.json
```

通过标准：

- `network.observed.ap.running=true`。
- AP SSID 为 `wlan0-bootstrap` 或追加设备编号的形式。
- AP 地址为 `192.168.4.1`。
- 正常并发路径使用 `wlan0_ap`，STA 使用 `wlan0`。
- `/api/v2/events` 首条和后续事件都包含完整 `snapshot`。
- 断开并重新发起 SSE 后能立即获得当前快照；Web 页面无需手动刷新。
- backend 故障时静态页面和 v2 API 仍可访问。

## 4. 首次启动无已知网络

不要删除现场 `networks.toml` 来做日常运维。使用 Web“忘记”操作或 API 逐个删除已知网络：

```bash
curl -fsS http://127.0.0.1:18080/api/v2/network/known
curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>"}' \
  http://127.0.0.1:18080/api/v2/network/known/forget
```

清空后重启 daemon，确认：

- station 为中性的 `disconnected`，页面显示“尚未配置网络”。
- `connection_attempt` 可以为空。
- 没有红色 `NoKnownNetwork` 告警。
- 设备 AP、hostapd、dnsmasq 和 `192.168.4.1` 全程存在。

## 5. 新网络连接与凭据提交

刷新扫描并提交凭据：

```bash
curl -fsS -X POST http://127.0.0.1:18080/api/v2/network/scan

curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>","password":"<PASSWORD>"}' \
  http://127.0.0.1:18080/api/v2/network/connect
```

响应应为 `202 Accepted` 并包含 `attempt_id`。持续读取状态：

```bash
curl -fsS http://127.0.0.1:18080/api/v2/network
adb shell ip -brief address show wlan0
adb shell stat -c '%a %n' /userdata/wlan0-bootstrap/networks.toml
```

通过标准：

- `connection_attempt.attempt_id` 与响应一致。
- 尝试状态经过 `queued/connecting` 后变为 `connected`。
- station SSID 和 DHCP 地址正确。
- 成功后 `networks.toml` 才出现该 SSID，权限为 `0600`。
- `GET /api/v2/network/known` 返回 SSID、security、priority、时间和禁用状态，但不包含 `password` 或 `psk`。
- 设备 AP 始终可访问，没有“连接成功后关闭 AP”的行为。

## 6. 错误密码与 Wi‑Fi 改密

对一个新 SSID 提交错误密码，或对现有网络通过“修改密码”提交错误值。

通过标准：

- 当前 `connection_attempt` 为 `failed`，错误只显示在该尝试区域。
- 原有凭据没有被错误值覆盖；新 SSID 不会写入 `networks.toml`。
- `next_retry_at` 按 15、30、60、120、240、300 秒上限递增。
- 再次手动提交会获得新的 `attempt_id`，旧错误不会污染新请求，并把退避重置到首档。
- 提交正确新密码并成功后，才替换保存的凭据。
- AP、hostapd、dnsmasq 和 `192.168.4.1` 全程不消失。

## 7. 上游断电、掉线与恢复

1. 在 STA 已连接时关闭上游 AP。
2. 观察 station、connection attempt 和 `next_retry_at`。
3. 保持设备管理页通过设备 AP 可访问。
4. 恢复上游 AP。

通过标准：

- 掉线后设备 AP 仍运行。
- STA 自动重连失败后按退避调度。
- 上游恢复后无需人工刷新或重启即可重新连接。
- 成功后退避计数清零，`next_retry_at` 为空。

## 8. 已知网络管理

连接指定已知网络：

```bash
curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>"}' \
  http://127.0.0.1:18080/api/v2/network/known/connect
```

禁用或启用：

```bash
curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>","enabled":false}' \
  http://127.0.0.1:18080/api/v2/network/known/set-enabled
```

忘记：

```bash
curl -fsS \
  -H 'Content-Type: application/json' \
  --data '{"ssid":"<SSID>"}' \
  http://127.0.0.1:18080/api/v2/network/known/forget
```

通过标准：

- 非法空 SSID 或超过 32 字节的 SSID 返回 `400`。
- 并发操作返回 `409 busy`。
- 禁用或忘记当前网络会先断开 STA，并立即调度其他已启用网络。
- 禁用非当前网络不打断当前连接。
- 忘记网络后重启不会恢复该条目。
- 所有操作都不影响设备 AP。

## 9. 并发不可用保护

在可控测试配置或故障注入中令 `wlan0_ap` 创建失败，重启 daemon。

通过标准：

- daemon 允许 `wlan0` 固定承载设备 AP。
- station/connection attempt 明确报告 `ap_sta_concurrency_unavailable` 或 `conflict`。
- 不得出现先停止 AP、再尝试 STA、失败后恢复 AP 的时分日志。
- 旧配置 `allow_provisioning_tdm_fallback=true` 不改变上述行为。

## 10. 兼容 CLI

```bash
adb shell /usr/bin/wlan0-bootstrap network status
adb shell /usr/bin/wlan0-bootstrap ap business start
adb shell /usr/bin/wlan0-bootstrap ap provisioning start
adb shell /usr/bin/wlan0-bootstrap ap business stop --temporary
adb shell /usr/bin/wlan0-bootstrap ap provisioning stop
```

通过标准：

- 两个旧 `start` 命令幂等，不重启已运行 AP。
- 两个旧 `stop` 命令返回“permanent device AP cannot be stopped”冲突。
- 只有 `/etc/init.d/S45wlan0-bootstrap stop` 或进程退出会停止 AP。
- `control.sock` 权限为 `0660`，组由 `[control].group` 指定。

## 11. 重启持久化与最终记录

```bash
adb reboot
adb wait-for-device
adb shell cat /run/wlan0-bootstrap/status.json
adb shell ip -brief address show
adb shell stat -c '%a %n' /userdata/wlan0-bootstrap/networks.toml
```

最终报告应包含：

- 主机和设备二进制 SHA-256。
- 首次无网络、已有网络自动连接、错误密码、改密、上游恢复、禁用/忘记当前网络和重启结果。
- `status.json` 中 AP、station、connection attempt、backend 和 access 状态。
- `wlan0_ap`、hostapd、dnsmasq、`192.168.4.1` 在各步骤前后的证据。
- 每个业务服务的 `preferred_url`、候选列表和实际健康结果。

测试完成后：

```bash
adb forward --remove tcp:18080
```
