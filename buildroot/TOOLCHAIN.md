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

注意：`config.toml` 是产品运行时配置。设备 AP 名称、密码、mDNS 前缀、业务服务名称和访问链接都应该通过它修改，不需要重新编译二进制。旧 AP 保留时间字段仅兼容解析，不再影响运行。

## 6. 手动验证

部署后可以在设备上运行：

```sh
RUST_LOG=debug /root/wlan0-bootstrap --config /userdata/wlan0-bootstrap/config.toml
```

设备 AP 现在常驻，不需要删除已知网络来强制进入 AP。调试前先通过 init 正常停止旧进程，再以前台模式启动：

```sh
/etc/init.d/S45wlan0-bootstrap stop
RUST_LOG=debug /root/wlan0-bootstrap --config /userdata/wlan0-bootstrap/config.toml
```

正确的常驻 AP+STA 路径日志应包含：

```text
creating permanent device AP interface: phy_interface=wlan0 ap_interface=wlan0_ap
hostapd started: interface=wlan0_ap
dnsmasq started: interface=wlan0_ap
connecting STA while retaining permanent device AP
STA connection succeeded
```

需要测试空已知网络时，应通过 Web 管理页或 `/api/v2/network/known/forget` 逐个忘记网络，不要移动或删除整个 `networks.toml`。
