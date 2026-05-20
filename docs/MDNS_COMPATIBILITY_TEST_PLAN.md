# mDNS 跨系统兼容性测试方案

本文档用于验证 `wlan0-bootstrap` 在真实设备连接 Wi-Fi 后，通过 mDNS hostname 访问设备服务的兼容性和稳定性。测试目标是提前发现“某些系统能访问 `.local`，另一些系统无法访问或不稳定”的问题，并给出可复现的测试记录。

## 1. 测试目标

本测试覆盖三件事：

1. 设备连接上游 Wi-Fi 后，`wlan0-bootstrap` 能发布 mDNS hostname 和 HTTP 服务。
2. 常见客户端系统能否通过 `http://<hostname>.local/` 或 `http://<hostname>.local:<port>/` 访问设备服务。
3. 当 `.local` 不可用或不稳定时，是否仍能通过 IP 地址访问，方便判断问题属于 mDNS 兼容性还是设备服务不可达。

默认测试服务使用 `wlan0-bootstrap` 联网后保留的只读 HTTP 服务：

```text
GET /api/status
```

如果产品需要验证业务后台服务，例如设备另有 HTTP 服务监听 `1080` 端口，可以在同一轮测试中增加业务服务访问项：

```text
http://<hostname>.local:1080/
http://<device-ip>:1080/
```

注意：当前 `wlan0-bootstrap` 默认发布的是自身只读 HTTP 服务端口，端口来自配置中的 `[ap].bind_addr`。额外业务服务是否被 mDNS 服务记录显式发布，取决于后续产品集成；即使没有发布服务记录，只要 hostname 能解析，也可以用 `hostname.local:<port>` 访问同一台设备上的其他 TCP 服务。

## 2. 测试结论分级

每个平台都需要给出一个结论：

- `Pass`：`.local` 能解析，HTTP 访问稳定，IP 对照访问也稳定。
- `Degraded`：`.local` 偶发失败或某些浏览器失败，但 IP 对照访问稳定。
- `Fail`：`.local` 和 IP 都无法稳定访问，需要先排查设备服务、网络或防火墙。
- `Not Supported`：该平台或浏览器当前无法直接访问 `.local`，但 IP 对照访问稳定。

不要把 Android 或部分 Windows 环境的 `.local` 失败直接判定为 `wlan0-bootstrap` 主功能失败。只要 IP 对照访问稳定，这类问题应记录为客户端 mDNS 兼容性风险。

## 3. 测试环境要求

测试前必须确认：

- 测试设备和所有客户端处于同一个二层局域网。
- 路由器未开启 AP isolation、访客网络隔离、无线客户端隔离或组播阻断。
- 测试设备已经通过 `wlan0-bootstrap` 连接上游 Wi-Fi，不处于 Soft AP 配网模式。
- `/run/wlan0-bootstrap/status.json` 中 `state` 为 `Connected`。
- `/run/wlan0-bootstrap/status.json` 中 `discovery.mdns` 为 `published`。
- 客户端已经切回同一个上游 Wi-Fi，不再连接设备 Soft AP。

每次测试报告必须记录：

- 路由器型号、SSID、频段和是否启用隔离。
- 测试设备型号和固件版本。
- `wlan0-bootstrap` 版本或 Git commit。
- 客户端系统版本。
- 客户端浏览器版本。
- 设备 IP、mDNS hostname、HTTP 服务端口。

## 4. Agent 驱动测试架构

采用“主控 agent + 平台 agent”的方式执行。

### 4.1 主控 agent

主控 agent 在开发主机上运行，负责把 Buildroot 设备带到可测试状态。

职责：

- 使用现有 ADB 自动配网脚本启动设备端 `wlan0-bootstrap`。
- 等待设备进入 `Connected`。
- 读取设备状态，提取 `hostname`、`address`、`services` 和 `discovery`。
- 把测试目标下发给各平台 agent。
- 汇总各平台结果，生成最终兼容性报告。

可复用现有脚本：

```sh
STOP_AFTER_CONNECTED=0 .github/skills/debug-buildroot-adb/scripts/adb-provision-api.sh "目标SSID" "目标WiFi密码"
```

连接成功后，主控 agent 读取状态：

```sh
adb shell cat /run/wlan0-bootstrap/status.json
curl -fsS http://127.0.0.1:18080/api/status
```

必须提取字段：

```json
{
  "state": "Connected",
  "address": "192.168.1.88",
  "hostname": "wlan-bootstrap-cf5080.local",
  "services": [
    {
      "kind": "http",
      "url": "http://wlan-bootstrap-cf5080.local",
      "port": 80
    }
  ],
  "discovery": {
    "mdns": "published",
    "last_error": null
  }
}
```

如果 `state != Connected` 或 `discovery.mdns != published`，不要开始跨平台客户端测试，应先排查设备端。

### 4.2 平台 agent

平台 agent 可以是真实设备上的远程 agent，也可以是测试人员按统一步骤执行并回填结果。每个平台 agent 只负责本平台。

需要覆盖：

- Linux
- Windows
- macOS
- Android
- iOS

每个平台 agent 收到以下输入：

```json
{
  "hostname": "wlan-bootstrap-cf5080.local",
  "ip": "192.168.1.88",
  "http_port": 80,
  "status_path": "/api/status",
  "attempts": 30,
  "interval_seconds": 2
}
```

每个平台 agent 输出统一结果：

```json
{
  "platform": "linux",
  "os_version": "Ubuntu 24.04",
  "browser": "Chrome 125",
  "hostname": "wlan-bootstrap-cf5080.local",
  "ip": "192.168.1.88",
  "http_port": 80,
  "mdns_resolve": {
    "success": true,
    "resolved_addresses": ["192.168.1.88"],
    "method": "getent hosts",
    "error": null
  },
  "http_by_mdns": {
    "success_count": 30,
    "attempts": 30,
    "min_ms": 18,
    "max_ms": 96,
    "error_samples": []
  },
  "http_by_ip": {
    "success_count": 30,
    "attempts": 30,
    "min_ms": 12,
    "max_ms": 44,
    "error_samples": []
  },
  "browser_result": "pass",
  "conclusion": "Pass",
  "notes": ""
}
```

## 5. 通用测试步骤

每个平台执行同一组测试。

### 5.1 解析测试

目标：确认客户端能把 `<hostname>.local` 解析到设备 IP。

记录：

- 使用的解析命令或 API。
- 是否解析成功。
- 解析出的 IP 是否等于 `status.json` 中的 `address`。
- 首次解析耗时。

### 5.2 HTTP 访问测试

目标：确认通过 hostname 和 IP 都能访问同一个服务。

访问 mDNS 地址：

```text
http://<hostname>.local/api/status
```

访问 IP 对照地址：

```text
http://<device-ip>/api/status
```

通过标准：

- HTTP 状态码为 `200`。
- 返回 JSON 可解析。
- JSON 中 `state` 为 `Connected`。
- JSON 中 `hostname` 与测试输入一致。

### 5.3 稳定性测试

目标：发现偶发解析失败、缓存异常或浏览器访问不稳定。

要求：

- 每个平台连续访问 30 次。
- 每次间隔 2 秒。
- 分别测试 `.local` 和 IP。
- 记录成功次数、失败次数、最小耗时、最大耗时和错误样本。

推荐验收线：

- Linux、macOS、Windows：`.local` 成功率不低于 95%。
- iOS：`.local` 能在 Safari 中稳定访问即可判定可用。
- Android：按实际结果标记 `Pass`、`Degraded` 或 `Not Supported`，不要强行要求所有浏览器可用。

### 5.4 浏览器测试

目标：确认真实用户入口是否可用。

每个平台至少测试一个系统默认浏览器：

- Linux：Chrome 或 Firefox。
- Windows：Edge。
- macOS：Safari。
- Android：Chrome 或系统浏览器。
- iOS：Safari。

访问：

```text
http://<hostname>.local/
http://<device-ip>/
```

如果产品业务服务在 `1080` 端口，也增加：

```text
http://<hostname>.local:1080/
http://<device-ip>:1080/
```

记录页面是否能打开、是否跳转、是否被浏览器搜索框误识别、是否需要手动补全 `http://`。

## 6. 各平台执行方法

### 6.1 Linux

建议环境：

- Ubuntu / Debian / Fedora 中至少一种。
- 安装 `curl`。
- 如果使用 avahi，安装 `avahi-utils`。

解析测试：

```sh
getent hosts wlan-bootstrap-cf5080.local
avahi-resolve-host-name wlan-bootstrap-cf5080.local
```

HTTP 测试：

```sh
curl -fsS http://wlan-bootstrap-cf5080.local/api/status
curl -fsS http://192.168.1.88/api/status
```

稳定性测试示例：

```sh
for i in $(seq 1 30); do
  date +%s
  curl -fsS -m 5 -o /tmp/mdns-status.json -w "code=%{http_code} time=%{time_total}\n" \
    http://wlan-bootstrap-cf5080.local/api/status || echo "failed"
  sleep 2
done
```

注意：

- `getent hosts` 失败但 `avahi-resolve-host-name` 成功时，说明系统 NSS 配置可能未把 mDNS 接入常规 resolver。
- 这类情况应记录为 Linux 环境配置风险。

### 6.2 macOS

解析测试：

```sh
dns-sd -G v4 wlan-bootstrap-cf5080.local
ping -c 3 wlan-bootstrap-cf5080.local
```

HTTP 测试：

```sh
curl -fsS http://wlan-bootstrap-cf5080.local/api/status
curl -fsS http://192.168.1.88/api/status
```

浏览器测试：

```text
Safari 打开 http://wlan-bootstrap-cf5080.local/
Chrome 打开 http://wlan-bootstrap-cf5080.local/
```

注意：

- macOS 通常是 mDNS 体验最好的桌面系统。
- 如果 macOS 失败，优先怀疑路由器组播、设备端发布或网络隔离。

### 6.3 Windows

建议环境：

- Windows 10 最新补丁版本。
- Windows 11 最新补丁版本。
- Edge 浏览器。

PowerShell HTTP 测试：

```powershell
Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 http://wlan-bootstrap-cf5080.local/api/status
Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 http://192.168.1.88/api/status
```

连通性测试：

```powershell
Test-NetConnection wlan-bootstrap-cf5080.local -Port 80
Test-NetConnection 192.168.1.88 -Port 80
```

可选解析测试：

```powershell
Resolve-DnsName wlan-bootstrap-cf5080.local
```

注意：

- `nslookup` 不是 mDNS 测试的可靠依据，因为它通常查询传统 DNS 服务器，不代表系统或浏览器的 mDNS 行为。
- Windows 环境差异较大。如果 IP 稳定但 `.local` 失败，应记录 Windows 版本、防火墙状态、网络类型和是否安装 Bonjour。

### 6.4 Android

测试要求：

- 手机连接到与设备相同的上游 Wi-Fi。
- 不要停留在设备 Soft AP。
- 至少测试 Chrome；如果厂商浏览器是默认入口，也要测试厂商浏览器。

浏览器测试：

```text
Chrome 打开 http://wlan-bootstrap-cf5080.local/
Chrome 打开 http://192.168.1.88/
厂商浏览器打开 http://wlan-bootstrap-cf5080.local/
厂商浏览器打开 http://192.168.1.88/
```

记录：

- `.local` 是否被当作搜索词。
- 是否必须手动输入 `http://`。
- 是否出现 DNS_PROBE_FINISHED_NXDOMAIN 或类似错误。
- IP 访问是否稳定。

注意：

- Android 浏览器对 `.local` 支持不稳定，尤其是部分国产系统或定制浏览器。
- Android 上 `.local` 失败但 IP 成功时，结论通常是 `Degraded` 或 `Not Supported`，并保留 IP 或后续 UDP discovery 作为产品兜底方案。

### 6.5 iOS

测试要求：

- iPhone 或 iPad 连接到与设备相同的上游 Wi-Fi。
- 使用 Safari 作为必测浏览器。

浏览器测试：

```text
Safari 打开 http://wlan-bootstrap-cf5080.local/
Safari 打开 http://192.168.1.88/
```

记录：

- 是否能直接打开 `.local`。
- 是否需要补全 `http://`。
- 页面刷新 10 次是否稳定。
- 锁屏/解锁或切后台后再次访问是否稳定。

注意：

- iOS 通常支持 mDNS，但真实结果仍受路由器组播和网络隔离影响。
- 如果 iOS 和 macOS 同时失败，优先排查设备端 mDNS 发布和网络组播。

## 7. 可选业务后台服务测试

如果需要验证“mDNS hostname 能访问设备上的业务后台服务”，可以在测试设备上额外运行一个简单 HTTP 服务，监听产品实际端口，例如 `1080`。

测试项：

```text
http://<hostname>.local:1080/
http://<device-ip>:1080/
```

判断方式：

- 如果 `http://<device-ip>:1080/` 失败，先排查业务服务是否启动、监听地址是否为 `0.0.0.0` 或设备局域网 IP、防火墙是否阻断。
- 如果 IP 成功但 hostname 失败，归类为 mDNS 解析或客户端兼容问题。
- 如果 hostname 的 80 端口成功但 1080 失败，归类为业务服务端口或防火墙问题，不归类为 mDNS 发布失败。

注意：当前 `wlan0-bootstrap` 不代理业务端口，也不会自动替业务服务发布额外的 mDNS service record。业务服务如果需要被服务发现枚举出来，应在后续产品集成中单独增加 service record 发布设计。

## 8. 失败定位规则

### 8.1 设备端未发布

现象：

- `status.json` 中 `discovery.mdns != published`。
- `discovery.last_error` 有错误。

处理：

- 先不要执行客户端兼容性测试。
- 检查设备是否已获得 IPv4 地址。
- 检查 `wlan0-bootstrap` 日志。
- 检查配置中 `[discovery].mdns_enabled` 和 `[discovery].http_service_enabled`。

### 8.2 IP 可访问但 hostname 不可访问

现象：

- `http://<device-ip>/api/status` 成功。
- `http://<hostname>.local/api/status` 失败。

结论：

- 设备 HTTP 服务正常。
- 问题集中在 mDNS 解析、客户端系统、浏览器或局域网组播。

处理：

- 检查客户端是否和设备在同一 Wi-Fi。
- 检查路由器是否阻断组播。
- 在 macOS 或 iOS 上交叉验证。
- 在 Linux 上用 `avahi-resolve-host-name` 交叉验证。

### 8.3 IP 和 hostname 都不可访问

现象：

- IP 访问失败。
- hostname 访问失败。

结论：

- 不应先判断为 mDNS 兼容问题。

处理：

- 检查设备是否仍为 `Connected`。
- 检查设备 IP 是否变化。
- 检查只读 HTTP 服务是否仍监听。
- 检查客户端是否和设备处于同一局域网。
- 检查防火墙或路由器隔离。

### 8.4 只有移动端失败

现象：

- macOS/Linux/Windows 可通过 `.local` 访问。
- Android 或 iOS 失败。
- IP 在移动端可访问。

结论：

- 多数情况下是移动系统、浏览器或网络策略兼容性问题。

处理：

- 记录系统版本和浏览器版本。
- 尝试补全 `http://`。
- 确认手机已切回上游 Wi-Fi。
- 保留 IP 地址展示作为产品兜底。

## 9. 测试报告模板

每轮测试生成一份报告，建议命名：

```text
mdns-compat-YYYYMMDD-<device-id>.md
```

模板：

```markdown
# mDNS 兼容性测试报告

## 设备信息

- 设备型号：
- 固件版本：
- wlan0-bootstrap 版本：
- Git commit：
- 设备 IP：
- mDNS hostname：
- HTTP 端口：

## 网络环境

- 路由器型号：
- SSID：
- 频段：
- 是否访客网络：
- 是否开启 AP isolation：
- 是否允许组播：

## 设备端状态

```json
粘贴 /api/status 或 status.json
```

## 平台结果

| 平台 | 系统版本 | 浏览器 | .local 解析 | .local HTTP | IP HTTP | 30 次成功率 | 结论 | 备注 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Linux | | | | | | | | |
| Windows | | | | | | | | |
| macOS | | | | | | | | |
| Android | | | | | | | | |
| iOS | | | | | | | | |

## 问题记录

- 

## 最终结论

- 
```

## 10. 最低验收标准

建议把以下标准作为产品出厂前的最低门槛：

- 设备端 `Connected` 后能稳定发布 mDNS，`status.json` 中 `discovery.mdns = published`。
- 至少 macOS 或 iOS 可稳定通过 `.local` 访问。
- 至少一个 Linux 客户端可通过 avahi 或系统 resolver 访问。
- Windows 至少完成 IP 对照访问，并记录 `.local` 实测结果。
- Android 至少完成 IP 对照访问，并记录 `.local` 实测结果。
- 所有平台都必须能通过 IP 地址访问只读状态服务，否则不能把问题归类为 mDNS 兼容性。

产品说明和 UI 文案中必须同时提供：

```text
http://<hostname>.local/
http://<device-ip>/
```

不要把 mDNS 作为唯一访问入口。
