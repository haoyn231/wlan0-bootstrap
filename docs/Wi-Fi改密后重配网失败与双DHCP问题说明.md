# Wi-Fi 改密后重配网失败与双 DHCP 问题说明

> 本文的 AP 退出和失败回退描述属于旧实现的现场记录。当前实现保持设备 AP 常驻，修改密码只在新凭据实际连接成功后提交；日常恢复不得再通过删除整个 `networks.toml` 完成。

## 背景

设备原本可以通过 `wlan0-bootstrap` 正常连接上游 Wi-Fi。现场修改路由器 Wi-Fi 密码后，设备使用旧密码自动重连失败，并按设计回退到 Soft AP 配网模式。

异常点出现在回退配网之后：

- 通过 Soft AP 输入新密码后，AP 会退出。
- 设备没有稳定表现为一次干净的 STA 连接。
- 旧现场曾通过删除 `/userdata/wlan0-bootstrap/networks.toml` 绕过旧密码自动重连路径。
- 连上后同一个 `wlan0` 同时出现两个同网段 IPv4 地址，并且两个 IP 都对应同一个 MAC。

## 现场现象

现场通过 ADB 检查时，`wlan0` 上存在两条 IPv4 地址：

```text
wlan0 inet 192.168.110.26/24
wlan0 inet 192.168.110.154/24 secondary dynamic
```

路由实际使用的是其中一个 DHCP 地址：

```text
default via 192.168.110.1 proto dhcp src 192.168.110.154
```

但 `wlan0-bootstrap` 的 v2 状态文件记录的是另一个地址：

```json
{
  "schema_version": 2,
  "network": {
    "observed": {
      "phase": "Connected",
      "station": {
        "state": "connected",
        "interface": "wlan0",
        "ssid": "Moonlight_701",
        "address": "192.168.110.26"
      }
    }
  }
}
```

这会导致以下后果：

- `discover_boards.sh` 或局域网扫描工具可能把同一台设备误判为两台。
- Web UI、mDNS、access info 可能展示和系统实际路由不一致的 IP。
- 用户看到某个旧 IP 可以访问设备，另一个新 IP 也可以访问设备，排查方向容易误判为路由器或多设备问题。

## 根因

这次问题不是路由器分配异常，也不是两台设备 MAC 冲突，而是同一台设备上有两个 DHCP 客户端同时管理 `wlan0`。

实际进程中同时存在：

```text
wlan0-bootstrap
wpa_supplicant -i wlan0 -c /run/wlan0-bootstrap/wpa_supplicant.conf
dhcpcd
dhcpcd: [BPF ARP] wlan0 192.168.110.154
```

其中：

- `wlan0-bootstrap` 自己会在 STA 连接成功后调用 `udhcpc` 获取 IPv4。
- 系统启动脚本 `S41dhcpcd` 会先启动全局 `dhcpcd`。
- 默认 `/etc/dhcpcd.conf` 没有排除 `wlan0`，所以 `dhcpcd` 也会给 `wlan0` 申请地址。

启动顺序进一步放大了问题：

```text
S41dhcpcd
S45wlan0-bootstrap
```

也就是说，`dhcpcd` 先启动，后续 `wlan0-bootstrap` 再接管 Wi-Fi 和 DHCP，两个组件都认为自己可以管理 `wlan0`。

## 与 Wi-Fi 改密重配网的关系

Wi-Fi 密码改变后，设备使用旧密码连接失败并回退 Soft AP 是正常设计。

异常来自回退和重新连接过程中几个问题叠加：

1. 旧密码失败后，设备进入 AP 配网模式。
2. 用户输入新密码，`wlan0-bootstrap` 关闭或保留 AP 后尝试 STA 连接。
3. `wlan0-bootstrap` 通过 `udhcpc` 获取一个地址。
4. 系统 `dhcpcd` 也继续管理 `wlan0`，再获取或保留另一个地址。
5. 旧实现 DHCP 前没有强制清理 `wlan0` 上的历史 IPv4。
6. 旧实现读取 IP 时只取第一条 `inet`，没有识别多 IPv4 异常。

因此，旧现场删除 `networks.toml` 后能重新配网，只是绕开了旧密码自动重连路径；它不能从根本上解决双 DHCP 或双 IP 问题。当前运维应在常驻管理页中修改密码、禁用或忘记单个网络。

## 现场验证命令

检查 `wlan0` 是否存在多个 IPv4：

```sh
ip -4 -o addr show dev wlan0
```

检查路由实际使用的源地址：

```sh
ip route show dev wlan0
```

检查是否存在多个网络管理进程：

```sh
ps -ef | grep -E 'wlan0-bootstrap|wpa_supplicant|udhcpc|dhcpcd|NetworkManager|connmand|rkwifi'
```

检查程序状态：

```sh
cat /run/wlan0-bootstrap/status.json
```

检查脱敏后的已知网络：

```sh
curl -fsS http://192.168.4.1/api/v2/network/known
```

检查 `dhcpcd` 是否排除 `wlan0`：

```sh
grep -n 'denyinterfaces.*wlan0' /etc/dhcpcd.conf
```

## 临时处理

现场临时处理建议不要直接禁用整个 `S41dhcpcd`，因为 `dhcpcd` 可能还服务其它接口，例如 `usb0` 或系统 IPv6 行为。

更小范围的处理方式是在 `/etc/dhcpcd.conf` 中追加：

```text
denyinterfaces wlan0
```

然后清理旧运行态并重启 `wlan0-bootstrap`：

```sh
/etc/init.d/S45wlan0-bootstrap stop
killall wpa_supplicant 2>/dev/null || true
ip -4 addr flush dev wlan0
rm -f /run/wpa_supplicant/wlan0
/etc/init.d/S45wlan0-bootstrap start
```

如果 `dhcpcd` 已经给 `wlan0` 申请过地址，需要让它重新读取配置或重启设备，避免旧 worker 和旧地址继续残留。

## 长期修复策略

长期修复分两层。

第一层是固件配置层：

- 保留 `S41dhcpcd`。
- 不让 `dhcpcd` 管理 `wlan0`。
- 在固件构建时自动向目标 `/etc/dhcpcd.conf` 追加 `denyinterfaces wlan0`。

第二层是 `wlan0-bootstrap` 自身防御：

- 启动 preflight 阶段检测 `dhcpcd` 是否正在管理 `wlan0`。
- 如果发现 `dhcpcd` 未排除 `wlan0`，直接报 `interface_busy`，不继续抢接口。
- 每次运行 `udhcpc` 前先清空 `wlan0` 的 IPv4 地址。
- DHCP 成功后如果发现 `wlan0` 有多个 IPv4，直接判定为 DHCP 异常，不进入 `Connected`。
- 收到 SIGTERM 或 SIGINT 时执行清理，避免 init 停服务后残留 `wpa_supplicant`、`hostapd`、`dnsmasq` 或旧 socket。

## 当前结论

当前问题可以归纳为三个独立缺陷：

1. 系统级 `dhcpcd` 和 `wlan0-bootstrap` 的 `udhcpc` 同时管理 `wlan0`。
2. `wlan0-bootstrap` DHCP 前没有清理历史 IPv4，遇到多地址也没有失败保护。
3. 服务停止时子进程清理不完整，可能留下旧 `wpa_supplicant` 干扰下一次启动。

修复后，`wlan0` 应只保留一个 IPv4，`status.json`、路由源地址、mDNS/access info 中的 IP 应保持一致。
