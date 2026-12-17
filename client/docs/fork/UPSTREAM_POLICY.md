<!-- @author kongweiguang -->

# nnDesk Fork 上游同步强制准则

本文件是整个 Fork 开发与合并的日常入口；完整方案见外层仓库的
`nndesk-pro/UPSTREAM_COMPAT_DEVELOPMENT_PLAN.md`，当前配对基线见外层
`nndesk-pro/VERSIONS.lock`。与本文件规则冲突的临时做法一律不做。

## 硬性规则

0. **Red Hat ↔ CentOS 基本准则（最高优先级）**：
   - 将上游 `kongweiguang/nndesk` / `nndesk-server` 视为 Red Hat，本分支 `nndesk-pro` 视为 CentOS；上游漏洞/稳定性/P2P 修复均按 PR 拉取到本地合并。
   - 合并前必须先用 `git merge-tree --write-tree` 做零破坏冲突预演：**无冲突直接拉下合并并跑通门禁；一旦存在冲突，必须先向项目负责人列出冲突清单与双方改动说明，待确认保留策略后再执行合并**，严禁擅自丢弃本地增强或忽略上游安全修复。
1. **上游只读**：官方仓库只作为 `upstream` 远端拉取；不在上游分支提交，不把
   功能改动夹带进上游同步提交。功能改动只进入 `main` 或短期 `feat/*` 分支。
2. **同步分支固定流程**：同步前工作区必须干净并打 `pre-sync/*` 标签；用
   `sync/upstream-vX.Y.Z` 分支合并 `upstream/main`，只解决整合与最小适配；
   门禁通过后回合并 `main` 并打配对 `synced/*` 标签。
3. **协议保留区**：
   - 不新增/重排 `ControlMessage`、`BulkFrame`、`DatagramPacket` 变体；
   - 不向任何进入 `postcard` 线缆的结构体增删字段；
   - 新协议能力走 `Fork Stream (0x80)`、Datagram TAG `0x80..0xFF`；
   - Fork 特性位只用 `48..63`；`FEAT_FORK_STREAM` 固定为 `1 << 53`，已接入
     transport 与宿主/主控循环并加入 `KNOWN_FEATURE_BITS`；新业务消息使用
     `ForkMessage` 与 `FORK_STREAM_FLAG_*`，无能力对端由
     `ForkMessage::frame_for_peer` 降级旧 `ControlMessage`。
4. **薄缝接线**：上游热点文件只允许登记过的 seam 代码，并用
   `[FORK-SEAM:<id>]` 标记；功能实现在 `fork/` 模块或既有扩展 crate 中。
   默认不新增第 13+ 个 workspace crate。
5. **存量兼容**：旧的 `ControlMessage` 变体 70~76 与手柄 Datagram TAG
   `0x07` 只保留 legacy 解码直到迁移完成；旧特性位 10~14 已不再使用，旧
   Fork 对端需要同步升级。
6. **官方客户端兼容**：服务端扩展接口默认兼容未声明 Fork 能力的官方
   Web/Mobile 客户端；需要收紧时使用显式配置开关（如
   `--require-assist-signal-tokens`），不默认破坏旧客户端。
7. **门禁**：每次同步或功能合入前通过 `cargo run -p xtask -- architecture`、
   `cargo run -p xtask -- fork-audit`、`cargo xtask ci`（fmt/clippy/test）；
   协议线缆布局由 `crates/protocol/tests/upstream_wire_snapshot.rs` 与
   `fork_stream_contract.rs` 锁定；外层资产同步通过
   `tools/build-and-verify.ps1` 验证；上游测试除协议保留区导致的最小常量
   适配外保持原样。
8. **并行约束**：同一时间只允许一个任务修改登记 seam、`Cargo.toml`、
   `Cargo.lock` 与 `xtask/src/architecture.rs`；禁止在同一 `CARGO_TARGET_DIR`
   下并发执行 client 与 server 构建。

## 编号速查

- Fork 特性位：`48..=63`（当前 48 白板、49 打印、50 缩略图、51 手柄、52 UI 树；
  53 为 Fork Stream，已宣告）
- Fork Bi-Stream TAG：`0x80..=0xFF`（`0x80` 为 Fork Control Stream；帧内
  `message_type` 当前为白板/打印/缩略图/UI 树 `0x0001..0x0007`；帧头 flag bit0
  表示可安全重放，仅给带幂等业务标识的消息置位）
- Fork Datagram TAG：`0x80..=0xFF`（`0x80` 为游戏手柄，旧 `0x07` 保留解码）
- Fork HTTP：`/api/v1/fork/*`；Fork 表：`fork_*`，由 `server/src/ext/schema.rs`
  幂等建表
