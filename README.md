<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/cover.png">
  <img width="100%" src="docs/showcase/cover.gif" alt="FullDesk 满血远控 · 暮色中的海湾两岸，两台电脑显示着同一个窗口，光标在城市上空连起两张书桌。">
</picture>

<h1 align="center"><img src="docs/showcase/fulldesk.svg" width="38" height="38" align="middle" alt=""> FullDesk · 满血远控</h1>

<p align="center">
  <strong>隔着一座城，也能指给你看。</strong><br>
  在对方的桌面上圈出「点这里」。演示一遍，留下一段会跟着鼠标放大的视频，或一份能转发的图文教程。<br>
  <sub>开源远程桌面 · Rust + GPUI · 端到端加密 · 可自托管</sub>
</p>

<p align="center">
  <a href="#第一次远程协助">快速上手</a> ·
  <a href="#封面丢了-512-块">纠错实验</a> ·
  <a href="docs/field-notes.md">开发手记</a> ·
  <a href="docs/showcase/touchpad.md">三步图解</a> ·
  <a href="#让-ai-做一次会前巡检">AI 巡检</a> ·
  <a href="#开发与验证">从源码构建</a> ·
  <a href="RELEASE_NOTES_FullDesk.md">v1.0.0 发布说明</a>
</p>

## Full 像素 · Full 链路 · Full 效率

| 使用场景 | FullDesk 怎么做 |
| --- | --- |
| **读代码** | 远端代码里，一个逗号也得看清。默认「1:1 满窗」会尝试让远端分辨率匹配本机窗口，逐像素显示文字，也给任务栏留出位置。 |
| **查卡顿** | 画面一顿，按 `Ctrl+Alt+H` 看帧率、延迟和丢包。传输协议控制中心可以比较链路状况，接收端还能用校验数据补回缺失的分片。 |
| **做教程** | 一段操作要教给十个人？录下第一遍，给截图加箭头、遮住隐私，导出图文手册。视频里哪一步该放大，录完也能改。 |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/showcase/console-dark.png">
  <img width="100%" src="docs/showcase/console-light.png" alt="FullDesk 快速连接窗口，顶端选择画质并粘贴分享口令，下方可以分享这台电脑，或连接同一局域网内的设计工作站和会议室 Mac。">
</picture>

<sub>Windows 原生窗口截图，设备和票据为示例。浅色图使用默认画质，深色图选中了高刷。</sub>

在「快速连接」里，读代码可以选 **办公 4:4:4**，优先保留彩色小字的边缘。玩游戏可以选 **高刷**，目标为 **144 FPS**，启用相对锁鼠并关闭剪贴板同步。粘贴口令和点击附近设备的「连接」都会使用当前选择。实际色度与帧率取决于两端硬件、编码器和网络。

> **开发手记 · 第 14 帧，猫抓到了光标**
>
> 凌晨 00:07:17，目标设成 90 fps，画面却停在 28。近九分钟后，有人切了一次编码器，帧率突然回升。我们顺着这个动作，找到了几帧早已离开解码队列、却还在被计数的画面。
>
> [用五格像素画看懂这次排查，也看看白板上那条多出来的线。](docs/field-notes.md)

<details>
<summary>展开看画质、传输和协作工具的技术细节</summary>

- **画质与操控**　两端硬件和编码器支持时，可以在「锐利 4:4:4」和「10-bit HDR」之间选择。Windows 端还支持 D3D11 CAS 锐化、多槽位虚拟屏、`Win` 组合键透传、`CapsLock` 同步和双击 `Esc` 退出全屏。
- **传输与诊断**　提供经典原生 QUIC、Full 企业级协议（FF 数据面）和 Fake-TCP 三种模式。切换时先建立候选链路，在视频关键帧边界交接。局域网直连可跳过前向纠错。深度链路体检需要相应的探测服务，支持 12 档包长与 4 路 ECMP 探测，纠错后的残余丢包率为估算值。
- **协作与运维**　桌面端集成白板、图文教程、AI 控屏、多机屏幕墙、双向文件传输、远程打印、端口映射和后台终端。外部 AI 客户端可以通过本地 MCP 网关调用 16 个工具。

</details>

## 封面丢了 512 块

远程协助时，等数据重传可能让画面停顿。FullDesk 的前向纠错模块（FEC）可以多发一些校验数据，让接收端自己补回缺块。我们拿页首的像素画做了一次离线实验。

| 收到 1,536 块，黑色是缺失部分 | 用校验片补回全部 512 块 |
| :---: | :---: |
| ![每组丢弃四块，海湾和字标出现黑色缺口](docs/showcase/missing.png) | ![FullDesk 纠错模块恢复后的画面](docs/showcase/cover.png) |

把静态封面切成 2,048 块，每 16 块生成 4 个校验片。每组都丢掉 4 个原始图块，保留全部校验片。恢复后逐一比对 **2,457,600 个 RGB 字节，差异为 0**。

<details>
<summary>自己跑一遍，再拿走一片校验数据</summary>

安装 Rust 1.98.1，在完整源码仓库的根目录运行以下命令。示例会直接读取本页两张 PNG，调用客户端的纠错模块，并逐字节核对结果。

```sh
cargo run --quiet --locked --manifest-path docs/showcase/repair/Cargo.toml
```

```text
复原 512 块，逐一比较 2457600 个 RGB 字节，差异 0。
再拿走一片校验数据，128 组都报告可用分片不足。
```

输入为 1280 × 640 的 RGB 图。每片是 20 × 20 个像素，共 1,200 字节。按行从左到右分成 128 组，在 `AdaptiveFecCodec` 中固定选择 Reed–Solomon GF(256)，校验数据量为原始数据量的 25%。

组号 `g` 和片号从 0 开始。每组丢弃 `(5g + k) mod 16` 对应的四片，`k` 依次取 `0、3、8、13`。作为对照，再从每组移除第一片校验数据，仅剩 15 片时，128 组均报告可用分片不足。

这组数字描述固定分组的离线编解码实验。实际远程会话还受丢包分布、码率和网络往返时间影响。[查看实验源码](docs/showcase/repair/src/main.rs)

</details>

## 「手机上，怎么点电脑的右键？」

点 Web 端右下角的 **✦**，选 **触控板**。手指在下方滑动，光标在上方移动。对准目标后，点 **右键**。这样，手指就不会挡住你想点的地方。

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/showcase/assets/step_003.png">
  <img width="100%" src="docs/showcase/touchpad.gif" alt="在 FullDesk 网页展开快捷工具，选中触控板，在虚线区域拖动光标，再点击右键。">
</picture>

<sub>Web 端「待连接」状态实拍，使用模拟光标重放操作。FullDesk 录屏模块渲染了 1.5 倍跟鼠镜头、点击波纹和光标。</sub>

**同一个问题，也能用三张图讲清楚。** 在 Windows 打开「图文教程 → 新建录制」，再去浏览器等本机应用里演示。录制器会把点击和常用快捷键整理成带编号的截图。你可以给截图打码、裁剪、加红框或箭头，导出 PNG、PDF、Word 或 Markdown。

我们把上面的操作截图和手写说明交给 FullDesk 教程模块，导出了两份样例。

[打开 Markdown 教程](docs/showcase/touchpad.md) · [查看可直接转发的 PNG 长图](docs/showcase/touchpad.png)

## 第一次远程协助

两台 Windows 电脑各自解压 `FullDesk-windows-x64.zip`，双击 **`FullDesk.exe`**。局域网内可以自动发现设备，跨网优先尝试 P2P 直连，直连失败可通过中继转发加密流量。

1. **对方发来口令。** 请对方在「快速连接」点「复制分享口令」，私下发给你。
2. **你连上对方的桌面。** 将整段口令粘进「快速连接」，FullDesk 会拆出设备票据和验证码。点「发起连接」。
3. **把按钮圈出来。** 获得完整控制权限后，打开「屏幕白板」，在对方屏幕上标出下一步。要留一份视频，打开跟鼠放大录屏，按 `Alt+Z` 手动切换特写。麦克风旁白和系统声可以混成一条 AAC 音轨。

录完发现某一步放大得太早？保留了全景原片，就能回到「图文教程 → 镜头放大时间轴」，调整那一段的倍率或取消放大，再导出 MP4。

<details>
<summary>Windows 压缩包里的五个程序分别做什么？</summary>

- `FullDesk.exe` — 桌面主程序（主控 + 被控 + 教程工作室 + AI 控屏，日常双击它即可）
- `FullDesk-host.exe` — 可选 Windows 系统服务被控端（支持开机自启、锁屏与 UAC 界面控制）
- `FullDesk-mcp.exe` — 本地 Safe AI MCP 网关（供外部 AI 客户端接入巡检或协作）
- `FullDesk-server.exe` — 可选完全自托管服务端（账号、设备簿、多线中继与 Web 端托管）
- `FullDesk-log-collector.exe` — 可选日志收集器，供开发者对照两端的诊断记录

Web 静态文件和本页演示素材分别在源码仓库的 `web/`、`docs/showcase/` 中。

</details>

## 从一台电脑到一间机房

| 你想做的事 | 在 FullDesk 里怎么做 |
| --- | --- |
| 保留远端原始分辨率，盯住某一块屏幕 | 切换到「1:1 原始」，开启「固定视口」。需要看别处时，用 `Alt` 加滚轮微调位置。 |
| 查清跨网卡顿的原因 | 在「传输协议控制中心」运行「一键深度链路体检」，根据结果调整传输模式，比较切换前后的实时指标。 |
| 开会前看一眼所有演示机 | 打开「多机屏幕墙」，用 2×2 或 3×3 网格查看已连接会话的缩略图。选一台进入观看、远控或终端。 |
| 看清编辑器里的彩色小字 | 在「控制中心」尝试「锐利 4:4:4」或「画面锐化 (CAS)」。可用选项取决于硬件和编码器。 |
| 把文件送到远端 | 把文件或文件夹拖到远控画布。大文件传输中断后，可在双栏文件传输工具里续传。 |
| 让 AI 边干活边出操作手册 | 配好模型后按 `Ctrl+K` 唤出 AI 控屏助手，勾选「边做边录图文 + 跟鼠 MP4 教程」。可以先演练，执行时双击 `Esc` 急停。 |
| 用自己的服务器管理设备 | `FullDesk-server.exe` 提供账号、设备簿和中继服务。托管 `web/` 后，点「快速连接 → 一次性协助链接」可生成 10 分钟有效、用一次即失效的链接。 |

## 让 AI 做一次会前巡检

> 看看两台演示机现在各自开着哪个窗口。每台截一张图，把设备名、窗口标题和截图排进同一份 PDF。

在 Windows 桌面端连好两台设备，将 `FullDesk-mcp.exe` 放在 `FullDesk.exe` 旁边。点底栏的 **复制 MCP 配置**，粘贴到支持 MCP `stdio` 的 AI 客户端。保留 **只读观察** 权限，就可以在已有会话上试这条指令。

<details>
<summary>展开看巡检调用了哪些工具，以及谁能操作鼠标</summary>

1. `remote_list_devices` 列出设备，选出两台已连接的演示机。
2. 对每台调用 `remote_inspect_ui_tree` 读取前台窗口信息，调用 `remote_save_screenshot` 保存截图。
3. 将返回的图片路径填入 `items[].screenshot_path`，调用 `remote_generate_inspection_report`，指定 `format` 为 `pdf`。

键鼠操作需要人工授予「全控协助」。调用 `remote_input_click` 时，要带上 `remote_capture_snapshot` 返回的 `snapshot_token`。如果窗口变化使画面指纹偏差超出阈值，网关会返回 `FRAME_STALE`，要求重新看图。你可以随时在底栏点「暂停 AI」收回键鼠控制权，再决定何时恢复。

</details>

## 灵感工坊 · 手机原生 APK · 一键自托管

- **会话「灵感工坊」舞台特效**：按 `Ctrl+Alt+K` 唤出 Raycast 风格全局指令面板（支持中英文/拼音模糊检索 28 项操作）；支持 `Ctrl+Alt+S` 光学取景聚光灯、`Ctrl+Alt+L` 霓虹激光笔、点击波纹、隐私脱敏按键提示、5 档视觉护眼滤镜、专注/演示倒计时胶囊、像素取景放大镜及 `Ctrl+Alt+J` 智能宏与实时 16 步录制回放。
- **原生 Android APK + 免安装 PWA**：`mobile-ffi/` 复用桌面端同一套 Rust 四平面 QUIC 协议栈，`apps/android/` 提供 Jetpack Compose + `MediaCodec` 零拷贝硬解 `SurfaceView`、8 向多点触控 WASD 虚拟摇杆与可拖拽自定义游戏按键；iOS 与免安装场景可直接访问服务端 `/web/` 添加到主屏幕使用 PWA 触控版。
- **Sub2API 风格一键自托管与热升级**：`deploy/` 提供 Linux 一键安装/热升级脚本（SHA-256 校验、原子替换、健康检查与自动回滚）、多阶段 `Dockerfile`、`docker-compose.yml` 与自动 HTTPS `Caddyfile.example`：

```sh
# Linux 服务器一键安装或热升级 FullDesk 自托管服务端（含内置 Iroh 中继 + /web/ PWA + /api/v1/update/check）
curl -fsSL https://raw.githubusercontent.com/panpasixiongying/FullDesk/main/deploy/install.sh | sudo bash
```

## 开发与验证

仓库包含 Rust + GPUI 客户端 `client/`、自托管服务端 `server/`、移动端原生核心 `mobile-ffi/`、Android 应用 `apps/android/`、一键部署套件 `deploy/` 和浏览器端 `web/`。`VERSIONS.lock` 记录上游基线。想从一个具体问题读起，可以先看[开发手记里的五帧回归用例](docs/field-notes.md)。

**先试试 Web 界面。** 在仓库根目录运行下面的命令，用浏览器打开 [本机演示页](http://127.0.0.1:8080/)，即可复现上面的触控板操作。静态预览可以移动虚拟光标，连接远端需要配套服务端和被控端。

```sh
python -m http.server 8080 --bind 127.0.0.1 --directory web
```

<details>
<summary>用 Windows 构建产物查看 MCP 工具清单</summary>

在包含 `FullDesk-mcp.exe` 的目录中打开 PowerShell，执行以下命令。当前版本通过 `tools/list` 返回 16 个工具。

```powershell
'{"jsonrpc":"2.0","id":1,"method":"tools/list"}' |
  .\FullDesk-mcp.exe | ConvertFrom-Json | ForEach-Object { $_.result.tools.name }
```

</details>

<details>
<summary>从源码构建 Windows 版本</summary>

Windows CI 使用 Rust 1.98.1、MSVC 和 Windows SDK。确保 `GPUI_FXC_PATH` 指向 SDK 中的 x64 `fxc.exe`，从仓库根目录打开 PowerShell。

```powershell
Push-Location client
cargo run --locked -p xtask -- architecture
cargo build --release --locked -p nndesk-desktop -p nndesk-host -p nndesk-mcp
Pop-Location

Push-Location server
cargo build --release --locked
Pop-Location
```

默认构建目录为 `client/target/release/` 和 `server/target/release/`。完整测试清单、Windows 打包步骤和 Linux 构建参数见 `.github/workflows/release.yml`。

</details>

## 上游与许可

**FullDesk** 基于 kongweiguang 的开源项目 **nnDesk** 客户端与服务端深度演进开发，严格沿用 **`GPL-3.0-or-later`** 开源许可协议，保留上游 `LICENSE` 与 `@author kongweiguang` 署名。

[nnDesk](https://github.com/kongweiguang/nndesk) · [nnDesk Server](https://github.com/kongweiguang/nndesk-server) · [第三方开源归属声明](THIRD_PARTY.md) · [GNU GPL v3](https://www.gnu.org/licenses/gpl-3.0.html)
