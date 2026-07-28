# 实机回归流程

分别在 RTL8723BS 和 AP6256 设备执行本流程。测试前停止 NetworkManager、connman、外部 `wpa_supplicant`，并确保 dhcpcd 明确排除 `wlan0`。

## 构建

```bash
# RTL8723BS
TARGET=armv7-unknown-linux-musleabihf \
WIFI_FEATURE=wifi-rtl8723bs \
buildroot/build-release.sh

# AP6256
TARGET=aarch64-unknown-linux-musl \
WIFI_FEATURE=wifi-ap6256 \
buildroot/build-release.sh
```

将对应二进制和 [`configs.toml`](../configs.toml) 部署到设备，确认配置中的 `paths.data_dir`、Web 端口和接口名适合目标系统。

## 通用检查

1. 无已知网络启动：Web 应先监听；Wi‑Fi backend 随后进入配网。
2. `GET /api/status`：检查 `adapter.id`、`profile_match`、能力、有效模式和降级原因。
3. 通过 AP、Ethernet 或 USB 调用 `POST /api/connect`；非配网状态必须返回 `409 provisioning_inactive`。
4. 成功连接后检查 `networks.toml` 权限为 `0600`，重启后自动连接。
5. 修改 AP 密码后重新提交，确认干净重启 `wpa_supplicant` 后成功连接。
6. 断开上游 AP，确认状态经过 `disconnected → scanning` 并重新连接或回到配网。
7. 热插拔 Ethernet/USB，确认 `GET /api/access` 实时增加或删除地址。
8. 发送 SIGTERM/SIGINT，确认 hostapd、dnsmasq、wpa_supplicant、虚拟 AP 接口和地址被清理。
9. 制造双 DHCP 或外部 owner，确认 daemon 告警并拒绝接管。

## RTL8723BS

- 配网 AP 必须运行在 `wlan0`，不得创建 `wlan0_ap`。
- AP 活动时 `POST /api/scan` 返回 `409 scan_unavailable_in_tdm`。
- 提交凭据后先停止 AP，再执行 STA 连接；连接失败后恢复 AP。

## AP6256

- 默认创建 `wlan0_ap`，`wlan0` 保持 STA，实时扫描可用。
- 成功连接后按配置短期保留配网 AP，超时后删除虚拟接口。
- 分别制造虚拟接口创建失败、hostapd 失败和并发 STA 连接失败；状态应显示本次会话降级原因并改走 TDM。
- 结束该会话后再次进入配网，必须重新尝试并发。
- Rockchip + bcmdhd TDM 路径检查 `ip link set wlan0 down/up` 延迟复位。

记录每项的固件版本、feature、设备画像、`/api/status`、相关系统命令日志和最终结果。
