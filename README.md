# wlan0 bootstrap

`wlan0-bootstrap` 是面向 Buildroot 的轻量单网卡 Wi‑Fi 配网守护进程。Web 服务从进程启动到退出始终监听通配地址；Wi‑Fi 接口暂时不存在、配网 AP 停止或 STA 断开都不会结束管理页。

## 编译期网卡选择

必须且只能启用一个 Cargo feature，没有默认 feature：

```bash
cargo test --features wifi-rtl8723bs
cargo test --features wifi-ap6256
```

- `wifi-rtl8723bs`：`wlan0` 单接口 TDM，AP 期间不能实时扫描。
- `wifi-ap6256`：优先创建 `wlan0_ap` 运行 AP+STA；虚拟接口、hostapd 或并发连接失败时，本次配网会话降级到 TDM，下一次会话重新尝试并发。

Buildroot 的 [`Config.in`](buildroot/package/Config.in) 使用 choice 映射到这两个 feature。

## 架构边界

- `WifiAdapter` 只描述能力、接口布局和模式切换；通用 backend 管理 `wpa_supplicant`、hostapd、dnsmasq、扫描、DHCP 和凭据。
- AP、STA、扫描和连接由单一 actor 串行执行。
- 有线和 USB 接口只观察地址，不管理 DHCP、路由或接口状态。
- library target 公开 `WifiAdapter`、`AccessChannelProvider` 和 `AccessExtension`；产品 crate 可增加访问条目，核心不内置相机、OTA、上传 token 或公司服务。
- `networks.toml` 保存用户提交的明文密码或 raw PSK，权限固定为 `0600`，通过唯一临时文件、文件 fsync、rename 和父目录 fsync 原子更新。

## 配置

默认配置是 [`configs.toml`](configs.toml)。关键选项：

```toml
[interface]
name = "wlan0"
ap_name = "wlan0_ap"
ethernet = ["eth0"]
usb = ["usb0"]

[wifi]
prefer_concurrent = true

[web]
bind_addr = "0.0.0.0:80"
```

旧配置缺少 `wifi.prefer_concurrent` 时默认 `true`。RTL8723BS 会忽略该偏好并始终使用 TDM；运行配置只能关闭 AP6256 并发，不能开启适配器未声明的能力。

## Web API

- `GET /api/status`：状态、设备画像和适配器诊断。
- `GET /api/scan`：最近一次扫描缓存。
- `POST /api/scan`：活动配网会话中的实时扫描；TDM 返回 `409 scan_unavailable_in_tdm`。
- `POST /api/connect`：活动配网会话中提交凭据。
- `GET /api/access`：当前配网 AP、STA、有线和 USB 可达的本服务地址。

非配网状态调用写接口返回 `409 provisioning_inactive`。核心不提供未鉴权的远程“开启配网”接口。

## 运行和验证

目标系统需要 `wpa_supplicant`、hostapd、dnsmasq、iproute2、iw 和 udhcpc。

```bash
cargo fmt --check
cargo test --features wifi-rtl8723bs
cargo test --features wifi-ap6256
WIFI_FEATURE=wifi-ap6256 buildroot/build-release.sh
```

实机测试流程见 [`docs/DEVICE_TEST_FLOW.md`](docs/DEVICE_TEST_FLOW.md)。
