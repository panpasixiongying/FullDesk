<!-- @author kongweiguang -->

# nnDesk 分支上游兼容与持续同步开发方案

- 文档版本：2026-12-15（Rev 2 — 架构审校修订版）
- 当前基线：
  - 客户端 `nndesk-pro/client`：上游 `kongweiguang/nndesk` **v0.1.25**（`44fe772`），本分支合并提交 `9d00728` / `57d1b9c`
  - 服务端 `nndesk-pro/server`：上游 `kongweiguang/nndesk-server` **v0.1.5**（`b650e4a`）
- 仓库形态：`client/` 与 `server/` 为**两个独立 Git 仓库**，`web/`、`tools/` 与顶层文档位于外层工作目录
- 适用范围：`nndesk-pro/client`、`nndesk-pro/server`、`nndesk-pro/web`、`nndesk-pro/tools` 及本仓库内所有自定义功能
- 配套规范：`nndesk-pro/client/AGENTS.md`（架构红线/测试/CI）与 `design.md`（UI 真值源）。本方案只增加「与上游持续同步」的纪律，不降低原有规范。
- 实施进度（2026-12-15）：Fork 特性位已迁至保留区 48~52（白板 48、打印 49、缩略图 50、手柄 51、UI 树 52），`FEAT_FORK_STREAM` 保留 53 暂不宣告；`protocol/src/fork/` 已落地 Fork Stream 帧编解码与契约测试（传输层分派尚未接线）；UU 媒体配置已覆盖宿主媒体重建、单应用宿主、副屏和热重配路径；服务端协助信令新增兼容默认模式与 `--require-assist-signal-tokens` 强制开关；客户端 `main` 提交 `fba0b89`/`98d6270`，服务端 `main` 提交 `a300e02`。
- 实施进度补充（2026-12-15 晚）：P0 Git 治理已执行（client/server 官方远端更名为 `upstream`、启用 `rerere`、创建 `synced/client-v0.1.25` 与 `synced/server-v0.1.5` 标签；外层 `nndesk-pro/` 已初始化独立 Git 仓库并建立 `VERSIONS.lock`/`.gitignore`；客户端新增 `docs/fork/UPSTREAM_POLICY.md` 作为日常强制准则；新增 `tools/configure-fork-remotes.ps1` 待填入自有 fork 地址）。Fork Stream 已接入 transport 与宿主/主控控制循环：`0x80` TAG 分派与 sidecar 共用接收队列、`send/recv_fork_stream_frame` seam、切流路径代次变化单次重试；`FEAT_FORK_STREAM` 已加入 `KNOWN_FEATURE_BITS`，无能力对端由 `ForkMessage::frame_for_peer` 降级旧 ControlMessage。白板/打印/缩略图/UI 树发送端已迁至 Fork Stream（宿主响应优先 Fork、失败或无能力降级旧通道）并保留旧 `ControlMessage` 解码兼容；手柄 Datagram TAG 迁至 0x80 并兼容解码 0x07。已补 `ForkSettings` 聚合、`ForkUiBridge`/`ForkConsoleState` 骨架、`server/src/ext/schema.rs` 表结构拆分、`xtask fork-audit`、上游线缆快照测试及 OOB 切流/回退 Fork Stream 集成测试；`FORK_STREAM_FLAG_IDEMPOTENT` 仅标记白板 SetEnabled/Stroke/Clear、缩略图与 UI 树请求响应，打印/Undo 不重试，白板模型按 `stroke_id` 去重。

---

## 0. 结论摘要

### 0.1 项目基本准则：Red Hat ↔ CentOS 同步模式（2026-12-17 确立）

本项目的长期演进关系明确定义为 **上游 `kongweiguang/nndesk` / `nndesk-server` = Red Hat，本仓库 `nndesk-pro` = CentOS**：
- **上游修复视作本仓库的漏洞/稳定性 PR**：上游发布的协议修复、P2P/STUN 打洞重构、安全漏洞修补、系统稳定性修复，原则上均拉取到本地合并吸收。
- **先零破坏预演，再分流执行**：每次同步前先 `git fetch upstream --tags` 并通过 `git merge-tree --write-tree` 对当前工作区做只读三方合并模拟（不改动任何工作文件）：
  1. **零冲突**：直接切同步分支拉入合并，跑通门禁（`xtask architecture` / `clippy` / `test`）并记录日志。
  2. **存在冲突**：**禁止擅自覆盖或静默裁决**，必须先向项目负责人汇报冲突文件清单、冲突功能分组以及双方各自改动内容，由负责人确认保留策略（保留上游 / 保留本地 / 双边融合）后再执行正式合并。
- **合并前必须先保护本地成果**：工作区存在未提交改动时，先提交本地快照与 `pre-sync/*` 标签再合并，确保随时一键回滚。

---

1. **双仓分别保持上游只读 + 外层受控**：`client/` 与 `server/` 各自将官方仓库设为只读 `upstream`，个人开发进入各自 `main` / `feat/*`；外层 `web/`、`tools/` 与方案文档纳入独立外层 Git 管理，避免漂浮在版本控制之外。
2. **扩展层独立且克制新增 Crate**：自定义功能默认放进既有 12 个 crate 内部的 `src/fork/` 模块（或既有 `uu-engine` / `mcp`），严格克制新建第 13+ 个 crate；上游热点文件与 UI 桥接只保留极薄 Seam（`ForkUiBridge` 子桥接 + `ForkConsoleState` 子状态）。
3. **协议永不再挤占上游编号、线缆结构体零增字段**：上游 `ControlMessage`、`BulkFrame`、`DatagramPacket`（`< 0x80`）、特性位（`< 48`）、`postcard` 线缆结构体、HTTP 路由、数据库顺序迁移一律不追加本地项；新协议能力走保留区（Bi-Stream TAG `0x80+`、Datagram TAG `0x80+`、特性位 `48..63`）。
4. **每次上游升级走固定 Runbook**：双仓配对备份 → 同步分支合并 → 按裁决表解决冲突 → 上游门禁 + 本地 `build-and-verify.ps1`（含 `fxc-shim` 真 Release 校验）→ 打配对标签；禁止边升级边夹带新功能。
5. **用测试、脚本与并行公约防回归**：新增 Fork 协议契约测试、特性位/Datagram 保留区检查、`postcard` 线缆快照保护、Seam 变更审计；多 Agent/多人并行时仅单任务修改 Seam 与 `Cargo.toml`/`Cargo.lock`。

---

## 1. 目标与非目标

### 目标

- 上游发布新版本后，能在可预期时间内完成合并，冲突集中在少数明确登记的 seam 文件。
- 自定义功能可以独立迭代、独立测试、独立开关/回退，不需要修改上游核心语义。
- 与上游客户端/服务端互通时：对方忽略未知 Fork 能力；没有 Fork 对端时自动降级，不发送 Fork 帧。
- 任何一次上游同步都可回滚到同步前状态。

### 非目标

- 不追求把 Fork 变成上游替代版本，也不要求上游接受我们的所有改动。
- 不为了「干净」重写已经可用的本地功能；存量代码按路线图渐进迁移。
- 不允许为了合并方便删除上游安全修复或虚拟屏/单应用等核心能力。

---

## 2. 上次合并复盘（v0.1.20 → v0.1.25）

这次实际数据：

- 上游 59 个提交、322 个文件变更、约 +37527 / -3438 行。
- 本地待合并状态 169 项变更；与上游重叠 59 个文件；最终产生 **20 个冲突文件**。
- 冲突主因不是 Git 能力，而是结构问题：

| 根因 | 本次例子 | 后续规则 |
| --- | --- | --- |
| 在本地重复移植上游修复 | MTA 初始化、MttVDD 分辨率、DisplayInputTopologyCache、唯一屏卸载保护 | 发现上游已有同源修复时**采用上游版本**，只保留必要的本地扩展；不再维护平行实现 |
| 把功能逻辑写进上游热点文件 | `host_runner.rs`、`host_pumps.rs`、`runtime.rs`、`viewer_session.rs` | 热点文件只保留接线/策略工厂调用；逻辑进入 `fork/` 模块 |
| 直接向协议枚举/特性位追加本地项 | `ControlMessage` 尾部 7 个变体、`FEAT_*` 位 7~11 与上游撞车 | 新能力走 Fork 协议保留区；现有项冻结并迁移 |
| 同一结构体两边各加字段 | `PersistedUiPrefs`、`TelemetrySnapshot` | 持久化/内存 DTO 收敛到尾部单个 `fork` 块；**进入 `postcard` 线缆的结构体严禁增字段**，改走 Fork 流 |
| 大型未提交工作树直接升级 | 169 项本地改动混在工作区 | 每次同步前必须干净提交；功能分支小步合并 |

结论：**后续开发不再和上游抢同一批文件和编号，而是建立自己的扩展边界。**

---

## 3. 仓库、分支与提交规范

### 3.1 仓库拓扑与远端

当前工作区包含**两个独立上游仓库 + 外层扩展资产**，必须分别管理并配对打标：

- `nndesk-pro/client`：对应上游 `https://github.com/kongweiguang/nndesk.git`
- `nndesk-pro/server`：对应上游 `https://github.com/kongweiguang/nndesk-server.git`
- `nndesk-pro/` 外层资产（`web/`、`tools/`、`*.md` 文档）：建议初始化独立外层 Git 仓库（`.gitignore` 忽略 `client/`、`server/`、`dist/`），防止工具脚本与 Web 前端脱离版本保护与回滚能力。
- 注意：外层现有 `.github/workflows/release.yml` 仍按 monorepo 假设直接读取 `client/` 与 `server/` 目录；启用远端 CI 前需改为按 `VERSIONS.lock` 检出对应版本（或改为子模块），否则忽略目录后 CI 会缺少源码。

在 `client/` 与 `server/` 中分别将官方仓库重命名为只读 `upstream`：

```bash
# 在 nndesk-pro/client 与 nndesk-pro/server 目录下分别执行：
git remote rename origin upstream
# 如果已有自己的托管仓库，再添加 origin：
# git remote add origin <your-fork-url>
git fetch upstream --tags
```

- `upstream/main`：官方主线，只读。
- `main`：本仓库可交付集成分支，始终同时包含「最新已同步上游 + 本地功能」。
- `sync/upstream-vX.Y.Z`：单次上游同步临时分支。
- `feat/<topic>`：单个自定义功能的短期分支，建议一周内合并回 `main`。
- `backup/`、`pre-sync/*`：只做备份与回滚点，不承接新功能。
- **配对标签规范**：客户端使用 `synced/client-vX.Y.Z`，服务端使用 `synced/server-vA.B.C`，并在 §13 维护「客户端 ↔ 服务端最低兼容矩阵」。

### 3.2 提交类型

| 前缀 | 含义 | 规则 |
| --- | --- | --- |
| `sync(upstream): vX.Y.Z` | 合并上游 | 单独提交，不夹带功能改动；记录上游 tag/提交 |
| `fork(<scope>): ...` | 自定义功能/修复 | 只改扩展模块或登记过的 seam |
| `fix(core): ...` | 必须修上游核心的缺陷 | 先看上游是否已修；提交说明写清 seam 目的 |
| `chore(merge): ...` | 冲突适配/测试常量更新 | 只做合并后适配，不扩展功能 |

### 3.3 保护规则

- 开始上游同步前工作区必须干净；未提交改动先进入 `feat/*` 或备份提交。
- 禁止边同步边开发新功能；同步完成并打 `synced/vX.Y.Z` 标签后再切新功能分支。
- 开启冲突经验复用：`git config rerere.enabled true`。
- 提交/暂存遵循 `AGENTS.md` 的精确路径原则 `git add <path>`；合并冲突提交也只添加已解决的路径，不使用 `git add -A` 清理现场。
- **多 Agent / 多人并行防冲突公约**：
  - 同一时间仅允许**一个活跃任务**修改登记在册的 Seam 文件、`Cargo.toml`、`Cargo.lock` 或 `xtask/src/architecture.rs`；
  - 其余并行任务一律只在各自独立的 `fork/` 新文件内开发与测试，待锁释放或合入阶段再统一做 3~5 行 Seam 接线；
  - 禁止并发在同一 `CARGO_TARGET_DIR`（如 `D:\dev\env\cache\rust-build`）下同时执行 `client` 与 `server` 写锁构建。

---

## 4. 架构隔离：薄缝 + 扩展层

### 4.1 目录布局

遵循 `AGENTS.md` 的 DDD 单向依赖，不新建不必要的 crate：

```text
crates/domain/src/fork/                 # Fork 纯领域类型、设置块、状态机
crates/protocol/src/fork/               # Fork 流协议、消息类型、版本、特性位常量
crates/application/src/fork/            # Fork 用例/端口扩展（只依赖下层）
crates/transport/src/fork/              # FakeTCP、代理、附加传输适配
crates/media/src/fork/                  # UU 媒体策略、编码器/ABR 装饰器
crates/infrastructure/src/fork/         # 扩展采集、UI 树、教程录制、外部接口
crates/nndesk-ui/src/fork/              # 扩展面板/设置卡片注册与视图
crates/nndesk-desktop/src/fork/         # 组合根扩展装配（bootstrap/hooks）
crates/nndesk-host/src/fork/            # 无头宿主扩展装配
crates/uu-engine/                       # 独立算法引擎（已存在）
crates/mcp/                             # MCP 扩展（已存在）
server/src/ext/                         # 服务端扩展路由、表结构、FakeTCP/信令扩展
```

- 现有独立 crate（`uu-engine`、`mcp` 等）保持独立，不把算法重新塞回上游 crate。
- **严格克制新增第 13+ 个 workspace crate**：由于 `client/xtask/src/architecture.rs` 强校验固定包清单 `EXPECTED_WORKSPACE_PACKAGES: [&str; 12]`，每多一个独立 crate 就会在 `Cargo.toml`、`Cargo.lock`、`architecture.rs` 以及 `xtask/tests/unit/architecture.rs` 的 `valid_workspace()` fixture 增加四处长期合并冲突点（本地新增 `uu-engine`/`mcp` 时已实际踩中）。因此**默认优先放入既有 12 个 crate 内部的 `src/fork/` 目录**（或复用 `uu-engine` / `mcp`）；仅当新功能必须编译为独立可执行文件或彻底解耦运行时依赖时，才允许评审新增独立 crate。
- 每层 `fork/mod.rs` 暴露少量明确入口；上游文件不直接引用 `fork/` 内部类型。

### 4.2 允许的 seam 清单

这些文件上游会持续修改，属于**高风险共享文件**。任何本地改动只能是对 `fork` 模块的声明/接线，且必须带 `[FORK-SEAM:<id>]` 标记：

| 文件 | 允许的 Fork 改动上限 | 目标形态 |
| --- | --- | --- |
| `Cargo.toml` | 新增 workspace 成员/依赖 | 完成后很少变动 |
| `crates/protocol/src/control.rs` / `control_ext.rs` | 仅存量 70~76 旧变体与 `MAX_CONTROL_MESSAGE_DISCRIMINANT` 维护；不再新增 | 新功能零改动 |
| `crates/protocol/src/lib.rs` | 一行 `pub use fork::...` | 不手工展开大列表 |
| `crates/application/src/ports/storage.rs` / `settings_dto.rs` | 一个 `fork: ForkSettings` 字段及默认值 | 不再散落加独立字段 |
| `crates/nndesk-desktop/src/runtime.rs` | 一处 `fork::bootstrap(&...)` 调用/一个字段 | 代理启动等逻辑放 `fork/` |
| `crates/nndesk-desktop/src/runtime_types.rs` / `viewer_session.rs` | 一处 hook 调用或回调注册 | 不写具体扩展逻辑 |
| `crates/nndesk-desktop/src/host_pumps.rs` / `crates/nndesk-host/src/session_pumps.rs` | 一处配置工厂/策略构造调用 | UU 媒体策略由 `fork` 装饰器返回 |
| `crates/nndesk-ui/src/bridge.rs` / `crates/nndesk-desktop/src/ui_bridge.rs` | 仅 1 个 `fn fork_bridge(&self) -> Option<Arc<dyn ForkUiBridge>>` seam 方法 | 所有 Fork 桥接方法收敛进 `nndesk-ui/src/fork/bridge.rs` |
| `crates/nndesk-ui/src/console/mod.rs` | 仅 1 个 `pub(crate) fork: ForkConsoleState` 字段 + 1 处扩展面板注册 | 不再往 `MainConsoleView` 平铺 Fork `InputState` 与开关字段 |
| `crates/transport/src/control_plane.rs` | Fork 流 TAG 分派的一小段（若采用 Fork 流） | 独立 `fork_stream` 处理模块 |
| `server/src/lib.rs` / `src/http/mod.rs` | 一行扩展路由/启动调用 | 实现在 `src/ext/` |
| `server/src/storage/migrations.rs` | 不修改既有迁移；扩展表由 `ext/schema.rs` 幂等建表 | 表名 `fork_*` |

**薄缝规则**：seam 文件里不写算法、不建状态机、不复制上游函数。超过约 15 行实质逻辑时，必须移回 `fork/` 模块，只留调用。

### 4.3 Seam 写法

本地接线用统一注释标记，方便合并时只回放这些行：

```rust
// [FORK-SEAM:runtime-bootstrap] 启动 fork 扩展；实现见 crate::fork。
crate::fork::bootstrap(&mut ep_config, &settings).await;
```

- 一个 seam 一个独立 id；提交说明列出新增/修改的 seam id。
- 禁止把多个功能混进同一个没有标记的大段修改。

### 4.4 依赖红线

- `fork/` 目录仍遵守 `AGENTS.md` 的分层依赖；`domain/protocol` 的 `fork` 子模块同样不得引入 I/O、运行时或平台依赖。
- 上游 crate 只允许在组合根调用 `fork`；禁止 `fork` 反向侵入上游核心状态机。
- `cargo xtask architecture` 必须保持通过；新增依赖要同步 `xtask` 白名单，但只白名单纯库。

---

## 5. 协议兼容规范

### 5.1 线缆铁律

1. **严禁**在上游 `ControlMessage`、`BulkFrame`、`DatagramPacket` 枚举中间插入/重排/改字段；上游变体保持原编号与原语义。
2. **严禁**继续向 `ControlMessage` 追加新变体来承载 Fork 功能。
3. **严禁向任何进入 `postcard` 线缆的既有结构体追加字段**（如 `HandshakeHello`、`StreamProfile`、`PeerCapabilitiesExtInfo` 等）：`postcard` 为纯位置无字段名二进制编码，末尾加字段会直接导致与纯上游互通时解码报 `UnexpectedEnd`；线缆扩展载荷必须走 `Fork Stream (0x80)` 独立消息。
4. 上游对端没有声明某个能力位时，不发送对应扩展帧；未知流 TAG 被对端 reset 时不能导致主会话失败。
5. 协议常量改动必须同时更新契约测试；上游测试对「上游已知最大判别子」的精确断言只做最小适配。

### 5.2 编号保留区

| 编号空间 | 归属 | 规则 |
| --- | --- | --- |
| `ControlMessage` 判别子 | 上游 | 不新增；存量本地变体 70~76 冻结为 legacy 只读兼容 |
| `DatagramPacket` TAG | 上游 `0x01..0x7F`（当前已用到 `0x06`） | **Fork 保留 `0x80..0xFF`**；存量 `TAG_GAMEPAD_STATE = 0x07` 紧邻上游，标为 legacy 并在 P1 迁移至 `0x80` |
| `FEAT_*` 特性位 `0..9` | 上游（v0.1.25 现状） | 由上游定义，Fork 不分配 |
| `FEAT_*` `10..14` | 历史 Fork（白板/打印/缩略图/手柄/UI 树） | 已迁移至 48~52；当前未保留旧位双声明，旧 Fork 对端需同步升级（如需兼容须另补双位映射） |
| `FEAT_*` `15..47` | 上游增长预留 | Fork 禁止使用 |
| `FEAT_*` `48..63` | Fork 保留 | 新功能从这里分配；新功能必须登记 |
| Bi-Stream TAG | 上游低段（当前 0x00 与 Bulk 标签 1..4） | Fork 流使用 `0x80` 起的高段，先用 `0x80` 作为 Fork 控制流 |
| 上游 ALPN / 独立应用 ALPN | 上游 | Fork 不占用；确需独立 ALPN 用 `nndesk-fork-*` 前缀并登记 |
| HTTP 路由 | 上游 `/api/v1/...` 核心 | Fork 统一放 `/api/v1/fork/...`；旧本地路由保留兼容期 |
| SQLite 表 | 上游核心表 | Fork 表统一 `fork_` 前缀，由 `ext/schema.rs` 幂等创建 |

### 5.3 推荐的 Fork 协议通道（新功能默认方案）

- 使用一条独立的 QUIC Bi-Stream，首字节 TAG = `0x80`（Fork Control Stream）。实测上游 `control_plane.rs` 遇到未知 TAG 仅 `reset(0x1003)` 该子流并 `continue`，不会影响 Plane 0 主连接。
- 流内固定头：`version(u8) + msg_type(u16 BE) + flags(u16 BE) + payload_len(u32 BE)`（9 字节；与当前 `protocol/src/fork/stream.rs` 实现一致）；单帧上限统一小于 Plane 0 的 4 MiB，大载荷分块。
- 消息体定义在 `crates/protocol/src/fork/`，拥有独立 `ForkMessage` 枚举，新增类型只追加在这个枚举尾部；其判别版本由 `version` 管理。
- 能力协商：握手特性位使用 `FEAT_FORK_STREAM`（固定 `1 << 53`；当前实现已保留但尚未加入 `KNOWN_FEATURE_BITS`，传输层接线和降级测试完成后再宣告）；双方声明后任一方可开流；旧 Fork 对端不认识的消息类型按 `msg_type` 跳过/断开该流，不影响主控制流。
- 未知 `msg_type`：在该流内返回带原因的 close 或忽略；未知 `version`：降级/关闭流。
- **OOB P2P 切流与断流重连规则**：上游 `control_plane.rs` 支持从 Iroh Relay 切流至 OOB 直连 QUIC（`control_cutover`）。Fork 流必须归属于会话级逻辑通道并具备**断流自动重开 + 幂等状态重同步**能力（如切流后按需重开 `0x80` 子流并重发白板快照/能力声明），且 Fork 流重开失败或被对端 reset 绝不得中断 Plane 0 主会话。
- 数据报类扩展（如虚拟手柄）：严禁复用 `0x01..0x7F` 低位 TAG；高频实时数据报统一使用 `0x80..0xFF` 保留高 TAG（手柄迁移至 `0x80`），低频扩展改走 Fork Stream。
- 客户端/服务端与上游互通验证至少包含：上游对端 reset 未知流 TAG 后主会话继续工作；无 Fork 位时不发起 Fork 流；OOB 切流后 Fork 流能平滑重建或安全降级。

### 5.4 存量本地协议项的迁移

当前本地 7 个 `ControlMessage` 变体（WhiteboardEvent、RemotePrintRequest、RemotePrintAck、ThumbnailRequest、ThumbnailFrame、UiTreeRequest、UiTreeResponse，标签 70~76）与 5 个低段特性位属于**技术债**：

- 保留 current 解码器与测试，避免已有 Fork 对端立即失联。
- 路线图 P1 将新发送统一迁到 Fork 流；旧变体只留 decode 兼容，不再扩展。
- 特性位迁移到 `48..52`（例如白板 48、打印 49、缩略图 50、手柄 51、UI 树 52）；过渡期可同时声明旧位，但必须在 Fork 发布说明中标注窗口期，窗口期结束后移除旧位发送。
- 迁移完成后，上游再追加 `ControlMessage` 变体只会改变上游段编号，Fork 流完全不受影响。

---

## 6. 配置、服务端与 UI 隔离

### 6.1 配置与持久化

- 所有自定义设置收敛到一个 `ForkSettings`：

```rust
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ForkSettings {
    pub uu_engine: nndesk_domain::UuEngineConfig,
    pub stealth_knock_token: Option<String>,
    pub fake_tcp: ForkFakeTcpSettings,
    pub web_assist: ForkWebAssistSettings,
    // 新功能只加在这里，或加子结构；不再往 AppSettings 顶层散落
}
```

- `AppSettings` 只允许增加一个 `fork: ForkSettings` 字段（放结构体末尾）；`PersistedUiPrefs` 与纯进程内内存态 `TelemetrySnapshot` 同理。
- **区分序列化边界**：上述「尾部加 `fork` 块」规则**仅适用于 JSON/TOML 持久化文件与进程内内存结构体**；凡进入 `postcard` 网络线缆的结构体禁止加字段（见 §5.1）。
- 旧字段反序列化：`#[serde(default)]` + 迁移函数在 `fork` 模块内完成；不修改上游 DTO 语义。
- 本地偏好如 `fullscreen_exit_shortcut` 这类 UI 字段先保留现有位置，未来统一收敛到 `ui.fork`；收敛前保持双读兼容。

### 6.2 服务端

- Fork HTTP 路由全部在 `server/src/ext/routes.rs` 定义，只在整个 Router 上 merge/嵌套一次：`/api/v1/fork/...`。旧 `/api/v1/...` 本地接口保留兼容期。
- FakeTCP 隧道、协助信令令牌、`assist_rooms` 等表由 `server/src/ext/schema.rs` 使用 `CREATE TABLE IF NOT EXISTS` 自建；不再编辑上游顺序迁移文件。
- 服务端 auth 中间件、stealth knock、RBAC 核心逻辑不改；扩展路由复用上游的鉴权提取器/状态类型，通过 seam 注入。
- 上游无该扩展时，Fork 客户端必须能退回到纯上游接口（例如协助信令回退旧流程）。
- **官方客户端兼容默认值**：服务端扩展不得默认破坏未声明 Fork 能力的官方 Web/Mobile 客户端；例如协助房间信令角色令牌默认以兼容模式运行，强制校验必须通过显式服务端开关开启（当前为 `--require-assist-signal-tokens` / `NNDESK_SERVER_REQUIRE_ASSIST_SIGNAL_TOKENS`）。

### 6.3 UI 扩展（子桥接 + 子状态模式）

为避免 `nndesk-ui/src/bridge.rs`、`nndesk-desktop/src/ui_bridge.rs` 与 `nndesk-ui/src/console/mod.rs` 在每次上游合并时爆发大面积冲突，UI 层统一采用 **Sub-Bridge + Sub-State** 两点极薄接入：

```rust
// [FORK-SEAM:ui-fork-bridge] nndesk-ui/src/bridge.rs 中 UiAppBridge 仅保留此 1 个扩展入口：
fn fork_bridge(&self) -> Option<Arc<dyn crate::fork::ForkUiBridge>> {
    None
}

// [FORK-SEAM:console-fork-state] nndesk-ui/src/console/mod.rs 中 MainConsoleView 仅保留此 1 个子状态：
pub(crate) fork: crate::fork::ForkConsoleState,
```

- **子桥接（`ForkUiBridge`）**：教程工作室、传输控制中心、团队 RBAC、BLAKE3 审计链等所有 Fork 专属桥接方法全部定义在 `nndesk-ui/src/fork/bridge.rs`，由 `nndesk-desktop/src/fork/ui_bridge.rs` 实现，不再往上游 `UiAppBridge` 追加散落方法。
- **子状态（`ForkConsoleState`）**：所有 Fork 页面的 `Entity<InputState>`、菜单开关、异步忙态全部收敛至 `nndesk-ui/src/fork/state.rs`，不再平铺进 `MainConsoleView`。
- **扩展注册表**：`nndesk-ui/src/fork/` 提供侧栏导航项、设置页卡片与会话工具栏按钮的集中注册表；上游页面零复制，视觉与快捷键仍以 `design.md` 与 `ThemeTokens` 为准。

---

## 7. 各层接入点速查

| 功能类型 | 放置位置 | 上游文件最多改动 | 示例 |
| --- | --- | --- | --- |
| 新控制消息 | `crates/protocol/src/fork/`（Fork 流） | 协议枚举零改动；`control_plane.rs` 一个 TAG 分派 seam | 白板、打印、缩略图、UI 树迁移 |
| 新传输/穿透 | `crates/transport/src/fork/` + runtime 一个 bootstrap seam | `runtime.rs` 一处调用 | FakeTCP 代理、中继策略 |
| 媒体增强 | `crates/uu-engine` + `crates/media/src/fork/` 装饰器 | `host_pumps.rs`/`session_pumps.rs` 一处策略构造 | UU 限流、色度自适应、遥测 |
| 领域/配置 | `crates/domain/src/fork/` | `AppSettings` 一个 `fork` 字段 | ForkSettings |
| MCP/自动化 | `crates/mcp/` 独立 crate | 组合根启动一处 | MCP IPC 桥 |
| UI | `crates/nndesk-ui/src/fork/` | `bridge.rs` 1 个 `fork_bridge()` + `console/mod.rs` 1 个 `fork: ForkConsoleState` 与 1 处注册 | 教程工作室、传输控制中心、白板/审计/RBAC 面板 |
| 教程/录制/导出 | `infrastructure/src/fork/` 或独立模块 | 无或单个导出 | tutorial recorder/export |
| 服务端扩展 | `server/src/ext/` | `lib.rs`/`http/mod.rs` 各一处 | assist token、faketcp 上游 |
| Web | `nndesk-pro/web` | 仅扩展 API 客户端 | assist 面板、knock、屏幕流 |

---

## 8. 新功能开发模板与完成定义（DoD）

每次开新功能，先在 issue/笔记里填完这张表，再写代码：

```text
功能名：
对上游的影响面：纯 fork 模块 / 需要哪个 seam
协议：无 / Fork Stream msg_type=XX / 其他（需登记）
特性位：FEAT_FORK_xxx = 1 << NN（48~63）
HTTP 路由：无 / /api/v1/fork/...
数据库：无 / fork_xxx 表
配置：ForkSettings.xxx
对端无该能力时行为：不发送扩展帧 / 降级为 ...
回退开关：设置项 / 环境变量
测试：契约测试、回归测试、上游测试兼容
```

**DoD 门禁：**

1. 新文件优先放在 `fork/`/独立 crate；seam 文件只含标记接线。
2. 上游侧行为在 Fork 关闭或对端无能力时保持原样。
3. 协议新类型在 `ForkMessage` 尾部追加，带版本与长度上限；不修改上游枚举/低段特性位。
4. 配置字段有 `serde(default)`，旧配置文件可加载；持久化结构可往返。
5. 至少有：正常路径、旧对端/无能力降级、畸形输入拒绝、上游协议常量不变保护。
6. `cargo xtask ci` 通过；新增依赖更新架构检查白名单并说明纯度。
7. 更新本文件「Fork 功能登记表」与相关 seam 注释。

---

## 9. 上游同步 Runbook

### 9.1 同步前（`client` 与 `server` 按需配对执行）

```bash
# 在待同步仓库（nndesk-pro/client 或 nndesk-pro/server）内执行：
git status --short                      # 必须为空
git fetch upstream --tags
git log --oneline main..upstream/main   # 浏览上游提交范围
git tag pre-sync/client-vX.Y.Z          # 服务端对应 pre-sync/server-vA.B.C
```

- 记录上游变更范围、是否涉及协议枚举/特性位/Datagram TAG/`postcard` 线缆结构体/设置结构/`gpui-pre` 版本/迁移表。
- 若外层 `web/` 或 `tools/` 有未提交调整，先在外层仓提交备份快照。
- 如果有长生命周期未合并功能分支，先合并回 `main` 或明确暂缓。

### 9.2 同步分支

```bash
git switch -c sync/upstream-vX.Y.Z main
git merge --no-ff upstream/main     # 或直接合入指定 tag；不要 rebase 已共享的 main
# 解决冲突、运行门禁后：
git switch main
git merge --no-ff sync/upstream-vX.Y.Z
git tag synced/client-vX.Y.Z        # 服务端对应 synced/server-vA.B.C
```

- 一次同步只解决上游整合与接口适配，不新增功能。
- 需要临时适配上游测试常量时，单独在合并提交里说明。

### 9.3 冲突裁决表

| 冲突类别 | 裁决 |
| --- | --- |
| 上游核心逻辑/安全修复 | 采用上游完整实现；只把登记过的 seam 接线补回；不保留本地旧拷贝（如本次 MTA、MttVDD、DisplayInputTopologyCache、唯一屏卸载保护） |
| Fork 独占新文件 | 保留本地；若上游新增同名文件则把本地改名/迁入 `fork/`，不能覆盖 |
| `ControlMessage` 尾部 | 上游变体保持原顺序在前；旧本地 7 个变体只在最后；`MAX_CONTROL_MESSAGE_DISCRIMINANT` 按实际值更新并把上游精确断言改为动态/新值；禁止把本地变体插中间 |
| `DatagramPacket` TAG | 上游 `0x01..0x7F` 保持不动；Fork 只用 `0x80..0xFF`；旧 `0x07` 手柄在迁移前如撞上游号立即切至 `0x80` |
| 特性位 | 上游位保持不动；Fork 只用 48~63；旧 10~14 不再分配（当前实现不与旧 Fork 对端双位兼容） |
| 持久化/内存 DTO vs 线缆结构体 | `AppSettings` / `UiPrefs` / 内存 `TelemetrySnapshot` 取并集且 Fork 块放末尾；**`postcard` 线缆结构体严格采用上游定义、绝不夹带 Fork 字段** |
| Host/媒体热点 | 保留上游新 API（例如 clone 参数、新字段），把本地 UU 接线放到策略工厂/装饰器；不引入重复 `active_enc_cfg`、重复 `AbrController` 构造 |
| 服务端 | 上游路由/迁移/鉴权优先；Fork 路由与建表放 `src/ext/`，只保留 merge 行 |
| 测试 | 上游核心测试保持原样；只有精确协议常量/版本号因 Fork 扩展必须调整时，改动最小并留说明 |
| 锁文件/生成文件 | 用 `cargo` 重新生成，不手工合并；不提交本地构建产物 |

### 9.4 同步后验证与回滚

- **上游标准门禁**（在 `client/` 内）：`cargo run -p xtask -- architecture`、`cargo xtask ci`（fmt/clippy/test）；`git diff --stat upstream/main...main` 审阅所有上游文件改动。
- **本机全量双仓与真 Release 验收入口**（在 `nndesk-pro/` 根执行）：
  ```powershell
  powershell -ExecutionPolicy Bypass -File "tools\build-and-verify.ps1"
  # 准备发布出包时追加 -Release（验证 fxc-shim.c + d3dcompiler_47.dll 正式着色器编译与 SHA256SUMS.txt）
  powershell -ExecutionPolicy Bypass -File "tools\build-and-verify.ps1" -Release
  ```
- **GPUI 版本联动检查**：若上游升级了 `gpui-pre` / `gpui-kit` 版本，必须同步验证 `tools/fxc-shim.c` 仍能零报错编过全部内嵌 HLSL 着色器并正常拉起无黑框 GUI。
- 检查协议契约：上游 `ControlMessage`/Bulk/Datagram 线缆编号与 `postcard` 结构体布局未改；Fork Stream 版本与 OOB 切流重开可处理旧对端；特性位与 Datagram TAG 无低段新占用。
- 检查上游测试结果：除确因 Fork 兼容常量调整外不允许修改上游测试预期。
- 回滚：切回 `pre-sync/client-vX.Y.Z` / `pre-sync/server-vA.B.C` 标签或 `backup/*` 分支；必要时从 `work/backup-client-pre-upstream-merge-*` 恢复整目录。

---

## 10. 自动化门禁建议

在 `xtask` 增加（或脚本化）以下检查，纳入 CI：

1. **编号保留区静态检查**：Fork 特性位常量必须落在 `48..63`、`DatagramPacket` Fork TAG 必须落在 `0x80..0xFF`、Bi-Stream Fork TAG 必须落在 `0x80..0xFF`；`KNOWN_FEATURE_BITS` 仅允许通过单个 `FORK_FEATURE_BITS` 聚合接入。
2. **协议稳定性与线缆快照测试**：
   - 上游 `ControlMessage` 已知变体编号与 `postcard` 线缆结构体（`HandshakeHello` / `StreamProfile` 等）二进制编码字节快照不被 Fork 改变；
   - Fork 流未知 `msg_type` / 未知版本与 OOB 切流断流重开处理；
   - 无 Fork 特性位的对端不会收到 Fork 流或 `0x80+` Datagram；
   - 旧本地 70~76 变体与 `0x07` 手柄解码兼容测试。
3. **Seam 审计**：`git diff --name-only upstream/main...main` 中受保护上游文件只允许 seam 文件，且 diff 行数/标记检查；新功能改动出现核心布局文件时告警。
4. **双套测试**：
   - 上游套件原样跑；
   - Fork 新功能测试按 crate/feature 跑；
   - 条件允许时构建 `--no-default-features` 以验证 Fork 关闭时核心行为（新增功能默认通过 Cargo feature 或运行时开关隔离）。
5. **配置兼容测试**：旧版本配置文件/JSON 反序列化成功，缺省值正确。
6. **服务端扩展隔离测试**：禁用 `ext` 路由时上游接口测试全部通过；Fork 表幂等建表。

---

## 11. 分阶段落地路线图

### P0：立即执行（0~3 天）

- 在仓库根放置本方案；在 `client/` 与 `server/` 分别配置 `git rerere.enabled true`。
- 完成双仓远端规范化（`origin -> upstream`）并打齐配对基线标签：`synced/client-v0.1.25`、`synced/server-v0.1.5`；同时为外层 `web/`、`tools/`、文档建独立版本保护仓。
- 立即冻结底线：**禁止新增 `ControlMessage` 变体、禁止分配 `< 48` 特性位、禁止分配 `< 0x80` Datagram TAG、禁止向 `postcard` 线缆结构体增字段、禁止修改上游顺序迁移**。
- 把当前 7 个本地变体 / `0x07` 游戏手柄 TAG 登记为 legacy 待迁移清单；5 个低段特性位已迁至 48~52（`fba0b89`），当前未保留旧位双声明，旧 Fork 对端需同步升级。

### P1：协议、配置与 UI 桥接硬隔离（1~2 周，优先级最高）

1. 在 `crates/protocol/src/fork/` 实现 Fork Control Stream（TAG `0x80`、版本、消息类型、长度上限、未知类型处理与 OOB 切流重开协议）。
2. 在 `control_plane.rs` 仅增加一个 Fork TAG 分派 seam，处理器放 `fork_stream` 模块。
3. 将白板、远程打印、缩略图、UI 树的新发送迁移到 Fork Stream；游戏手柄 Datagram 迁移至 `0x80`（保留 `0x07` 解码兼容窗口）。
4. `FEAT_FORK_*` 位 48~52 已落地（`fba0b89`）；继续登记过渡期旧位兼容策略并设定移除窗口。
5. 引入 `ForkSettings` 聚合块；`AppSettings` / `PersistedUiPrefs` 的新字段只进入该块。
6. 建立 UI **子桥接 + 子状态骨架**（`UiAppBridge::fork_bridge()` + `MainConsoleView.fork: ForkConsoleState`），后续所有新 UI 功能零冲突直插。
7. 服务端：把 assist token/信令路由/faketcp 等既有扩展逐步迁到 `server/src/ext/`，表由 `ext/schema.rs` 幂等创建。

### P2：热点缝收敛（2~4 周）

- **Runtime**：`runtime.rs` 只留 `fork::bootstrap` 一行；FakeTCP 代理启动、模式切换、会话强制中继都封装进 `crates/nndesk-desktop/src/fork/`。
- **媒体**：把 UU 限流/色度/遥测包装为策略对象与 `fork` 工厂；`host_runner.rs` 的修改降到单个策略调用，遵循上游新编码器接口。
- **UI**：建立 fork 扩展注册表，把教程、传输中心卡片、MCP/白板面板注册进去；上游页面零复制。
- **Web/Server**：扩展 API 使用 `/api/v1/fork/*` 与独立 schema；旧路径保留兼容并标注弃用。
- 增加 `xtask fork-audit` 与 CI 契约测试。

### P3：长期维护（持续）

- 每次上游发布按 Runbook 同步，20 分钟内可判断影响面；冲突只出现在登记 seam。
- 每月做一次 seam 清理与 legacy 删除窗口评审。
- 每个新功能合入前检查登记表与 DoD；不再允许「先塞进上游文件以后再说」。

---

## 12. 禁止清单

- ❌ 往 `ControlMessage`/`BulkFrame`/`DatagramPacket` 中间或尾部追加新的 Fork 语义变体（存量 legacy 只保留不再新增）。
- ❌ 往任何进入 `postcard` 线缆的结构体（如 `HandshakeHello`、`StreamProfile` 等）新增或重排字段。
- ❌ 占用上游低段特性位（当前 `< 48` 的新分配）、低段 Datagram TAG（`< 0x80`）或硬编码数字特性位。
- ❌ 在 `host_runner.rs`、`runtime.rs`、`host_pumps.rs`、`bridge.rs`、`ui_bridge.rs`、`console/mod.rs` 等热点文件写业务算法或平铺大量 Fork 字段/方法，而不是薄缝接线。
- ❌ 未经评审随意新增第 13+ 个 workspace crate（破坏固定包清单并放大 `Cargo.toml`/`architecture.rs` 冲突）。
- ❌ 在 `server/src/storage/migrations.rs` 的顺序迁移链中插入 Fork 迁移。
- ❌ 复制上游页面/核心函数来改一个行为；应使用扩展注册或装饰器。
- ❌ 把上游已修复的重复实现继续留在本地（如旧 MTA/MTT 补丁）；发现即删除并采用上游版本。
- ❌ 多任务并发修改同一 Seam / `Cargo.toml` / `Cargo.lock`，或用 `git add -A` 掩盖合并现场、在同步分支夹带新功能。
- ❌ 为了通过测试把精确协议断言改成宽松断言而不说明；可改的只有因 Fork 保留区造成的最大判别子/最大值变化，并同步记录。

---

## 13. Fork 功能登记表与双仓兼容矩阵（持续维护）

### 13.1 客户端 ↔ 服务端版本配对基线

| 集成分支基线 | `client` 上游基线 | `server` 上游基线 | 关键兼容说明 |
| --- | --- | --- | --- |
| `2026-12-15` 当前基线 | `v0.1.25` (`44fe772`) | `v0.1.5` (`b650e4a`) | 兼容纯上游 `v0.1.25` 客户端/服务端；无 Fork 能力位时不发送扩展帧 |

### 13.2 Fork 功能登记表

| 功能 | 当前实现位置 | 协议/位 | 目标形态 |
| --- | --- | --- | --- |
| FakeTCP 伪装中继与传输控制中心 | `transport/faketcp_*`、`runtime.rs`、`nndesk-ui/console/transport_center.rs` | HTTP CONNECT + Iroh proxy_url；无 ControlMessage | 迁入 `fork/`，`runtime.rs` 保留 bootstrap seam |
| Web 协助（屏幕/注入/信令令牌/手机键盘防遮挡） | `nndesk-desktop/account_sync.rs`、`server/http/assist_links.rs`/`webrtc_signal.rs`、`web/` | 服务端 API；token 扩展字段 | server `ext/` 路由 + 自有 schema + 外层仓追踪 `web/` |
| SPAKE2 | `crates/protocol/src/auth.rs` | 纯库 API；未来接入 Fork 握手 | 保持独立模块，不碰上游枚举 |
| UU 引擎/媒体 telemetry | `crates/uu-engine`、`media/pipeline/host_runner.rs`、`host_pumps.rs` | 设置 `uu_engine`；内存遥测字段 | 策略装饰器 + `ForkSettings` |
| MCP 桥 | `crates/mcp`、desktop MCP bridge | 无协议扩展；本地 IPC | 独立 crate 继续独立 |
| 白板/打印/缩略图/UI 树 | `protocol/control.rs` 变体 70~76；特性位已迁至 48~52 | legacy 变体 + 高位特性位 | **P1 发送路径迁移到 Fork Stream (`0x80`)** |
| 游戏手柄 | `protocol/datagram.rs` TAG `0x07`；`FEAT_GAMEPAD_PASSTHROUGH` 已迁至 51 | 高位特性位 + 低段 Datagram TAG | **P1 Datagram TAG 迁移至 `0x80`，保留 `0x07` 解码窗口** |
| 图文教程录制/AI 整理/四格式导出 | `domain/tutorial_guide.rs`、`infrastructure/tutorial_*`、`nndesk-ui/console/tutorial_studio.rs` | 无协议扩展 | 迁入 `ForkUiBridge` + `ForkConsoleState` 注册表 |
| 1:1 满窗清晰显示 & 可配置全屏退出快捷键 | `nndesk-ui/session/`、`console/settings_keyboard_tab.rs`、`infrastructure/crisp_virtual_display_fit` | 无协议扩展；本地 UI 偏好 | 收敛至 `ForkSettings` / `ui.fork` 双读兼容 |
| 原生 Win 组合键防输入法劫持 | `nndesk-desktop/src/win_key_hook.rs`、`win_key_hook_ll.rs` | 无协议扩展；复用标准键盘事件 | 保持独立模块 + 组合根单行 hook seam |
| 免 VPN CIDR 子网代理 | `domain/subnet_proxy.rs`、`nndesk-ui/session/port_forward_modal.rs` | 复用既有端口映射通道 | 收敛至 `fork/` 注册与侧边抽屉扩展 |
| BLAKE3 会话审计链 & 团队分组 RBAC UI | `infrastructure/security/session_audit.rs`、`console/settings_enterprise_cards.rs` | 服务端 `/api/v1/groups*`；本地 JSONL 链 | 迁入 `ForkUiBridge` 与 `server/src/ext/` |
| 隐身敲门/stealth | server stealth header、client 请求头 | HTTP header | server `ext/` 中间件 seam，不改 auth 核心 |
| Windows 无 SDK 真 Release 构建 & 安全回滚升级 | `tools/fxc-shim.c`、`tools/build-and-verify.ps1`、`tools/upgrade-nndesk-pro.ps1` | 无 | 外层工具仓统一维护；每次升 `gpui-pre` 必验 `fxc-shim` |

**编号预留：**

- Fork 特性位：**48~63**（当前已用 48~52；53 预留给 Fork Stream，54~63 未来分配）。
- Fork 控制流 Bi-Stream TAG：**`0x80..0xFF`**（`0x80` 为 Fork Control Stream；后续子流在 `fork_stream` 注册表登记）。
- Fork 数据报 Datagram TAG：**`0x80..0xFF`**（`0x80` 预留给游戏手柄迁移；`0x81..0xFF` 未来分配）。
- Fork HTTP：`/api/v1/fork/*`；数据库：`fork_*`。

---

## 附录 A：常用命令

```bash
# 1. 在 client/ 或 server/ 内查看本次上游同步范围
git fetch upstream --tags
git log --oneline main..upstream/main

# 2. 开始同步（以 client 为例；server 使用 pre-sync/server-vA.B.C）
git tag pre-sync/client-vX.Y.Z
git switch -c sync/upstream-vX.Y.Z main
git merge --no-ff upstream/main

# 3. 查看冲突/已解决文件
git status --short
git diff --name-only --diff-filter=U

# 4. 上游门禁（client/ 内）
cargo run -p xtask -- architecture
cargo xtask ci
cargo test --workspace --no-fail-fast

# 5. 完成同步并打配对标签
git switch main
git merge --no-ff sync/upstream-vX.Y.Z
git tag synced/client-vX.Y.Z

# 6. 回滚点
git switch -c hotfix/rollback-pre-sync pre-sync/client-vX.Y.Z
```

```powershell
# 7. 本地双仓全量验收与真 Release 打包（含 fxc-shim 着色器编译与 SHA256SUMS.txt）
powershell -ExecutionPolicy Bypass -File "tools\build-and-verify.ps1"
powershell -ExecutionPolicy Bypass -File "tools\build-and-verify.ps1" -Release
```

## 附录 B：新增功能提交模板

```text
fork(<scope>): <一句话功能>

- 协议/消息：无 / ForkStream msg_type=... / ForkDatagram 0x8x
- 特性位：无 / FEAT_FORK_xxx = 1 << 48
- seam：<seam id / 文件列表；无则写 none>
- 对端降级：<无能力时行为>
- 测试：<新增/更新的 tests 路径>
```

## 附录 C：上游同步验收清单

- [ ] 已分别核对 `client` 与 `server` 的 `git log main..upstream/main` 与 `git diff --stat`
- [ ] `pre-sync/client-vX.Y.Z` / `pre-sync/server-vA.B.C` 标签已建立，外层 `web/` 与 `tools/` 已备份
- [ ] 同步分支只含上游合并与最小适配，未夹带新功能
- [ ] 上游 `ControlMessage`/Bulk/Datagram 既有编号与 `postcard` 线缆结构体布局未变
- [ ] Fork 未占用 `< 48` 特性位与 `< 0x80` Datagram/Bi-Stream TAG
- [ ] 所有新增/修改上游文件均带 `[FORK-SEAM:*]` 且只含薄缝接线
- [ ] `cargo run -p xtask -- architecture` 与 `tools\build-and-verify.ps1` 全部通过
- [ ] 若上游升级了 `gpui-pre`，已通过 `tools\build-and-verify.ps1 -Release` 验证 `fxc-shim.c` 着色器编译
- [ ] Fork 契约测试、OOB 切流降级与无能力对端降级测试全部通过
- [ ] 工作区干净，已打 `synced/client-vX.Y.Z` / `synced/server-vA.B.C` 标签并更新 §13 兼容矩阵
