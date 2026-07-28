# 反射、元编程、Wi-Fi 策略设计与 Rust 适用性分析

## 1. 背景与结论

`wlan0-bootstrap` 需要同时处理以下变化：

- 不同网卡具有不同硬件能力；
- 不同驱动具有不同模式切换方法和异常行为；
- 不同板级平台可能需要特定 quirk；
- 不同产品希望采用不同的配网策略；
- 一部分行为需要在编译时裁剪，另一部分行为需要通过运行配置修改。

这类项目很容易出现大量按网卡型号、平台和状态交叉判断的分支。解决问题的关键不是引入运行时反射，而是把不同性质的变化分开建模：

1. 网卡适配器负责硬件机制，即“能不能做”和“怎么做”；
2. 产品策略负责行为选择，即“什么时候做”和“做多久”；
3. network actor 负责状态转换和执行顺序；
4. backend 负责执行通用系统操作；
5. 配置负责表达允许运行时调整的产品偏好；
6. Cargo feature 负责选择需要编入固件的硬件实现和可选能力。

本项目总体适合继续使用 Rust。当前维护压力主要来自 Wi-Fi 驱动、进程生命周期和状态组合的领域复杂度，而不是 Rust 本身。Rust 的枚举、trait、编译期 feature、错误处理和无 GC 运行时反而适合用来约束这些复杂度。现阶段不建议换语言或引入通用反射框架。

## 2. 反射、元编程和多态分别是什么

### 2.1 反射

反射通常指程序在运行时检查类型、字段或方法，并动态读取、构造或调用它们。

常见用途包括：

- JSON 字段自动映射到对象；
- ORM 根据结构体字段生成 SQL；
- 依赖注入框架自动寻找构造函数；
- 测试框架自动发现测试方法；
- Web 框架自动绑定请求参数；
- 插件系统按照名称加载类型。

Java、C# 和 Go 提供了较常用的运行时反射能力。Rust 没有通用的运行时结构体字段和方法反射。

本项目中的 `DeviceProfile::collect()` 会读取 sysfs、device tree、驱动和内核模块信息。它属于系统或设备自省，不属于语言反射。

### 2.2 元编程

元编程是用程序生成或转换程序。Rust 的宏、派生宏和条件编译都属于元编程。

本项目已经使用了多种元编程能力：

- `#[derive(Serialize, Deserialize)]` 为配置和状态类型生成序列化代码；
- `#[async_trait]` 将异步 trait 方法转换为可用的包装形式；
- `#[cfg(feature = "wifi-ap6256")]` 根据 feature 编译不同网卡实现；
- `include_str!()` 在编译时嵌入默认配置；
- `thiserror::Error` 生成错误类型的标准实现；
- `rust-embed` 在编译时收集并嵌入 Web 静态资源。

元编程适合消除固定格式的语法重复，例如重复的序列化实现、注册代码和硬件描述声明。它不适合隐藏网卡之间真实存在的行为差异。

可以使用下面的判断原则：

> 宏适合消除语法重复，不适合掩盖业务和硬件差异。

### 2.3 多态和动态分发

本项目中的：

```rust
Arc<dyn WifiAdapter>
```

属于基于 trait 的多态和动态分发，不是反射。

调用方只依赖 `WifiAdapter` 契约，不需要知道具体对象是 RTL8723BS 还是 AP6256。这是实现网卡可替换性的主要手段。

## 3. 为什么反射不能直接解决网卡适配问题

反射可以帮助程序“找到并调用一个实现”，但不会自动回答以下问题：

- AP6256 是否能够稳定运行 AP+STA；
- RTL8723BS 为什么只能采用单接口 TDM；
- bcmdhd 在什么转换过程中需要 down/up；
- 并发连接失败后应该报错还是降级；
- 连接成功后 AP 应该立即关闭、延时关闭还是一直保留。

这些都是领域规则，需要明确的数据类型、策略和测试。即使使用反射自动注册 adapter，每种网卡的行为仍然必须被实现。

反射使用不当还会带来新的问题：

- 行为由字符串名称和运行时查找决定；
- 编译器无法完整检查所有组合；
- 调用链和错误来源更难追踪；
- 嵌入式固件中增加不必要的运行时机制；
- 将显式复杂度变成隐式复杂度，而不是消除复杂度。

Rust 项目通常更适合使用显式注册表、trait、枚举和配置反序列化来完成同类工作。

## 4. 当前项目中的变化维度

当前项目至少包含五类相互独立的变化。

| 变化类型 | 示例 | 推荐归属 |
| --- | --- | --- |
| 硬件能力 | 是否支持 AP+STA、AP 时是否能扫描 | `WifiCapabilities` |
| 网卡机制 | 如何创建虚拟接口、如何恢复 managed 类型 | `WifiAdapter` |
| 平台怪癖 | Rockchip + bcmdhd 模式切换重置 | typed quirk |
| 产品策略 | AP 保留多久、是否优先并发 | policy/config |
| 通用流程 | 扫描、连接、超时、失败降级 | network actor |

推荐的数据和控制流如下：

```text
                    DeviceProfile
                         │
                         ▼
运行配置 ───────► Policy + Adapter capability
                         │
                         ▼
NetworkActor ─────► 有效决策 / ProvisioningPlan
  通用状态流程            │
                         ▼
                 WifiBackend 通用执行
                         │
                         ▼
              ip / iw / hostapd / dnsmasq
```

健康的依赖方向是：

- actor 询问策略希望采用什么行为；
- actor 询问 adapter 硬件能否实现；
- 决策层把“期望行为”和“硬件能力”解析成有效决策；
- backend 执行确定的动作；
- adapter 只处理与硬件机制相关的差异。

## 5. 当前架构已经具备的基础

### 5.1 `WifiAdapter` 已经隔离部分硬件差异

当前 `WifiAdapter` 描述了：

- 元数据和设备画像匹配；
- 网卡能力；
- 配网计划；
- 初始化行为；
- 模式切换前的硬件操作；
- AP 接口的创建和清理。

通用代码通过：

```rust
self.adapter.capabilities()
self.adapter.provisioning_plan(&self.config.wifi)
```

获取行为，而不是在 actor 和 backend 中反复判断网卡名称。这是正确的扩展方向。

### 5.2 `ProvisioningPlan` 比布尔参数更安全

当前使用：

```rust
pub enum ProvisioningPlan {
    TdmPrimaryInterface,
    ConcurrentVirtualInterface { interface: String },
}
```

它能直接表达两种互斥计划，比 `use_tdm: bool`、`create_virtual_ap: bool` 等分散布尔值更清楚，也能避免一部分非法组合。

### 5.3 单一 actor 适合管理 Wi-Fi 状态

扫描、连接、配网超时和 AP 保留计时器都由单一 network actor 协调，能够避免多个 Web 请求直接并发操作 `wpa_supplicant`、hostapd 和接口状态。

这是本项目适合 Rust 的一个重要原因：actor 将需要串行化的外部状态集中管理，Rust 类型系统和所有权规则帮助限制共享可变状态。

### 5.4 `SystemOperations` 为硬件行为提供测试边界

adapter 可以依赖抽象的系统操作，并在测试中使用 fake system 记录命令。这使网卡 quirk 和接口操作能够在没有真实硬件时进行单元测试。

## 6. 当前最值得警惕的扩展点

### 6.1 adapter 文件会随网卡数量持续增长

当前公共类型、两个 adapter 实现、公共函数和测试位于同一个 `adapter.rs`。当网卡增加时，可以逐步拆成：

```text
src/adapter/
├── mod.rs
├── types.rs
├── registry.rs
├── quirks.rs
├── rtl8723bs.rs
└── ap6256.rs
```

拆分的目标不是追求文件数量，而是确保增加一种网卡时主要新增一个实现文件和一组测试。

### 6.2 字符串 quirk 容易形成隐式协议

当前设备画像使用：

```rust
quirks: Vec<String>
```

并通过字符串查询：

```rust
profile.has_quirk("rockchip_bcmdhd_ap_mode_reset")
```

随着 quirk 增加，会出现拼写错误、命名不一致、难以重构和无法穷举的问题。更适合使用枚举：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiQuirk {
    ResetLinkOnTdmTransition,
    DelayScanAfterFirmwareLoad,
    RecreateVirtualApAfterFailure,
}
```

这样 quirk 就成为编译器可以检查的领域概念，而不是分散的字符串约定。

### 6.3 通用生命周期 hook 容易变成杂物间

当前接口使用：

```rust
async fn before_transition(
    &self,
    ctx: &AdapterContext,
    from: WifiMode,
    to: WifiMode,
) -> Result<()>;
```

目前它只处理少量特殊操作。如果未来不断向其中加入平台、模式、配置和错误状态的交叉判断，它会逐渐成为隐式状态机。

当转换逻辑明显增加后，可以引入类型化转换：

```rust
pub struct WifiTransition {
    pub from: WifiMode,
    pub to: WifiMode,
    pub plan: ProvisioningPlan,
}
```

或者由 adapter 生成动作：

```rust
pub enum AdapterAction {
    SetPrimaryManaged,
    ResetLink { delay: Duration },
    CreateVirtualAp { interface: String },
    DeleteInterface { interface: String },
}
```

adapter 负责决定动作，系统执行层负责执行动作。这样测试可以直接验证动作序列。

但在动作种类较少时不应过早建立一套通用动作 DSL，否则抽象本身也会增加复杂度。

### 6.4 大量布尔能力可能表达非法状态

当前能力包含多个布尔字段。字段较少时简单直接，字段增加后可能出现难以解释的组合。

例如关键能力可以逐渐收敛成枚举：

```rust
pub enum ApStaCapability {
    TdmOnly,
    ConcurrentVirtualInterface {
        scan_during_ap: bool,
        stable_after_connected: bool,
    },
}
```

枚举的优势不是写法更短，而是让非法状态难以被构造。

## 7. AP 生命周期应当作为策略建模

### 7.1 当前表达方式的限制

当前配置使用类似下面的字段：

```rust
retain_ap_after_connected_seconds: u64
```

它隐含了多个语义：

- `0` 表示立即关闭；
- 大于 `0` 表示延时关闭；
- 无法自然表达一直开启；
- 无法清楚区分产品不希望保留和硬件不能保留。

随着行为增加，继续添加布尔值和特殊数字会使 actor 中的条件越来越复杂。

### 7.2 推荐的领域类型

可以把连接成功后的 AP 策略表达为：

```rust
pub enum ApAfterConnected {
    CloseImmediately,
    KeepFor(Duration),
    KeepAlways,
}
```

有效执行结果可以表达为：

```rust
pub enum EffectiveApRetention {
    StopNow,
    StopAfter(Duration),
    Keep,
}
```

二者不能直接合并，因为“产品期望”可能超出“硬件能力”。例如 RTL8723BS 在 STA 连接后无法同时保留单接口 AP，即使策略请求 `KeepAlways`，最终有效决策也不能是 `Keep`。

### 7.3 能力和策略的解析

解析过程可以集中在纯函数中：

```rust
fn resolve_ap_retention(
    policy: &ApAfterConnected,
    capabilities: WifiCapabilities,
    connected_concurrently: bool,
) -> EffectiveApRetention {
    if !connected_concurrently || !capabilities.concurrent_ap_sta {
        return EffectiveApRetention::StopNow;
    }

    match policy {
        ApAfterConnected::CloseImmediately => EffectiveApRetention::StopNow,
        ApAfterConnected::KeepFor(duration) => {
            EffectiveApRetention::StopAfter(*duration)
        }
        ApAfterConnected::KeepAlways => EffectiveApRetention::Keep,
    }
}
```

实际实现还需要明确不支持策略时采用哪种规则：

- 严格模式：启动时拒绝无效配置；
- 降级模式：自动改为立即关闭并在状态中报告原因。

当前项目已经采用“并发失败后按当前会话降级”的设计，因此 AP 保留策略也可以采用显式降级，但不能静默忽略用户配置。

### 7.4 actor 只执行已解析的决策

actor 不应重新判断网卡型号，只需要执行结果：

```rust
match retention {
    EffectiveApRetention::StopNow => {
        self.backend.stop_provisioning().await?;
    }
    EffectiveApRetention::StopAfter(duration) => {
        self.schedule_ap_stop(duration);
    }
    EffectiveApRetention::Keep => {
        // 保持 AP，不创建关闭计时器。
    }
}
```

这样，将 AP 从保留 90 秒修改为一直开启时，修改发生在配置和策略解析层，不会影响 AP6256 的虚拟接口创建代码和 RTL8723BS 的 TDM 切换代码。

## 8. 编译时和运行时行为选择

### 8.1 推荐边界

建议采用以下原则：

| 决策 | 推荐时机 | 原因 |
| --- | --- | --- |
| 编入哪种网卡实现 | 编译时 | 固件目标明确，可减小无关代码和测试范围 |
| 网卡硬件能力 | 编译时实现声明，运行时画像验证 | 能力由硬件决定，不能靠配置创造 |
| AP 保留方式 | 运行时配置 | 属于产品策略，适合现场修改 |
| 超时和重试参数 | 运行时配置 | 不需要重新构建固件 |
| 是否包含工厂测试策略 | 编译时 feature | 正式固件可以裁剪测试行为 |
| 当前选用哪种已编入策略 | 运行时配置 | 同一固件可适配多个部署场景 |

### 8.2 运行时配置

面向使用者的 TOML 可以保持简单：

```toml
[wifi]
ap_after_connected = "keep_for"
ap_keep_seconds = 90
```

也可以使用：

```toml
[wifi]
ap_after_connected = "close"
```

或者：

```toml
[wifi]
ap_after_connected = "keep_always"
```

配置层负责校验字符串和参数组合，并转换成强类型的 `ApAfterConnected`。业务层不应继续传递原始字符串。

第一阶段只需支持修改配置后重启生效。运行中热更新策略会引入配置文件监听、actor 消息、旧计时器取消和状态一致性问题，应当在确有需求时单独设计。

### 8.3 编译时选择

如果不同产品固件需要裁剪策略，可以增加独立 feature：

```toml
[features]
policy-standard = []
policy-always-on = []
policy-factory-test = []
```

编译时 feature 更适合决定“代码是否存在”，而运行配置更适合决定“本次运行选择什么行为”。不建议在同一维度上建立过多相互覆盖的 feature 和配置开关，否则有效行为会难以推导。

### 8.4 什么时候需要策略 trait

只有三种静态行为时，一个枚举已经足够：

- 立即关闭；
- 延时关闭；
- 一直开启。

如果产品策略发展为完整算法，例如：

- 等待云端注册完成后关闭 AP；
- 等待最后一个配网客户端离开后关闭；
- 断网五分钟后自动重开 AP；
- 工厂模式永不关闭 AP；

可以引入：

```rust
pub trait ProvisioningPolicy: Send + Sync {
    fn preferred_plan(
        &self,
        capabilities: WifiCapabilities,
    ) -> ProvisioningPlan;

    fn after_connected(
        &self,
        context: &ConnectedContext,
    ) -> ApRetentionDecision;

    fn after_disconnected(
        &self,
        context: &DisconnectedContext,
    ) -> DisconnectDecision;
}
```

然后由 actor 持有：

```rust
Arc<dyn ProvisioningPolicy>
```

简单参数不应为了形式统一而提前包装成多个策略类。只有当策略本身包含不同算法时，trait 才能带来足够收益。

## 9. 本项目是否适合 Rust

### 9.1 总体判断

总体判断：适合，建议继续使用 Rust，适配度较高。

这个项目不是单次执行几个命令的脚本，而是一个长期运行的 Buildroot daemon，需要持续维护：

- Web 服务生命周期；
- Wi-Fi 接口热插拔和延迟出现；
- `wpa_supplicant`、hostapd、dnsmasq 和 udhcpc 子进程；
- AP、STA、并发和 TDM 状态转换；
- 超时任务和失败降级；
- 明文凭据的受控持久化；
- 外部网络 owner 冲突；
- 多种网卡和平台 quirk。

这些特征使可靠状态管理、显式错误处理和资源所有权比快速编写少量命令更加重要。Rust 在这些方面具有明显优势。

### 9.2 Rust 适合本项目的原因

#### 类型系统适合表达有限状态和硬件能力

Wi-Fi 模式、配网计划、状态、错误和未来的 AP 生命周期都可以用枚举表达。编译器能够强迫调用方处理新增分支，避免新增状态后遗漏部分代码路径。

相比字符串、整数常量和多个布尔组合，Rust 枚举更适合长期维护状态机。

#### 所有权适合管理子进程和共享状态

backend 持有多个 `Child`、控制器和接口状态。Rust 能够明确谁负责启动、停止和回收这些资源，降低重复 kill、遗失句柄和并发修改的风险。

项目仍需仔细避免锁跨越 `.await`，但这种风险能够通过代码结构、编译器约束和审查规则被持续检查。

#### actor 模型与 Tokio 匹配

Web 请求、定时器、设备初始化和关闭信号是天然异步事件。Tokio 可以在一个进程内协调这些事件，network actor 又把真正需要串行执行的 Wi-Fi 写操作收敛到单一消息队列。

这种结构比多个 shell 脚本、后台任务和锁文件共同维护网卡状态更容易验证。

#### 适合 Buildroot 和单文件部署

项目支持面向 musl 目标交叉编译，并能够作为单个二进制安装到 Buildroot。Rust 不依赖 GC 或完整语言运行时，适合资源有限、希望减少目标机依赖的设备环境。

release 配置已经使用尺寸优化、LTO、单 codegen unit、abort panic 和 strip，有利于嵌入式发布。

#### trait 适合隔离硬件和系统边界

`WifiAdapter`、`WifiBackend`、`SystemOperations`、`AccessChannelProvider` 和 `AccessExtension` 已经形成多个可替换边界。

其中 `SystemOperations` 对测试尤其重要：真实系统命令可以被 fake 替换，网卡转换和 quirk 可以通过命令序列测试，而不必每次依赖实机。

#### Serde 和 feature 能覆盖大部分所谓“动态需求”

运行时策略可以通过 Serde 加载 TOML，编译时硬件选择可以通过 Cargo feature 完成。该组合已经覆盖本项目主要的可配置和可裁剪需求，没有必要依赖通用反射。

#### 运行稳定性比极短开发周期更重要

该 daemon 掌握设备网络入口。异常退出、双 DHCP、接口 owner 冲突或错误模式切换可能导致设备失联。Rust 较高的前期类型和编译成本可以换取更明确的生产路径。

### 9.3 Rust 在本项目中的成本

#### 异步代码存在学习和审查成本

`Arc`、trait object、async trait、Tokio 锁和 actor 消息会提高理解门槛。尤其需要持续注意：

- 不要持有普通锁跨越 `.await`；
- 不要让多个组件同时拥有网卡写权限；
- 不要用过多 `Arc<Mutex<T>>` 掩盖所有权不清；
- spawn 的任务需要明确取消或 generation 失效机制；
- 子进程退出和错误必须被观察。

这些不是 Rust 不适合，而是异步 daemon 本身需要明确的并发生命周期。

#### 编译和交叉编译链路比脚本复杂

Buildroot、musl target、Cargo vendor、离线构建和不同架构 linker 增加了工具链成本。项目已经通过 Buildroot package 和 release 脚本固化流程，应继续保持 CI 同时验证两种网卡 feature。

#### Rust 无法消除驱动和外部命令的不确定性

很多失败来自内核驱动、固件、sysfs、控制 socket 和外部进程。Rust 可以保证内存安全和内部状态约束，但不能保证：

- 驱动严格遵循标准；
- hostapd 退出后一定恢复接口类型；
- bcmdhd 不保留固件状态；
- DHCP 客户端不存在外部 owner；
- shell 命令不会因为系统环境差异失败。

因此仍然需要设备画像、显式 quirk、超时、回滚、状态上报和实机回归测试。

#### 过度抽象在 Rust 中同样会制造复杂度

如果为每个简单参数创建 trait、泛型和宏，可能出现复杂的类型关系，却没有减少真实分支。Rust 最适合本项目的用法是显式枚举、较小 trait 和数据驱动，而不是构建重型框架。

### 9.4 与其他语言的简要比较

#### Shell

Shell 适合验证命令序列和制作部署脚本，但不适合作为该 daemon 的主要实现：

- 状态机难以可靠表达；
- 并发请求和定时任务容易竞争；
- 错误类型和资源回收不清晰；
- 大量字符串解析难以维护和测试。

Shell 仍适合保留在构建、部署和实机诊断层。

#### Python

Python 可以提高早期开发速度，也有成熟 Web 和系统库。但 Buildroot 目标需要额外运行时和依赖，部署体积、版本管理和长期运行故障边界通常不如单个 Rust 二进制清楚。

对于开发机上的诊断工具，Python 很合适；对于掌握设备网络入口的核心 daemon，Rust 更符合当前目标。

#### C

C 能获得较小运行时和成熟的嵌入式工具链，但手动管理字符串、子进程、文件和并发状态会显著增加内存安全及清理风险。当前业务复杂度已经高于一个很小的 C 守护进程，使用 C 并不会让状态机本身更简单。

#### C++

C++ 能完成相同架构，也能使用 RAII 管理资源，但语言特性和构建组合更宽，团队需要建立同样严格的约束。当前项目没有因为缺少 C++ 特性而受阻，迁移收益不足。

#### Go

Go 是最有竞争力的替代方案：并发模型简单、标准库完整、交叉编译体验通常较好。它适合编写同类网络 daemon。

但迁移到 Go 仍然不能消除硬件能力、状态转换、外部进程和 quirk 的复杂度。当前项目已经建立 Rust trait、actor、测试边界和 Buildroot 构建链，重写成本明显高于潜在收益。除非团队完全无法维护 Rust 工具链，否则没有足够理由迁移。

### 9.5 最终判断

这个项目的语言风险不是“Rust 太底层”，而是可能在 Rust 中建立过度通用的抽象。推荐保留 Rust，并坚持以下风格：

- 使用枚举表达状态、计划和决策；
- 使用小型 trait 隔离真实可替换边界；
- 使用配置表达产品策略；
- 使用 feature 裁剪硬件实现；
- 使用 actor 串行化 Wi-Fi 写操作；
- 使用 fake system 和契约测试验证适配器；
- 将字符串协议和布尔组合逐步转换为强类型；
- 不为简单配置提前引入宏、插件和运行时反射。

## 10. 推荐的演进顺序

建议按下面顺序改良，避免一次性重构整个项目。

### 第一阶段：明确 AP 生命周期策略

1. 增加 `ApAfterConnected` 配置枚举；
2. 支持立即关闭、延时关闭和一直开启；
3. 增加纯函数，将期望策略和硬件能力解析为有效决策；
4. 在状态中报告策略降级原因；
5. 为 AP6256 并发、AP6256 TDM 和 RTL8723BS 添加决策测试。

这是最直接满足产品行为可修改需求的改动。

### 第二阶段：强化硬件边界

1. 将字符串 quirk 改为 `WifiQuirk` 枚举；
2. 将每种 adapter 拆成独立文件；
3. 保持网卡专属命令只出现在 adapter/quirk 层；
4. 为每种 adapter 建立相同的契约测试。

### 第三阶段：控制状态机复杂度

1. 将 actor 中重复的状态更新和计时器创建提取为小函数；
2. 明确所有 spawn 任务的失效和退出条件；
3. 当转换 hook 明显增长时再引入 `WifiTransition` 或 `AdapterAction`；
4. 避免把 actor 拆成多个同时操作网卡的并发服务。

### 第四阶段：按实际需求增加策略扩展

只有出现多个真正不同的策略算法后，再引入 `ProvisioningPolicy` trait。只有出现大量格式相同的 adapter 声明后，再考虑声明宏。只有同一个二进制必须动态支持多种网卡后，再增加运行时 adapter registry。

## 11. 判断设计是否健康的检查方法

每次增加需求时，可以先询问以下问题：

1. 这是硬件事实、平台怪癖、产品策略还是通用流程？
2. 修改它是否需要知道具体网卡型号？
3. 如果只是产品偏好，能否只修改配置和策略层？
4. 如果增加一种网卡，是否主要新增 adapter 文件和测试？
5. actor 中是否出现了网卡型号字符串？
6. 是否用多个布尔值表达了一个本应互斥的状态？
7. 是否用特殊数字或字符串承担了隐式语义？
8. 新抽象是否减少了真实重复，还是仅仅移动了分支？
9. 不支持的策略会显式报错或降级，还是被静默忽略？
10. 行为能否通过 fake system、纯决策函数或 actor 测试验证？

如果“修改 AP 保留策略”只影响配置、策略解析和对应测试，而“增加新网卡”只影响 adapter、匹配规则和对应测试，说明边界基本健康。

## 12. 对话要点归纳

本轮讨论形成的主要共识如下：

- 当前担心的核心是多种网卡和多种产品行为组合后出现分支扩散；
- 反射不是解决该问题的主要工具；
- 当前项目已经通过 trait、能力声明、配网计划和 actor 建立了正确基础；
- 元编程已经体现在 Serde derive、async trait、Cargo feature 和资源嵌入中；
- 固定的网卡操作应当保留在 adapter；
- AP 持续时间、连接后关闭或一直开启属于产品策略；
- 简单策略优先使用枚举和运行时配置；
- 复杂策略出现后再引入 `ProvisioningPolicy` trait；
- 编译时主要负责硬件实现和固件裁剪，运行时主要负责产品策略；
- 硬件能力和产品期望必须分开，最终通过显式决策层合并；
- 本项目适合 Rust，当前问题应通过边界调整解决，而不是通过换语言或引入反射解决。
