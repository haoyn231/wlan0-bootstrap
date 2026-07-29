# AGENT.md

## 代码规范

所有 Rust 代码修改必须遵守 [docs/RUST_CODE_STYLE.md](docs/RUST_CODE_STYLE.md)。
所有 Git 提交信息必须遵守 [docs/GIT_COMMIT_CONVENTION.md](docs/GIT_COMMIT_CONVENTION.md)。

生成或审查代码时必须重点检查：

- 无意义 `clone`
- 滥用 `Arc<Mutex<_>>`
- production path 中的 `unwrap`、`expect`、`panic!`
- async 代码中的阻塞调用
- Java/Python 风格的 Service、Manager、Factory、Singleton 抽象
- 本可借用却强行接收 `String`、`Vec` 的 API
- 嵌入式敏感路径中的隐藏堆分配
- 缺少上下文的错误传播
- 没有 `SAFETY` 注释的 `unsafe`

如果确实需要例外，必须在代码附近或变更说明中解释原因。

## 中文注释规范

本项目面向嵌入式设备和系统工具编排，源码中的注释应使用中文，并优先解释“为什么这样做”和“边界在哪里”。

必须写中文注释的场景：

- 状态转换、主循环决策、失败回退和重连逻辑。
- 调用系统工具的位置，例如 `wpa_supplicant`、`hostapd`、`dnsmasq`、`ip`、`udhcpc`。
- 进程归属、socket 清理、force takeover 等可能影响设备网络状态的敏感操作。
- 持久化数据格式、原子写入、明文 Wi-Fi 密码等安全或兼容性取舍。
- async 中使用 `spawn_blocking`、锁、channel、timeout 等并发控制的位置。

不要写机械注释，例如“给变量赋值”“调用函数”。注释应帮助后续开发者理解硬件约束、Buildroot 环境假设、系统工具边界和失败处理策略。

## 项目方向

项目名称为 **wlan0 bootstrap**。

代码包、二进制和目录建议使用 kebab-case：

- 显示名称：`wlan0 bootstrap`
- crate/package/binary 名称：`wlan0-bootstrap`
- 仓库目录：`wlan0-bootstrap`

当前实现边界以 [README.md](README.md)、本文档和 [`docs/README.md`](docs/README.md)
列出的现行文档为准，不再维护已完成实施的历史重构蓝图。

## 边界决策

本项目不是完整 NetworkManager 替代品，而是面向当前 Buildroot AIoT 设备的常驻服务入口和轻量 Wi-Fi 控制守护进程。

这个仓库是当前设备的特化实现。现场测试确认目标设备支持 `wlan0_ap + wlan0` AP/STA 并发，当前实现以常驻设备 AP 的可用性为最高优先级。

必须坚持以下边界：

- 只管理一个 Wi-Fi 接口，默认是 `wlan0`。
- 优先使用 `wlan0_ap + wlan0` 做 AP+STA 并发；虚拟 AP 不可用时由 `wlan0` 固定承载 AP，并将 STA 标记为并发不可用。
- 禁止通过关闭 AP 的单接口时分方式尝试 STA；设备 AP 只在 daemon 退出时停止。
- 不设计双网卡、多网卡或多后端抽象。
- Web、服务健康检查和访问入口不依赖 `wlan0` 或 STA 联网；Wi-Fi backend 失败只能令网络功能降级。
- AP、STA 和已知网络变更必须经过单一网络 actor；STA 失败不能改变 AP 生命周期。
- 默认开机后先启动设备 AP，再尝试连接已知网络；没有已知网络是正常空状态。
- Web UI 长期提供“服务入口”和“网络管理”，但未鉴权 Web API 不暴露 AP/STA 运维开关。
- `/userdata/wlan0-bootstrap/access.json`、`access.txt` 和 `-i` 表示持续更新的 v2 访问快照。
- 状态播报由本程序发布状态事件，音频、屏幕、LED 等提示由外部程序订阅并执行。
- 持久配置和运行状态只写入 `/userdata/wlan0-bootstrap/`；rootfs 只安装
  `/usr/share/wlan0-bootstrap/defaults/config.toml`，init 仅在配置缺失时复制。
- 禁止通过 rootfs overlay 直接预置 `/userdata` 内容，初始化前必须确认分区已经挂载。

## 当前状态

当前代码已经推进为常驻入口与独立网络控制的 v2 架构：

- 支持 `/userdata/wlan0-bootstrap/config.toml` 和 `--config`；Buildroot init 会从只读默认模板首次初始化，daemon 自身在配置缺失时直接失败。
- Web、接口观察、健康检查和控制 socket 先启动，Wi-Fi backend 随后异步初始化。
- 使用单一 actor 串行管理常驻设备 AP、STA、已知网络和 STA lease。
- 支持常驻 AP 与可失败、可重试的 STA；不支持运行时关闭 AP 或全关闭。
- 已知网络列表由程序维护，默认保存到 `/userdata/wlan0-bootstrap/networks.toml`。
- 业务服务候选与健康状态持续保存到 `/userdata/wlan0-bootstrap/access.json` 和 `/userdata/wlan0-bootstrap/access.txt`。
- 不再执行全局 `killall -9`，默认检测到已有 `wpa_supplicant` 控制 socket 会报 `InterfaceBusy`。
- 状态快照写入 `/run/wlan0-bootstrap/status.json`，事件通过 Unix socket 发布。
- Web API 直接提供 `/api/v2/overview`、`/api/v2/access`、`/api/v2/network`、扫描和连接接口。
- 当前阶段不调用额外 PSK 派生工具，连接和自动重连都通过 `wpa-ctrl` 操作 `wpa_supplicant`。
- Buildroot package、默认配置和 init 脚本已经存在。

仍需重点关注的问题：

- 状态机仍是枚举加分散调用，不是集中式状态转移表。
- `ownership.force_takeover=true` 只允许移除已有控制 socket 并启动本程序的 `wpa_supplicant`，仍不应作为默认部署策略。
- 已知网络当前保存用户提交的密码字符串；这是为了保持系统工具调用边界，后续如需增强安全性再单独设计 PSK 派生或加密存储。
- 主机侧 v2 状态、访问选路、控制协议已有自动化覆盖；真实 Buildroot 设备端到端回归仍是交付前必做项。

## 后续优先级

优先级从高到低：

1. 在真实 Buildroot 设备上验证设备 AP 从启动到退出持续存在，以及 AP+STA 并发。
2. 验证错误密码、DHCP 失败、掉线、上游断电和虚拟 AP 不可用时 AP 均不消失。
3. 验证以太网、USB RNDIS、ADB forward、mDNS、接口热插拔和服务健康切换。
4. 加强进程归属检测，区分 stale socket、外部 `wpa_supplicant` 和本程序启动的子进程。
5. 根据设备结果调整健康检查、扫描和重连间隔。

任何重构都应该小步推进，并优先保证可在真实 Buildroot 设备上验证。
