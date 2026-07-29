# RK3576 v2 更新与实机验证报告

> 历史报告：本文记录的是常驻设备 AP 改造前的 v2 实机结果，其中业务/配网 AP 切换、AP 退出和单接口时分回退不再代表当前运行契约。当前验收以 [`DEVICE_TEST_FLOW.md`](DEVICE_TEST_FLOW.md) 为准。

## 文档信息

- 日期：2026-07-23
- 分支：`feature/access-link-service-refactor`
- 目标设备：RK3576 Buildroot，aarch64
- 设备型号：Purple Pi OH2 RK3576 Board
- 测试方式：ADB 部署、控制 socket、Web API 和设备侧系统工具联合验证

本文记录常驻服务入口与独立网络控制 v2 重构的交付内容、RK3576 实机结果和当前部署边界。文档不记录 Wi-Fi 密码、上传 token 或其他现场凭据。

## 本次更新

### 常驻服务入口

- Web、状态发布、接口观察和服务健康检查先于 Wi-Fi backend 启动。
- Wi-Fi 接口、驱动、系统命令或 owner 异常只令网络功能降级，不再导致管理页退出。
- 接口观察器通过 `getifaddrs` 只读发现配置声明的 STA、AP、以太网和 USB 地址。
- 每个业务服务持续生成 IP、mDNS 和显式 ADB forward 候选，并分别记录健康状态、延迟、最后成功时间和错误。
- `preferred_url` 优先匹配浏览器当前入口，再按配置的接口优先级选择健康候选。
- `/userdata/wlan0-bootstrap/access.json`、`access.txt` 和 `wlan0-bootstrap -i` 改为持续更新的 v2 快照。

### AP、STA 与配网控制

- 使用单一网络 actor 串行执行所有 AP、STA、扫描、连接、配网和 lease 命令。
- desired state 与 observed state 分离，并将 desired state 持久化到 `desired-state.json`。
- 业务 AP 与配网 AP 共用 AP 资源，互斥切换；配网结束后按持久状态恢复。
- 支持 AP-only、STA-only、AP+STA 和全关闭。
- 业务 AP 受到保护，STA 并发失败不会被隐式关闭。
- 支持多个并发 STA lease；最后一个 lease 释放或过期后恢复持久 STA 状态。
- 配网成功后保存已知网络，并持久启用 STA。

### 公共接口

- Web API 升级为 `/api/v2/*`，旧 `/api/status` 不再保留。
- 管理页拆分为“服务入口”和“网络管理”两个标签，默认显示服务入口。
- 新增 `/run/wlan0-bootstrap/control.sock`，协议为版本化 NDJSON，默认权限 `0660`。
- CLI 支持网络状态、业务/配网 AP、持久 STA 和 STA lease 控制。

## 构建与部署

主机交叉构建：

```bash
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

ADB 系统部署：

```bash
REMOTE_BIN=/usr/bin/wlan0-bootstrap \
INSTALL_INIT=1 \
buildroot/deploy-adb.sh
```

设备运行时配置为：

```text
/userdata/wlan0-bootstrap/config.toml
```

rootfs 只安装 `/usr/share/wlan0-bootstrap/defaults/config.toml` 作为首次启动模板。
实机迁移时从旧 `/etc/wlan0-bootstrap/config.toml` 导入配置，并将其
`data_dir` 修正为 `/userdata/wlan0-bootstrap`；旧 `/persist` 状态按缺失项复制，不删除源文件。

最终主机产物与设备 `/usr/bin/wlan0-bootstrap` 的 SHA-256 一致：

```text
01708bf951846dbd61f37721de0b6984d48dccb529be73a3ec6c4beb497139c5
```

## 实机测试结果

| 测试项 | 结果 | 说明 |
| --- | --- | --- |
| ADB 识别 | 通过 | 单台 aarch64 RK3576 设备在线 |
| 二进制运行 | 通过 | `--help` 和 v2 CLI 命令正常 |
| userdata 挂载保护 | 通过 | `/dev/mmcblk0p9` 挂载到 `/userdata`；未挂载拒绝写入由脚本测试覆盖 |
| 旧持久数据迁移 | 通过 | 导入旧 `/etc` 配置和 `/persist` 状态，desired state 与 upload token 校验和一致 |
| 持久文件权限 | 通过 | 应用目录为 `0700`，配置、凭据、desired state 和 access 快照均为 `0600` |
| STA 配网 | 通过 | v2 connect API 接受请求，凭据持久化，配网 AP 成功退出 |
| 持久 Wi-Fi 自动连接 | 通过 | 扫描、关联和 DHCP 完成，未进入配网 AP |
| STA 地址与网关 | 通过 | 获得 `192.168.110.254/23`，网关 `192.168.110.1` 可达 |
| v2 Web/API 常驻 | 通过 | `/`、`/api/v2/overview`、`/api/v2/access` 返回 200 |
| Wi-Fi backend 热恢复 | 通过 | 开机首次 preflight 时 `wlan0` 尚未出现，actor 重试后 backend 恢复并自动联网 |
| 整机重启 | 通过 | init 不等待 WLAN 即启动 Web，驱动就绪后自动重连已知网络 |
| 旧 API 移除 | 通过 | `/api/status` 返回 404 |
| 控制 socket | 通过 | `/run/wlan0-bootstrap/control.sock` 为 `0660 root:root` |
| AP+STA 并发 | 通过 | `wlan0_ap` 运行配网 AP 时，`wlan0` 保持 STA 关联 |
| 配网 AP 状态隔离 | 通过 | AP SSID、地址只写入 AP 维度，不覆盖 station 字段 |
| 停止配网恢复 | 通过 | AP 清理后 phase 恢复为 `Connected`，STA 保持连接 |
| 多 STA lease | 通过 | 一个显式释放后另一个仍有效，最后一个过期后自动清理 |
| 持久 desired state | 通过 | lease 清理后 STA 仍按持久配置保持启用 |
| 服务健康检查 | 符合预期 | 当前设备未监听 `1080`，`8000/health` 返回 404，候选正确标为 unhealthy |
| mDNS 地址热更新 | 通过 | USB、STA 和临时 AP 地址变化时持续更新地址集合 |
| mDNS 自身冲突 | 通过 | 地址热更新不再把本进程旧地址误判为同名主机 |
| 控制与 Web 响应 | 通过 | 稳态下本地 CLI 和 ADB forward Web 请求均快速返回 |
| 手机真实关联 Soft AP | 未覆盖 | 自动化验证了 hostapd/dnsmasq 和 AP 接口，未替代手机 802.11 关联验收 |
| 单接口时分回退 | 未覆盖 | 当前设备本轮测试始终成功使用 `wlan0_ap + wlan0` 并发路径 |
| 业务 AP 保护 | 未覆盖 | 需要启用现场业务 AP 配置后单独验证并发失败保护 |

测试使用的 Wi-Fi 凭据已经持久化到设备已知网络文件，但本文不记录密码。最终配网 AP 关闭，`wlan0_ap` 已删除，STA 保持连接。

## 实机发现并修复的问题

### 配网 AP 污染 station 状态

旧归并逻辑会把配网 AP 的 SSID 和地址写入 station 维度。修复后：

- 并发 AP 启停不会覆盖仍有效的 STA 关联。
- 单接口时分模式在确认 AP profile 后显式清理 station 状态。
- 停止配网时，已连接 STA 恢复 aggregate phase；断开的 STA 按持久状态重新连接。

### mDNS 地址更新产生自身冲突

先 unregister 再 register 会在 goodbye 重发窗口内留下旧地址，新 probe 可能将其误判为同名主机。修复后使用 `mdns-sd` 支持的同 fullname 重复 register 更新地址集合，并仅在真正停止发布时 unregister。

现场局域网存在另一台设备使用相同 mDNS 服务实例名时，库仍可能将服务实例改名为 `(2)`；这是正常的外部冲突处理，不是本进程 hostname 自冲突。

### 新建持久文件继承宽松 umask

Buildroot 环境的 daemon 新建 `networks.toml`、`desired-state.json` 和
`access.*` 时曾出现 `0666` 权限。修复后持久写入统一经过私有原子写入器，
每次替换文件后都强制为 `0600`。

### WLAN 异步加载后 backend 不会自恢复

Buildroot init 不再等待 `wlan0` 后，daemon 可能在驱动创建接口前完成首次 preflight。
旧实现会一直保持 `interface_missing`。修复后 actor 按接口观察周期串行触发 backend 初始化重试，
避免重叠 preflight；Web、状态和控制 socket 在此期间保持可用。

## 自动化验证

以下命令全部通过：

```bash
cargo fmt --check
cargo check
cargo clippy -- -D warnings
cargo test
RUSTFLAGS="-C linker=rust-lld" \
  cargo build --target=aarch64-unknown-linux-musl --release
```

单元测试共 43 个，额外覆盖私有持久文件权限和 backend 初始化重试边界。

## 当前设备状态与回滚

测试版当前已按生产路径部署：

```text
/usr/bin/wlan0-bootstrap
/etc/init.d/S45wlan0-bootstrap
/usr/libexec/wlan0-bootstrap-userdata-prepare
/usr/share/wlan0-bootstrap/defaults/config.toml
/userdata/wlan0-bootstrap/
```

旧 `/persist/wlan0-bootstrap/` 源文件未被删除，可用于对比迁移结果；新 daemon 已只更新
`/userdata/wlan0-bootstrap/`。如需回滚二进制和 init，应从对应旧固件或 Git 版本重新安装，
不要删除 userdata 中已迁移的配置与凭据。

## 后续设备回归

正式交付前继续覆盖：

1. AP-only、STA-only、AP+STA 和全关闭。
2. 业务 AP 并发失败保护与配网结束恢复。
3. 强制单接口时分回退及失败后恢复配网 AP。
4. 以太网和 USB RNDIS 热插拔。
5. 真实手机关联 Soft AP 并完成浏览器配网。
6. ADB forward 建立、断开和重新建立。
7. 业务服务停止、恢复和仅绑定部分地址时的候选降级。
8. Buildroot 整体固件重新构建后，再执行一次 `rkflash.sh dev` 保留 userdata 的回归。
