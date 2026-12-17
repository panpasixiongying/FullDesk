# FullDesk 第三方开源组件与上游归属声明（THIRD-PARTY NOTICES）

**FullDesk（满血远控）** 遵循 **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)** 开源许可协议发布。

## 1. 上游基线归属

FullDesk 客户端与自托管服务端基于开源项目 **nnDesk** 与 **nndesk-server** 深度二开演进，严格保留原始版权声明、许可证文本及上游源码修订可追溯性：

| 项目 | 仓库 | 许可协议 | 说明 |
| :--- | :--- | :--- | :--- |
| **nnDesk** | `https://github.com/kongweiguang/nndesk` | GPL-3.0-or-later | 客户端架构、协议、跨平台硬件编解码与 GPUI 界面基线（当前同步至 `v0.1.28`） |
| **nndesk-server** | `https://github.com/kongweiguang/nndesk-server` | GPL-3.0-or-later | 自托管账号、设备目录与内置 Iroh Relay 服务端基线（当前同步至 `v0.1.6`） |

## 2. 核心开源依赖组件

| 组件 | 许可协议 | 用途 |
| :--- | :--- | :--- |
| **iroh / iroh-relay / noq** | MIT / Apache-2.0 | QUIC P2P 端到端加密传输、NAT 打洞与中继回退 |
| **GPUI (`gpui-kit`)** | Apache-2.0 / GPL-3.0 | GPU 加速原生桌面界面框架 |
| **Tokio / Axum / Hyper / Reqwest** | MIT | 异步运行时与自托管 HTTP/WebSocket API |
| **Rustls / Ring / Ed25519-Dalek / Argon2 / Blake3** | Apache-2.0 / MIT / ISC | TLS 1.3、更新包签名校验、口令派生与完整性哈希 |
| **OpenH264 (Cisco)** | BSD-2-Clause | 跨平台 H.264 软编解码兜底 |
| **Opus / CPAL** | BSD-3-Clause / Apache-2.0 | 超低延迟音频采集与压缩传输 |
| **rusqlite (SQLite)** | MIT / Public Domain | 服务端账号、设备目录、审计事件与离线配置持久化 |
| **portable-pty / alacritty_terminal** | MIT / Apache-2.0 | 跨平台远程持久化终端（免 SSH） |
| **mdns-sd** | MIT / Apache-2.0 | 局域网邻居设备零配置发现 |
| **Jetpack Compose / AndroidX** | Apache-2.0 | FullDesk Android 原生客户端 UI 与 MediaCodec 硬件解码界面 |

## 3. 可选运行时动态加载的系统/外设组件（不静态打包闭源二进制）

以下组件均按需在用户本机运行时通过受限安全目录动态探测，FullDesk 发行包**不包含**其闭源二进制文件：

| 组件 | 加载方式 | 说明 |
| :--- | :--- | :--- |
| **NVIDIA NVENC (`nvEncodeAPI64.dll`)** | `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` | NVIDIA 官方显卡驱动随附硬件编码接口 |
| **Npcap (`System32\Npcap\wpcap.dll`)** | `LoadLibraryExW` 安全路径探测 | 可选用户态 FakeTCP L2 抓包传输后端 |
| **ViGEmBus (`ViGEmClient.dll`)** | `LoadLibraryExW` 应用/系统目录探测 | 可选远程 Xbox 360 虚拟手柄映射驱动 |
| **MttVDD / Virtual Display Driver** | 独立可选安装驱动 | 可选无显示器虚拟屏扩展 |

完整的许可证正文请参阅根目录 [LICENSE](./LICENSE)。
