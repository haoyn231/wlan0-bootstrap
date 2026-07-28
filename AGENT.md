# AGENT.md

所有 Rust 修改必须遵守 [`docs/RUST_CODE_STYLE.md`](docs/RUST_CODE_STYLE.md)，提交信息遵守 [`docs/GIT_COMMIT_CONVENTION.md`](docs/GIT_COMMIT_CONVENTION.md)。

重点检查无意义 clone、production path 的 panic、async 阻塞、缺少上下文的错误、锁跨 await，以及可能影响外部网络 owner 的系统命令。系统工具、状态转换、硬件 quirk、失败降级和明文凭据持久化附近使用中文注释解释边界。

项目边界：

- 单物理 Wi‑Fi，编译期必须选择 `wifi-rtl8723bs` 或 `wifi-ap6256`。
- RTL8723BS 只支持单接口 TDM；AP6256 优先 AP+STA，并只在当前配网会话降级。
- Web 生命周期独立于 Wi‑Fi；所有网络写操作经过单一 actor。
- Ethernet 和 USB 只观察地址。
- 核心不包含业务 AP、OTA、上传 token、公司 UI 品牌、服务健康检查或固定 `/userdata` 约定。
- 扩展通过 library target 的 `AccessChannelProvider` 与 `AccessExtension` 组合。
