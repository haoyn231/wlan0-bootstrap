# wlan0 bootstrap

`wlan0 bootstrap` 是一个面向当前 Buildroot AIoT 设备的轻量 Wi-Fi bootstrap 守护进程。

这个仓库是当前设备的特化实现。现场测试确认该设备支持 `wlan0_ap + wlan0` AP/STA 并发，因此程序默认使用 `wlan0` 做 STA，并优先使用 `wlan0_ap` 做临时配网 AP；如果虚拟 AP 创建或并发连接失败，再回退到单接口流程。Soft AP 名称由配置中的 `ssid_prefix` 加 `[discovery].device_id` 组成，例如 `wlan0-bootstrap-001`；`device_id` 同时作为 mDNS 主机名后缀。核心流程：

1. 开机自启。
2. 加载运行时配置。
3. 加载已知 Wi-Fi 列表。
4. 启动进程级 Web Server，固定监听 `[web].bind_addr`（默认 `0.0.0.0:80`）。
5. 启动 `wpa_supplicant`。
6. 先扫描附近 Wi-Fi。
7. 如果扫描到已知网络，自动连接并运行 DHCP。
8. 如果没有可用已知网络，或全部连接失败，进入 Soft AP 配网模式。
9. 用户可通过 Soft AP 或 USB RNDIS Web UI 提交新的 Wi-Fi。
10. 设备连接家庭 Wi-Fi；如果平台支持 `wlan0_ap + wlan0` 并发，配网 AP 会在连接成功后短时保留。
11. Soft AP 关闭后，Web Server 仍可通过 USB `192.168.100.1` 或 STA 地址访问。
12. 成功页展示业务服务的 `http://<STA IP>:<端口>/` 主入口，并把 `.local` 地址作为备用入口。
13. 联网后发布 mDNS 主机名和 HTTP 服务，便于在局域网重新发现设备。
14. 业务服务访问入口会持久化到 `/persist/wlan0-bootstrap/access.json` 和 `/persist/wlan0-bootstrap/access.txt`。
15. 状态通过本地文件和 Unix socket 事件流发布给外部程序。

本项目不是完整 NetworkManager 替代品，不代理业务流量，不依赖 App 或云端发现服务。mDNS 是辅助链路；用户访问业务服务的主链路是状态页给出的 IP 地址。

## 当前依赖

核心 Wi-Fi/AP/DHCP 功能仍调用系统工具：

- `wpa_supplicant`
- `hostapd`
- `dnsmasq`
- `ip`
- `iw`（用于按需创建 `wlan0_ap` 虚拟 AP 接口）
- `udhcpc`

后续可以逐步替换部分实现，但当前重构阶段优先稳定外围结构。

## 配置

默认运行时配置路径：

```text
/persist/wlan0-bootstrap/config.toml
```

也可以通过命令行指定：

```bash
wlan0-bootstrap --config /path/to/config.toml
```

默认配置缺失、不可读或内容无效时，程序会直接退出，避免在 persist 未挂载时使用另一份配置继续运行。

## 持久化数据

默认已知网络列表：

```text
/persist/wlan0-bootstrap/networks.toml
```

最近一次成功联网后的业务服务访问入口：

```text
/persist/wlan0-bootstrap/access.json
/persist/wlan0-bootstrap/access.txt
```

`access.json` 供程序化消费，`access.txt` 供命令行查询。首次配网成功页只在配网流程中展示；后续设备开机自动连接已知 Wi-Fi 时，可以在设备 terminal 执行：

```sh
wlan0-bootstrap -i
```

该命令会打印最近一次成功连接后生成的业务服务 IP 主入口和 mDNS 备用入口。

默认运行时状态：

```text
/run/wlan0-bootstrap/status.json
/run/wlan0-bootstrap/events.sock
```

`status.json` 是当前状态快照。`events.sock` 是 newline-delimited JSON 事件流，供音频、屏幕、LED 等外部程序订阅。

主程序不再直接播放音频或控制提示硬件。

## mDNS 发现

STA 连接成功并获得 IPv4 地址后，程序会继续提供只读状态 API，并通过 mDNS 发布：

- `<hostname>.local`
- `_http._tcp.local.`

默认配置里 `[discovery].device_id` 为空，此时 hostname 是固定的 `wlan-bootstrap.local`，Soft AP SSID 是固定的 `wlan0-bootstrap`。现场给设备写入编号并重启后，hostname 会变成 `wlan-bootstrap-<device_id>.local`，Soft AP SSID 也复用同一个后缀，例如 `wlan0-bootstrap-001`，便于识别同一台设备。

mDNS 失败不会影响 Wi-Fi 主连接状态；错误会写入 `status.json` 的 `discovery` 字段，并通过 `events.sock` 发布。业务服务访问地址仍以 `access_urls[].urls.ip` 为准。

## 业务服务入口

产品可在配置中声明固定业务服务：

```toml
[[services]]
id = "camera"
name = "相机服务"
port = 1080
path = "/"
primary = true
```

连接成功后 `/api/status` 会返回 `access_urls`，同时程序会把同一份入口持久化到 `/persist/wlan0-bootstrap/access.json` 和 `/persist/wlan0-bootstrap/access.txt`。每个服务包含 IP 主入口和 mDNS 备用入口，例如：

```json
{
  "address": "192.168.110.133",
  "hostname": "wlan-bootstrap-001.local",
  "access_urls": [
    {
      "id": "camera",
      "name": "相机服务",
      "primary": true,
      "urls": {
        "ip": "http://192.168.110.133:1080/",
        "mdns": "http://wlan-bootstrap-001.local:1080/"
      }
    }
  ],
  "provisioning_ap": {
    "retained": true,
    "remaining_seconds": 72,
    "interface": "wlan0_ap",
    "concurrent": true
  }
}
```

如果没有配置 `[[services]]`，Web UI 和 `access.txt` 只显示诊断入口。

## Web 配网与 USB 访问

Web Server 在守护进程启动后只启动一次，默认监听 `[web].bind_addr = "0.0.0.0:80"`，不会再跟随 Soft AP 启停。可用入口包括：

- Soft AP：`http://192.168.4.1/`
- USB RNDIS：`http://192.168.100.1/`
- 联网后：`http://<STA IP>/`
- 调试：`adb forward tcp:18080 tcp:80` 后访问 `http://127.0.0.1:18080/`

AP 内 DNS 会劫持到配网页，`http://headcam.setup/` 仅保证在 AP 内可用。USB RNDIS 与 AP/STA 并行，由系统的单一 configfs 复合 gadget 同时提供 ADB、ACM 和 RNDIS；不要再启动 `g_ether` 或第二套 gadget 脚本。

主要 API：

- `GET /api/scan`
- `POST /api/scan`
- `GET /api/status`
- `POST /api/connect`

`GET /api/scan` 返回当前扫描缓存。`POST /api/scan` 会在 `wlan0_ap + wlan0` 并发配网模式下触发一次新的 STA 扫描并刷新缓存；如果当前回退到单接口 AP 模式，会返回错误，避免扫描打断配网 AP。

`GET/POST /api/scan` 和 `POST /api/connect` 只在配网会话有效时开放；设备已联网或正在自动重连时返回 `409`，避免 USB/STA 请求与 Wi-Fi 主状态机竞争。静态 UI、`/api/status`、`/api/backend_kind` 和 `/api/qr` 在整个进程生命周期内可访问。

`POST /api/connect` 只表示请求已接收，真实连接结果通过 `/api/status` 查询。

## 命令行

除了默认启动守护进程外，二进制还支持：

```sh
wlan0-bootstrap -h        # 查看帮助
wlan0-bootstrap -v        # 查看版本
wlan0-bootstrap -i        # 打印最近一次成功联网后的服务访问入口
```

如果使用了非默认配置路径，查询访问入口时也可以指定：

```sh
wlan0-bootstrap --config /path/to/config.toml -i
```

## 现场手动测试

手动在设备上运行时，程序优先读取：

```text
/persist/wlan0-bootstrap/config.toml
```

该文件缺失时程序会直接失败，不再静默回退到二进制内置配置。Soft AP 名称以实际读取到的 `ssid_prefix` 和 `[discovery].device_id` 为准，密码以实际读取到的配置为准，可以在设备上确认：

```sh
grep -n '^ssid_prefix\|^password\|^device_id' /persist/wlan0-bootstrap/config.toml
```

如果要强制进入配网 AP 流程，需要先清掉已知网络，否则设备可能开机直接连接已保存的 Wi-Fi：

```sh
killall wlan0-bootstrap hostapd dnsmasq wpa_supplicant 2>/dev/null
iw dev wlan0_ap del 2>/dev/null
rm -f /persist/wlan0-bootstrap/networks.toml
RUST_LOG=debug /root/wlan0-bootstrap
```

正确的 AP+STA 并发日志应包含：

```text
creating provisioning AP interface: phy_interface=wlan0 ap_interface=wlan0_ap
hostapd started: interface=wlan0_ap
dnsmasq started: interface=wlan0_ap
connecting STA while retaining provisioning AP
STA connection succeeded with provisioning AP retained
```

如果日志显示 `hostapd started: interface=wlan0` 或 `switching from provisioning AP to STA connection`，说明没有走并发保留路径；需要检查运行的二进制是否为最新版本、`/persist/wlan0-bootstrap/config.toml` 是否存在，以及配置中是否启用了 `concurrent_ap_sta_enabled`。

## 构建

```bash
cargo build --release
```

默认设备版本为 aarch64 musl，可直接使用 `rust-lld` 编译，不需要 `cross`：

```bash
rustup target add aarch64-unknown-linux-musl
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

仓库也提供面向设备部署的封装脚本：

```bash
buildroot/build-release.sh
buildroot/deploy-adb.sh
```

主机工具链安装见 [buildroot/TOOLCHAIN.md](buildroot/TOOLCHAIN.md)。

## 开发文档

- [AGENT.md](AGENT.md)：后续 AI/开发者入口说明。
- [docs/HANDOVER.md](docs/HANDOVER.md)：工作交接说明。
- [docs/REFACTOR_BLUEPRINT.md](docs/REFACTOR_BLUEPRINT.md)：重构蓝图。
- [docs/RUST_CODE_STYLE.md](docs/RUST_CODE_STYLE.md)：Rust 代码规范。
- [docs/DEVICE_TEST_FLOW.md](docs/DEVICE_TEST_FLOW.md)：真实 Buildroot 设备测试流程。
- [docs/MDNS_DISCOVERY_BLUEPRINT.md](docs/MDNS_DISCOVERY_BLUEPRINT.md)：mDNS 设备发现功能蓝图。
- [docs/MDNS_COMPATIBILITY_TEST_PLAN.md](docs/MDNS_COMPATIBILITY_TEST_PLAN.md)：mDNS 跨系统兼容性测试方案。
- [docs/BROADCOM_BCMDHD_NOTES.md](docs/BROADCOM_BCMDHD_NOTES.md)：RK + Broadcom bcmdhd 模式切换问题说明。

## 验证

```bash
cargo check
cargo clippy -- -D warnings
```

## License

MIT
