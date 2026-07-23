# wlan0-bootstrap 的 /userdata 持久化约定

本文档说明 `wlan0-bootstrap` 在 RK3576 SDK 中如何使用
`/userdata` 保存运行时配置和状态，以及烧录、OTA 和旧版本升级时的行为。

## 目录约定

rootfs 只安装固件版本随附的默认模板：

```text
/usr/share/wlan0-bootstrap/defaults/config.toml
```

设备运行时只读写独立持久分区中的应用目录：

```text
/userdata/wlan0-bootstrap/config.toml
/userdata/wlan0-bootstrap/networks.toml
/userdata/wlan0-bootstrap/desired-state.json
/userdata/wlan0-bootstrap/access.json
/userdata/wlan0-bootstrap/access.txt
/userdata/wlan0-bootstrap/upload-token
/userdata/wlan0-bootstrap/device-id
```

`/run/wlan0-bootstrap/` 只保存重启后可以丢失的状态快照、socket 和临时配置。

## 首次启动和升级迁移

Buildroot 启动脚本在启动 daemon 前运行
`/usr/libexec/wlan0-bootstrap-userdata-prepare`。初始化器会：

1. 通过 `/proc/mounts` 确认 `/userdata` 已经挂载；未挂载时拒绝向 rootfs 中的同名空目录写入。
2. 创建 `/userdata/wlan0-bootstrap/`，目录权限为 `0700`。
3. 已有运行时配置时保留原文件，不做覆盖。
4. 配置缺失时，按 `/persist/wlan0-bootstrap/config.toml`、旧 `/etc/wlan0-bootstrap/config.toml`、rootfs 默认模板的顺序选择来源，并把旧配置中的 `data_dir` 改为 `/userdata/wlan0-bootstrap`。
5. 对状态文件先尝试导入旧 `/persist/wlan0-bootstrap/`，再兼容更早的 `/data/wlan0-bootstrap/`。
6. 所有导入只在 userdata 中的同名文件不存在时执行，文件权限统一收紧为 `0600`。

daemon 自身不包含配置 fallback。如果直接手工启动且
`/userdata/wlan0-bootstrap/config.toml` 不存在，程序会报错退出。

## Buildroot 安装边界

不要在 rootfs overlay 中放置下列文件：

```text
rootfs:/userdata/wlan0-bootstrap/config.toml
```

`/userdata` 是独立分区的挂载点。系统启动后，rootfs 里预置的内容会被真实分区遮住。
本项目因此只在 Buildroot target 中安装：

```text
/usr/bin/wlan0-bootstrap
/etc/init.d/S45wlan0-bootstrap
/usr/libexec/wlan0-bootstrap-userdata-prepare
/usr/share/wlan0-bootstrap/defaults/config.toml
```

## 烧录和 OTA 影响

- `sudo ./rkflash.sh dev` 只更新 slot A 的系统相关分区，不更新 `userdata`，现有网络配置和状态保留。
- A/B OTA 只更新 inactive slot 的 `boot`/`system`，不清空 `/userdata`。
- `sudo ./rkflash.sh update` 使用包含 `userdata.img` 的完整镜像时，会重置 `/userdata`。
- `sudo ./rkflash.sh userdata` 会单独覆盖 userdata 分区，需要重新生成或写入设备配置。

如果 OTA 包临时保存为 `/userdata/update.img`，升级流程可以在完成后删除该临时文件，
但不应清理 `/userdata/wlan0-bootstrap/`。

## 设备侧检查

```sh
awk '$2 == "/userdata" { found = 1 } END { exit found ? 0 : 1 }' /proc/mounts
ls -ld /userdata/wlan0-bootstrap
ls -l /userdata/wlan0-bootstrap/config.toml
cat /userdata/wlan0-bootstrap/.schema-version
```

新设备首次启动后应看到 `0700` 的应用目录、`0600` 的配置文件，以及 schema 版本 `2`。
