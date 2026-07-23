# 交叉编译工具链安装说明

本文档说明如何在开发主机上安装 `wlan0-bootstrap` 需要的编译、部署工具。设备端仍需要固件内置 `wpa_supplicant`、`hostapd`、`dnsmasq`、`ip`、`iw` 和 `udhcpc`。

## 1. 主机依赖

建议主机系统安装：

```sh
git
curl
python3
adb
```

当前默认编译方式不依赖 `cross`、Docker 或 Podman，而是使用 Rust 自带的 musl target 和 `rust-lld` 直接生成 aarch64 静态二进制。

## 2. 安装 Rust

如果主机尚未安装 Rust，使用 `rustup` 安装：

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

确认版本：

```sh
rustc --version
cargo --version
```

## 3. 安装 aarch64 musl target

当前默认流程不需要安装 `cross`。需要安装的是 aarch64 musl Rust target：

```sh
rustup target add aarch64-unknown-linux-musl
```

确认 target 已安装：

```sh
rustup target list --installed | grep '^aarch64-unknown-linux-musl$'
```

如果主机使用内部镜像或离线环境，需要提前配置 Cargo registry，或由 CI/SDK 统一提供已经安装好的 Rust toolchain 和 target。

## 4. 编译默认设备版本

仓库提供封装脚本：

```sh
buildroot/build-release.sh
```

默认目标为：

```text
aarch64-unknown-linux-musl
```

输出文件：

```text
target/aarch64-unknown-linux-musl/release/wlan0-bootstrap
```

脚本等价于执行：

```sh
RUSTFLAGS="-C linker=rust-lld" cargo build --target=aarch64-unknown-linux-musl --release
```

如果需要使用 SDK 提供的外部链接器，也可以覆盖 `RUSTFLAGS`：

```sh
RUSTFLAGS="-C linker=/path/to/aarch64-linux-musl-ld" buildroot/build-release.sh
```

## 5. 通过 ADB 部署到设备

先确认设备连接：

```sh
adb devices
```

部署调试二进制和运行时配置：

```sh
buildroot/deploy-adb.sh
```

默认会安装：

```text
/root/wlan0-bootstrap
/userdata/wlan0-bootstrap/config.toml
```

如果运行时配置已经存在，脚本默认保留；只有显式设置
`OVERWRITE_CONFIG=1` 才会覆盖。安装 init 时还会把只读默认模板安装到
`/usr/share/wlan0-bootstrap/defaults/config.toml`，并安装 userdata 初始化器。

如果要部署到系统路径并安装 init 脚本：

```sh
REMOTE_BIN=/usr/bin/wlan0-bootstrap INSTALL_INIT=1 buildroot/deploy-adb.sh
```

如果部署后立即启动：

```sh
START_AFTER=1 buildroot/deploy-adb.sh
```

注意：`config.toml` 是产品运行时配置。热点名称、热点密码、AP 保留时间、mDNS 前缀、业务服务名称和访问链接都应该通过它修改，不需要重新编译二进制。

## 6. 手动验证

部署后可以在设备上运行：

```sh
RUST_LOG=debug /root/wlan0-bootstrap --config /userdata/wlan0-bootstrap/config.toml
```

如果要强制进入配网 AP 流程：

```sh
killall wlan0-bootstrap hostapd dnsmasq wpa_supplicant 2>/dev/null
iw dev wlan0_ap del 2>/dev/null
mv /userdata/wlan0-bootstrap/networks.toml \
  /userdata/wlan0-bootstrap/networks.toml.test-backup
RUST_LOG=debug /root/wlan0-bootstrap --config /userdata/wlan0-bootstrap/config.toml
```

正确的 AP+STA 保留路径日志应包含：

```text
creating provisioning AP interface: phy_interface=wlan0 ap_interface=wlan0_ap
hostapd started: interface=wlan0_ap
dnsmasq started: interface=wlan0_ap
connecting STA while retaining provisioning AP
STA connection succeeded with provisioning AP retained
```
