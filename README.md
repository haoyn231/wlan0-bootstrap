<div align="center">
  <h1 align="center">wlan0-bootstrap</h1>
  <p align="center">面向 Buildroot 单网卡设备的轻量 Wi-Fi 配网守护进程</p>

  <a href="https://github.com/haoyn231/wlan0-bootstrap/actions/workflows/ci.yml"><img src="https://github.com/haoyn231/wlan0-bootstrap/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="./Cargo.toml"><img src="https://img.shields.io/badge/Version-0.1.0-blue" alt="Version 0.1.0"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-green" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/Core-Rust-DEA584" alt="Rust">
  <img src="https://img.shields.io/badge/Targets-ARMv7%20%7C%20AArch64-informational" alt="ARMv7 and AArch64 targets">
</div>

---

## 📖 项目简介

**wlan0-bootstrap** 是一个长期运行在 Buildroot 设备上的 Wi-Fi bootstrap daemon。它统一管理 `wpa_supplicant`、hostapd、dnsmasq、udhcpc 和无线接口状态，通过内嵌 Web 页面完成扫描、配网、连接恢复与状态诊断。

Web 服务从进程启动到退出始终监听通配地址，不依赖 Soft AP 生命周期。即使 `wlan0` 延迟出现、配网 AP 已关闭或 STA 暂时断开，设备仍可通过 USB gadget、Ethernet 或其他已有网络入口访问管理接口。

<p align="center">
  <a href="./docs/DEVICE_TEST_FLOW.md">实机回归流程</a> |
  <a href="./buildroot/TOOLCHAIN.md">交叉编译工具链</a> |
  <a href="https://github.com/haoyn231/wlan0-bootstrap/releases/latest">下载 Release</a> |
  <a href="./docs/README.md">文档索引</a> |
  <a href="https://github.com/haoyn231/wlan0-bootstrap/issues">问题反馈</a>
</p>

### ✨ 核心特性

- **编译期单网卡适配**：通过 Cargo feature 只编入一个硬件实现，当前支持 RTL8723BS 和 AP6256。
- **显式能力模型**：适配器声明 AP/STA 并发、AP 中扫描、连接后保留 AP 和虚拟接口能力；运行配置不能创造硬件不具备的能力。
- **串行网络编排**：单一 network actor 串行执行扫描、AP、STA、连接和计时器操作，避免多个 Web 请求并发修改网卡。
- **会话级失败降级**：AP6256 的虚拟接口、hostapd 或并发连接失败时，仅当前配网会话降级到 TDM；下一次会话重新尝试并发。
- **多访问渠道**：动态发布配网 AP、STA、Ethernet 和 USB gadget 上的 Web 地址，并允许产品 crate 注册额外访问条目。
- **独立 Web 生命周期**：接口缺失、AP 停止和 STA 断线不会终止管理页；非配网状态下写接口明确返回冲突状态。
- **可靠进程与接口清理**：SIGTERM/SIGINT 会关闭子进程、清理本进程拥有的地址、socket 和虚拟接口，不接管或破坏外部 owner。
- **受控凭据持久化**：`networks.toml` 固定使用 `0600`，通过唯一临时文件、`fsync + rename + parent fsync` 原子更新。
- **设备画像与诊断**：采集板卡、驱动、内核模块、总线和 quirk 信息；画像不匹配会告警并写入状态，但不会作为硬启动条件。

---

## 💻 网卡与平台支持

状态说明：✅ 已实现　🧪 已纳入自动化测试，目标设备仍应执行实机回归　🚧 规划中　➖ 不适用

| 能力 | RTL8723BS | AP6256 |
| :--- | :---: | :---: |
| Cargo feature | `wifi-rtl8723bs` | `wifi-ap6256` |
| 典型目标 | ARMv7 / musleabihf | AArch64 / musl |
| 配网拓扑 | `wlan0` 单接口 TDM | 优先 `wlan0_ap + wlan0` 并发 |
| AP 活动时实时扫描 | ➖ | ✅ |
| STA 连接后短期保留 AP | ➖ | ✅ |
| 并发失败后会话级 TDM 降级 | ➖ | ✅ |
| 主接口恢复为 managed 类型 | ✅ | ✅ |
| fake system 命令序列测试 | ✅ | ✅ |
| 实机验收入口 | 🧪 SSC338Q Lite / Infinity6E | ✅ RK3576 + `bcmdhd` / `bcmsdh_sdmmc` |

RTL8723BS 始终使用 TDM。AP6256 默认尝试并发模式，并在 Rockchip + Broadcom 的 TDM 转换路径执行带延迟的 down/up 复位。适配器画像用于诊断实际平台是否符合预期，不作为驱动别名白名单。

---

## 🧭 架构

项目将硬件事实、产品策略和通用流程分开建模：

```text
DeviceProfile ──► Adapter capability ─┐
                                      ├─► 有效 ProvisioningPlan / 决策
运行配置 ───────► Product policy ─────┘              │
                                                     ▼
Web / timer ──► NetworkActor ──► WifiBackend ──► SystemOperations
                                         │             │
                                         ▼             ▼
                                   WifiAdapter    ip / iw / daemons
```

| 组件 | 职责 |
| :--- | :--- |
| `WifiAdapter` | 描述硬件能力、画像匹配、接口布局和网卡专属模式转换 |
| `NetworkActor` | 管理状态转换、配网会话、超时、降级和操作顺序 |
| `WifiBackend` | 执行通用扫描、连接、AP、DHCP 和子进程生命周期 |
| `SystemOperations` | 隔离系统命令边界，支持无硬件命令序列测试 |
| `AccessChannelProvider` | 发现 AP、STA、Ethernet 和 USB 上的可达地址 |
| `AccessExtension` | 将访问渠道映射为核心 Web 或产品自定义服务入口 |

核心网络流程保持为：

```text
Starting → Scanning → Connecting → Connected
                    ↘ Provisioning → Connecting
Connected → Disconnected → Scanning
```

只有 actor 可以发起 Wi-Fi 写操作。Web handler、访问渠道观察器和产品 extension 不直接改变接口状态。

### 核心边界

- 核心只管理一个物理 Wi-Fi 接口，不依赖 NetworkManager。
- Ethernet 和 USB 只观察地址，不管理其 DHCP、路由或链路状态。
- library target 允许外部产品组合服务入口，但核心不内置相机、OTA、上传 token、健康检查或公司服务默认值。
- 产品偏好可以关闭适配器已声明的能力，但不能通过配置开启不存在的硬件能力。
- 不提供未鉴权的远程“开启配网”接口；配网由启动失败回退或受信任的本地控制入口触发。

---

## 🚀 构建与部署

需要 Rust 1.74.1+。目标系统需要提供 `wpa_supplicant`、hostapd、dnsmasq、iproute2、iw 和 udhcpc。

### 编译期网卡选择

必须且只能启用一个 Wi-Fi feature；项目不提供默认 feature，也不支持运行时切换网卡：

```bash
cargo test --locked --features wifi-rtl8723bs
cargo test --locked --features wifi-ap6256
```

无 feature 或同时启用两个 feature 都会在编译期失败。Buildroot 的 [`Config.in`](./buildroot/package/Config.in) 使用 choice 映射到对应 feature。

### 交叉编译

RTL8723BS / ARMv7：

```bash
TARGET=armv7-unknown-linux-musleabihf \
WIFI_FEATURE=wifi-rtl8723bs \
buildroot/build-release.sh
```

AP6256 / AArch64：

```bash
TARGET=aarch64-unknown-linux-musl \
WIFI_FEATURE=wifi-ap6256 \
buildroot/build-release.sh
```

产物位于 `target/<target>/release/wlan0-bootstrap`。工具链安装、离线构建和 linker 配置见 [`buildroot/TOOLCHAIN.md`](./buildroot/TOOLCHAIN.md)，ADB 部署与实机验收见 [`docs/DEVICE_TEST_FLOW.md`](./docs/DEVICE_TEST_FLOW.md)。

---

## ⚙️ 配置

默认配置见 [`configs.toml`](./configs.toml)。常用选项：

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

旧配置缺少 `wifi.prefer_concurrent` 时默认使用 `true`。RTL8723BS 会忽略该偏好并始终使用 TDM；AP6256 可以通过设为 `false` 主动关闭并发。

超时、命令路径、数据目录、AP 参数和 owner 策略也由 TOML 配置。生产环境不应使用 `ownership.force_takeover = true`，除非调用方已经明确验证并授权接管目标接口。

---

## 🌐 Web API

| 方法 | 路径 | 行为 |
| :--- | :--- | :--- |
| `GET` | `/api/status` | 返回状态、配网会话、适配器能力、画像匹配、有效模式和降级原因 |
| `GET` | `/api/scan` | 返回最近一次扫描缓存 |
| `POST` | `/api/scan` | 活动配网期间请求实时扫描；TDM 返回 `409 scan_unavailable_in_tdm` |
| `POST` | `/api/connect` | 活动配网期间提交 SSID 和凭据 |
| `GET` | `/api/access` | 返回当前 AP、STA、Ethernet 和 USB 可达的本服务地址 |

非配网状态调用写接口返回 `409 provisioning_inactive`；已有连接请求尚未结束时返回冲突，而不是并行启动第二次网卡操作。

---

## 🛡️ 稳健性设计

- 适配器修改接口前先检测外部 `wpa_supplicant`、NetworkManager、connman 和 dhcpcd owner。
- 新密码重配网会重启干净的 `wpa_supplicant`，避免旧 network block 干扰。
- DHCP 前清理旧 IPv4，DHCP 后拒绝零地址或多个地址的异常结果。
- Wi-Fi 接口延迟出现时使用非重叠定时重试，Web 服务继续可用。
- AP6256 并发失败会发布会话降级原因，并在下一次会话重新尝试并发。
- cleanup 只处理本进程实际拥有的子进程、socket、地址和虚拟接口。
- 状态快照持续暴露失败代码，不以 AP 恢复成功覆盖原始连接错误。

Broadcom 模式切换说明见 [`BROADCOM_BCMDHD_NOTES.md`](./docs/BROADCOM_BCMDHD_NOTES.md)，改密重配与双 DHCP 排查见 [`Wi-Fi改密后重配网失败与双DHCP问题说明.md`](./docs/Wi-Fi改密后重配网失败与双DHCP问题说明.md)。

---

## 🧪 开发与质量检查

```bash
cargo fmt --check

cargo clippy --all-targets --features wifi-rtl8723bs -- -D warnings
cargo clippy --all-targets --features wifi-ap6256 -- -D warnings

cargo test --locked --features wifi-rtl8723bs
cargo test --locked --features wifi-ap6256
```

CI 会分别测试两种 adapter feature，并验证无 feature 和双 feature 均无法编译。网卡转换、Broadcom reset、会话降级、访问渠道热插拔、Web 生命周期、原子持久化和 owner 清理均应优先通过 fake system 或 actor 测试覆盖，再执行目标硬件回归。

---

## 🗺️ 预期规划

本项目不计划引入通用运行时反射框架。设备 sysfs、device tree 和驱动信息属于设备自省；网卡可替换性继续通过 trait、枚举、显式注册和 Cargo feature 实现。元编程只用于消除固定格式的语法重复，不隐藏真实硬件差异。

完整分析见 [`反射元编程策略设计与Rust适用性分析.md`](./docs/反射元编程策略设计与Rust适用性分析.md)。建议按以下顺序演进：

### 1. 强类型 AP 生命周期策略

- 🚧 用 `ApAfterConnected` 表达立即关闭、保留一段时间和一直开启。
- 🚧 通过纯决策函数合并产品期望、网卡能力和实际连接模式。
- 🚧 在状态中显式报告策略降级，不静默忽略无效配置。
- 🚧 actor 只执行解析后的 `EffectiveApRetention`，不判断具体网卡型号。

### 2. 强化硬件适配边界

- 🚧 将字符串 quirk 收敛为可穷举的 `WifiQuirk` 枚举。
- 🚧 按网卡拆分 adapter 模块，使新增硬件主要新增一个实现文件和一组契约测试。
- 🚧 当布尔能力开始产生非法组合时，将其收敛为 `ApStaCapability` 等领域枚举。
- 🚧 保持网卡专属命令只存在于 adapter/quirk 层。

### 3. 控制状态机与异步任务复杂度

- 🚧 统一 actor 状态发布、计时器创建、generation 失效和关闭路径。
- 🚧 只有转换 hook 明显增长后，才引入 `WifiTransition` 或 `AdapterAction`。
- 🚧 保持单 actor 的网卡写权限，不拆出多个竞争接口所有权的并发服务。

### 4. 按真实产品需求扩展策略

- 🚧 仅当出现“等待云端注册”“最后一个客户端离开后关闭”“断网后重开 AP”“工厂模式常开”等不同算法时，引入 `ProvisioningPolicy` trait。
- 🚧 仅当大量 adapter 声明具有稳定重复格式时考虑声明宏。
- 🚧 仅当同一二进制必须动态支持多种网卡时考虑运行时 adapter registry。
- 🚧 第一阶段配置修改后重启生效；运行时热更新留待存在明确需求时单独设计。

设计边界保持不变：**编译时选择硬件实现和固件能力，运行时配置产品策略，类型系统负责阻止非法状态，actor 负责唯一执行顺序。**

---

## 📦 发布

推送 `vX.Y` 或 `vX.Y.Z` tag 后，Release workflow 会并行构建：

- `wlan0-bootstrap-rtl8723bs-armv7-musleabihf`
- `wlan0-bootstrap-ap6256-aarch64-musl`

构建完成后会创建 GitHub Release，并上传两个静态链接、已 strip 的目标二进制。正式发布前应分别完成 CI、对应设备实机回归和终止清理检查。

---

## 📚 文档

- [`DEVICE_TEST_FLOW.md`](./docs/DEVICE_TEST_FLOW.md)：Buildroot 构建、部署与 Wi-Fi 实机回归。
- [`BROADCOM_BCMDHD_NOTES.md`](./docs/BROADCOM_BCMDHD_NOTES.md)：Rockchip + bcmdhd TDM 模式切换。
- [`RUST_CODE_STYLE.md`](./docs/RUST_CODE_STYLE.md)：Rust、async 和系统编程规范。
- [`GIT_COMMIT_CONVENTION.md`](./docs/GIT_COMMIT_CONVENTION.md)：提交信息与协作约定。
- [`反射元编程策略设计与Rust适用性分析.md`](./docs/反射元编程策略设计与Rust适用性分析.md)：硬件机制、产品策略、编译时裁剪和 Rust 适用性分析。

---

## 📄 许可证

本项目基于 [MIT License](./LICENSE) 发布。欢迎通过 [Issues](https://github.com/haoyn231/wlan0-bootstrap/issues) 和 Pull Request 参与改进。
