# 文档索引

项目架构、配置、v2 API 和 CLI 以仓库根目录的 [`README.md`](../README.md) 为主入口。
本目录只保留当前仍需要执行或查询的专题文档。

## 设备与部署

- [`DEVICE_TEST_FLOW.md`](DEVICE_TEST_FLOW.md)：RK3576 构建、ADB 部署、STA 配网和重启回归。
- [`USERDATA_PERSISTENCE.md`](USERDATA_PERSISTENCE.md)：`/userdata` 目录、旧数据迁移、烧录与 OTA 边界。
- [`替换设备编号.md`](替换设备编号.md)：量产或调试时写入 `device_id`。
- [`RK3576_V2_DEVICE_TEST_REPORT.md`](RK3576_V2_DEVICE_TEST_REPORT.md)：常驻设备 AP 改造前的历史 v2 实机记录。

## 硬件与故障

- [`BROADCOM_BCMDHD_NOTES.md`](BROADCOM_BCMDHD_NOTES.md)：RK3576 Broadcom SDIO Wi-Fi 模式切换 quirk。
- [`Wi-Fi改密后重配网失败与双DHCP问题说明.md`](Wi-Fi改密后重配网失败与双DHCP问题说明.md)：`dhcpcd` 与 `udhcpc` 重复管理 `wlan0` 的排查记录。

## 开发规范

- [`RUST_CODE_STYLE.md`](RUST_CODE_STYLE.md)：Rust 代码和 async/系统编程约束。
- [`GIT_COMMIT_CONVENTION.md`](GIT_COMMIT_CONVENTION.md)：Git 提交与 tag 规范。

已完成实施的重构蓝图、旧 v1 API 交接文档、早期运行日志和重复的对外说明已删除，
避免它们与当前 v2 实现形成多份冲突的事实来源。
