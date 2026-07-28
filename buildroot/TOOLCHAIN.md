# Buildroot 交叉编译

安装目标 Rust target 后，必须显式选择网卡 feature：

```bash
rustup target add aarch64-unknown-linux-musl
WIFI_FEATURE=wifi-ap6256 buildroot/build-release.sh
```

RTL8723BS 示例：

```bash
TARGET=armv7-unknown-linux-musleabihf \
WIFI_FEATURE=wifi-rtl8723bs \
buildroot/build-release.sh
```

Buildroot package 使用 [`package/Config.in`](package/Config.in) 的 choice 自动向 Cargo 传递对应 feature。运行配置默认安装到 `/etc/wlan0-bootstrap/config.toml`，持久凭据目录由 `paths.data_dir` 配置。

ADB 部署：

```bash
WIFI_FEATURE=wifi-ap6256 buildroot/build-release.sh
buildroot/deploy-adb.sh
```
