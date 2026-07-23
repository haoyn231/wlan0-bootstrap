# wlan0 bootstrap：常驻服务入口与独立网络控制蓝图

## 1. 项目定位

`wlan0-bootstrap` 同时提供两个一等功能域：

1. 常驻的服务发现、健康检查和访问入口。
2. 可独立控制的业务 AP、STA 和配网功能。

程序仍只管理一个物理 Wi‑Fi 接口，默认是 `wlan0`，不是通用 NetworkManager。以太网和 USB 网络由系统管理，本程序只观察地址，不启动 DHCP、不修改路由。

Web 管理入口不依赖 Wi‑Fi 存在或 STA 已联网。无线工具、接口、驱动或 owner 异常只令 `network.observed.backend` 降级，不得导致 Web、状态发布、服务健康检查或本地控制面退出。

## 2. 状态与运行架构

所有 AP/STA 变更通过单一网络命令 actor 串行执行。后端内部可以继续持有自己启动的子进程句柄，但不得再从 Web、主循环和 CLI 分散触发状态转换。

v2 状态分为四个独立维度：

- `NetworkDesiredState`：业务 AP、STA 的持久目标状态。
- `NetworkObservedState`：backend、接口、关联、地址、AP profile、lease 和错误。
- `ProvisioningState`：配网会话、generation、操作占用和并发/时分模式。
- `AccessState`：服务健康、候选链路、mDNS 和首选 URL。

启动顺序固定为：

1. 加载配置和持久状态。
2. 启动状态快照与事件流。
3. 启动 Web、接口/服务观察器和控制 socket。
4. 异步初始化 Wi‑Fi backend。
5. backend 成功后协调 desired state；失败时仅发布降级状态。

`/run/wlan0-bootstrap/status.json` 和 `events.sock` 使用 schema v2。网络状态变化不得清空访问候选。

## 3. AP、STA 与配网策略

`[ap]` 保留为配网 AP profile，`[business_ap]` 为独立业务 AP profile，`[network_policy]` 定义默认 desired state、回退和 lease 上限。

支持的组合：

- AP-only
- STA-only
- AP+STA
- AP/STA 全关闭

默认保持旧业务行为：持久启用 STA、关闭业务 AP、已知网络连接失败时进入配网。

业务 AP 与配网 AP 共用 AP 运行资源，不能同时运行：

- 进入配网前停止业务 AP，但保留其 desired state。
- 配网成功或显式结束后恢复此前业务 AP。
- 业务 AP 运行时启用 STA，若 AP+STA 并发失败，只返回明确错误，不得自动关闭业务 AP。

配网 AP 优先使用 `wlan0_ap + wlan0` 并发；只有 `[network_policy].allow_provisioning_tdm_fallback=true` 时，才允许显式回退到单接口时分流程。连接失败后恢复配网 AP；连接成功后停止配网 AP并恢复业务 AP。

Web 提交 Wi‑Fi 成功后：

- 更新 `networks.toml`。
- 持久设置 `desired.sta_enabled=true`。
- 停止配网会话并协调业务 AP 恢复。

## 4. STA lease

临时联网不修改持久 STA 目标，而是申请带用途和 TTL 的 lease：

- 请求返回唯一 `lease_id`、用途和到期时间。
- TTL 不超过 `[network_policy].lease_max_ttl_seconds`。
- 多个 lease 可并存。
- 最后一个 lease 释放或过期后恢复持久 desired state。
- 调用方异常退出时由 TTL 自动回收。
- 持久 STA 已启用时，lease 不改变最终状态。

## 5. 常驻访问入口

接口观察器使用 `getifaddrs`，只读取配置声明的：

- STA：`[interface].name`
- AP：`[interface].ap_name` 或单接口回退后的物理接口
- 有线：`[interface].ethernet[]`
- USB：`[interface].usb[]`

每个 `[[services]]` 生成业务 AP、配网 AP、STA、有线、USB、mDNS，以及可选 ADB forward 候选。

健康检查支持：

- TCP connect。
- HTTP method/path 和成功状态范围。
- 每服务检查间隔和超时，默认 10 秒和 2 秒。

设备端分别验证本地服务和每个本地 IP 候选。mDNS 与 ADB 是客户端相关链路：只证明设备本地服务健康，并明确保留客户端解析、LAN 可达性或 `adb forward` 尚未由设备端验证的边界。

每个服务输出：

- `preferred_url`：UI 展示的单一主链接。
- `candidates`：完整诊断与降级列表。
- 聚合健康状态。

选路规则：

1. 当前浏览器访问管理页使用的 host 所对应的健康候选。
2. `[network_policy].interface_priority` 中优先的健康 IP 候选。
3. 其他健康 IP 候选。
4. mDNS 候选。
5. 其他客户端相关候选。

只有服务显式配置 `adb_forward_port` 时才生成 ADB URL。设备验证本地业务端口，部署或测试脚本负责建立 host forward。

mDNS 生命周期归属访问观察器：任一符合配置的 LAN 地址变化时重新发布，不再跟随 STA `Connected` 枚举。

`access.json`、`access.txt` 和 `-i` 都是持续更新的 v2 快照。

## 6. 公共接口

Web API 直接发布 v2，不保留旧接口：

- `GET /api/v2/overview`
- `GET /api/v2/access`
- `GET /api/v2/network`
- `GET|POST /api/v2/network/scan`
- `POST /api/v2/network/connect`

Web 页面包含两个标签：

- “服务入口”：默认页，展示服务健康和主链接。
- “网络管理”：展示 desired/observed、配网会话、扫描和 Wi‑Fi 配置。

AP/STA 运维开关不进入未鉴权 Web API，只通过 `/run/wlan0-bootstrap/control.sock` 和 CLI 提供。

控制协议为 schema v2 NDJSON。socket 权限为 `0660`，group 由 `[control].group` 指定。CLI 支持网络状态、业务/配网 AP 启停、STA 持久或临时启停、lease 申请/续期/释放和配网会话控制。

## 7. 持久化与兼容

- 旧 `networks.toml` 和 upload token 保持兼容。
- 新增 `/userdata/wlan0-bootstrap/desired-state.json`，首次启动自动创建。
- 新配置字段全部有 serde 默认值；旧现场配置无需强制重写。
- Wi‑Fi 凭据继续沿用当前明文 passphrase 或历史 raw PSK 格式，不在本次重构中静默迁移。
- rootfs 可只读；运行态写 `/run`，持久状态写配置的 `data_dir`。

## 8. 验证要求

主机自动化至少覆盖：

- v2 schema 和状态维度独立性。
- AP profile 互斥与恢复决策。
- 业务 AP 并发失败保护。
- 多 lease、续期、释放和到期。
- 接口分类、IPv4/IPv6 URL、token 替换。
- TCP/HTTP 健康结果和请求 host 优先选路。
- 无 WLAN/backend 初始化失败时管理页和 v2 API 常驻。
- 控制 socket NDJSON 版本和 `0660` 权限。

真实设备至少覆盖：

- AP-only、STA-only、AP+STA、全关闭。
- 业务 AP 保护。
- 配网并发与单接口时分回退。
- 以太网、USB RNDIS、ADB forward 和 mDNS。
- 接口热插拔。
- 业务服务停止、恢复和仅绑定部分地址时的入口切换。

交付前运行：

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" cargo build --target=aarch64-unknown-linux-musl --release
```
