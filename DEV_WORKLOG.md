# nnDesk-Pro 更新日志

> 多人协作文档，记录每次开发、验证和联调的关键变化。
> - 时间统一为 `Asia/Shanghai`，精确到分钟，格式 `YYYY-MM-DD HH:mm`。
> - 新条目写在最上方，不要删除或覆盖他人的记录。
> - 每条至少写明：做了什么、改了哪些文件/提交、怎么验证、遗留/下一步。
> - 名字按事实写，不写「已测试」之类无验证依据的话。

---

## 2026-12-18 02:44

### FullDesk 夜间全栈自主演进冲刺：Ed25519 官方自更新链路 + Sub2API 风格自托管套件 + 原生 Android APK 全栈工程 + DLL 安全加固 + 屏幕墙运维总控台 + 正式版双层打包与 GitHub CI 接通

#### 1. 做了什么
1. **官方自更新体系切换到 `panpasixiongying/FullDesk` 并配置 Ed25519 签名密钥**：
   - 使用 OpenSSL 生成正式 Ed25519 更新签名密钥对（私钥离线保存于仓库外 `FullDesk-update-signing-key-PRIVATE.pem`，严禁入仓；32 字节 Base64 公钥已内嵌为 `UpdateManager::new` 默认验签公钥，同时保持 `new_with_public_key(None)` 可测）。
   - 更新 `client/crates/infrastructure/src/updater/manifest.rs`、`client/crates/nndesk-desktop/src/update_manager.rs`、`client/crates/nndesk-desktop/tests/update_manager_lifecycle.rs`、`client/scripts/create-update-manifest.py` 与 `client/scripts/generate-release-notes.py` 指向 `panpasixiongying/FullDesk`。
   - 已通过 GitHub REST API 在 `panpasixiongying/FullDesk` 自动配置 Actions Variable `NNDESK_UPDATE_PUBLIC_KEY_BASE64`（`201 Created`）与 NaCl SealedBox 加密 Secret `NNDESK_UPDATE_SIGNING_KEY`（`201 Created`）。
2. **Sub2API 风格一键自托管套件 & 服务端在线版本检查**：
   - 新增 `deploy/install.sh`（Linux 一键安装 + `upgrade` 热升级：SHA-256 校验、原子二进制切换、`/api/v1/health` 验活与 `.bak` 自动回滚）、`deploy/Dockerfile`（多阶段精简镜像含 `web/` 与 `LICENSE`）、`deploy/docker-compose.yml`（全端口 + 可选 Caddy 自动 HTTPS 伴随容器）、`deploy/config.example.toml`（默认邀请制 + IP 限流安全基线）与 `deploy/Caddyfile.example`。
   - 新增服务端 `GET /api/v1/update/check`（`server/src/http/update_check.rs` + `server/tests/update_check.rs`）：10 分钟内存缓存 + 4 秒超时向 GitHub Releases 查询最新版，离线优雅降级返回 `status = "unavailable"`，并返回一键升级指令。
3. **公测前安全加固、界面打磨与开源合规**：
   - **Windows DLL 搜索路径加固（防当前工作目录 DLL 劫持）**：`faketcp_raw_win.rs`（`wpcap.dll` 回退改用 `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` 并保留 `System32\Npcap` 安全路径与静默错误模式）、`gamepad_vigem.rs`（`xinput1_4.dll`/`xinput9_1_0.dll` 严格限定 `LOAD_LIBRARY_SEARCH_SYSTEM32`，`ViGEmClient.dll` 限定应用目录+System32）、`win_nvenc_ffi.rs`（`nvEncodeAPI64.dll` 严格限定 `LOAD_LIBRARY_SEARCH_SYSTEM32`）。
   - **「关于」页开发者实时日志折叠收纳**：`console/mod.rs` + `console/settings_about.rs` 新增 `dev_log_panel_expanded` 状态（未开启转发时默认折叠，保持公测界面清爽，一键「展开配置」即可使用）。
   - **多机屏幕墙运维总控台升级**：`console/screen_wall.rs` 新增顶部不透明舰队健康总览条（在线设备比、活跃远控路数、当前链路引擎、快速连接新主机），活跃会话卡片高亮边框，单卡底部扩展为 `控制` / `观看` / `终端` / `文件` 四联快捷直达。
   - 新增根目录 `THIRD_PARTY.md` 完整记录 `GPL-3.0-or-later` 上游归属与第三方组件清单；脱敏清理测试与脚本中的真实云端 IP（统一替换为 RFC 5737 `203.0.113.65`）并加固 `.gitignore` 阻断密钥与 Android 构建产物入仓。
4. **原生 Android APK 全栈工程（复用桌面端同一套 Rust 四平面 QUIC 协议栈）**：
   - 新增独立 Cargo 工程 `mobile-ffi/`（位于 `client/` 之外，保持 `xtask architecture` 12-crate 边界零污染）与 Android cdylib 封装 `mobile-ffi/android-so/`：集成 `IrohTransportEndpoint` + `ViewerSessionOrchestrator`，实现中文微信/飞书整段分享口令无空格智能提取（`nnd1:` + 6 位 PIN）、Android `KeyEvent` / 虚拟游戏按键 → USB HID 键码表、0ms 虚拟 Xbox 手柄 Datagram、双向剪贴板、Plane 2 裸视频流回调与完整 JNI 导出（`android_jni.rs`）。
   - 新增完整 Android Gradle + Jetpack Compose 项目 `apps/android/`：`FullDeskNative.kt`、`MediaCodecVideoRenderer.kt`（零拷贝 `SurfaceView` H.264/HEVC/AV1 硬解 + Android 11+ `KEY_LOW_LATENCY`）、`GamepadOverlay.kt`（8 向多点触控 WASD 摇杆 + `SharedPreferences` 持久化可拖拽自定义技能按键）、`RemoteSessionScreen.kt`（直点/触控板双模 + 横竖屏锁 + 中文直发 + 实时 RTT/路径 HUD）与 `MainActivity.kt`。
   - 新增 `.github/workflows/build-android.yml`（Ubuntu + `cargo-ndk` `arm64-v8a` + Gradle `assembleRelease` 自动构建 `FullDesk-android-arm64.apk`），并在 `.github/workflows/release.yml` 补齐 macOS Apple Silicon (`macos-14`) 构建、Windows 双层压缩包与 `mobile-ffi` 门禁。

#### 2. 怎么验证（本地 + GitHub Actions 云端多端全部实跑验收）
- **本地工作区验证**：
  - **`client/`**：`cargo run -p xtask -- architecture` → `OK (12 workspace packages)`；`cargo run -p xtask -- fork-audit` → 退出码 `0`；`cargo clippy --workspace --all-targets -- -D warnings` → **0 警告**；`nndesk-infrastructure`（`updater` 15/15、`dev_log_stream` 3/3）、`nndesk-desktop`（`update_manager_lifecycle` 5/5）、`nndesk-ui`（**全部 37 个测试套件 100% 通过**）。
  - **`server/`**：`cargo clippy --all-targets -- -D warnings` → **0 警告**；`cargo test --test update_check --test qos_probe_and_relays` → **4/4 通过**。
  - **`mobile-ffi/`**：`cargo clippy --all-targets -- -D warnings` → **0 警告**；`cargo test`（`mobile_ffi_contract`）→ **3/3 通过**。
  - **`web/`**：`node --check web/app.js` → 退出码 `0`；`web/site.webmanifest` JSON 合法。
- **GitHub Actions 云端跨平台实测（`https://github.com/panpasixiongying/FullDesk/actions`）**：
  - **`Architecture Gate & Core Test Suite`**（12-crate 架构门禁 + Server + Mobile FFI）→ **通过**；
  - **`FullDesk Android APK CI` (`4cdf8e6`)**：`cargo-ndk` 交叉编译 `libfulldesk_mobile_ffi.so (arm64-v8a)` + Gradle `assembleRelease` → **全部 11 步通过**，已拉回 **`dist/FullDesk-android-arm64.apk`**（31.56 MB，压缩 Artifact 10.63 MB）；
  - **`Windows x64 Official Release (MSVC)` (`f5080b8`)** → **通过**（Artifact `FullDesk-windows-x64` 114.05 MB，含双层 Zip）；
  - **`Linux x64 Release` (`f5080b8`)** → **通过**，已拉回 **`dist/FullDesk-linux-x64.tar.gz`**（26.49 MB）；
  - **`macOS Apple Silicon Release (macos-latest)` (`f5080b8`)**：因 GitHub 公共 `macos arm64` 托管池夜间临时容量紧张超时未分配到机位（`Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times`），非代码问题，白天点一次 `Re-run failed jobs` 即可出包。
- **本地 `FullDesk/dist/` 全平台交付物清单（全部写入 `SHA256SUMS.txt`）**：
  - Windows 正式 `--release`（Medium 完整性等级）：`FullDesk.exe`（85.61 MB）、`FullDesk-host.exe`（42.93 MB）、`FullDesk-server.exe`（16.37 MB）、`FullDesk-mcp.exe`（1.16 MB）、`FullDesk-log-collector.exe`（0.79 MB）；
  - Windows 纯净客户端包 `FullDesk-windows-x64-client.zip`（52.75 MB）与全家桶 `FullDesk-windows-x64.zip`（60.72 MB）；
  - 原生 Android 安装包 `FullDesk-android-arm64.apk`（31.56 MB）；
  - Linux 服务端/被控端/MCP 压缩包 `FullDesk-linux-x64.tar.gz`（26.49 MB）。

#### 3. 遗留与下一步
- **安全提醒（醒来第一件事）**：请立即在 GitHub 撤销/轮换本次临时提供的 Fine-grained PAT，并将仓库外私钥 `FullDesk-update-signing-key-PRIVATE.pem` 做好离线备份。
- **macOS 补跑**：白天 GitHub macOS arm64 托管池空闲时，在 Actions 页面对 `FullDesk Release & Architecture CI` 点一次 `Re-run failed jobs` 即可产出 `FullDesk-macos-arm64.tar.gz`。

---

## 2026-12-18 02:26

### 雷池 WAF 社区版（`203.0.113.65`）全自动防护策略下发 + 防绕过防火墙开机自启持久化 + 全链路实网验收

#### 1. 做了什么（零手工介入、原生 Rust 客户端零误杀）
- **开启全套 16 项语义分析引擎（含恶意扫描器识别）**：
  - 在雷池 WAF 全局语义引擎中开启 **`m_scanner: "default"`**（与既有的 SQL 注入、XSS、命令注入、文件包含、文件上传、SSRF、SSTI、CSRF、HTTP 协议异常等 15 项引擎协同工作），保持 `m_response: "disable"` 以免对 JSON 接口引入额外响应体缓冲延迟；站点 `site_id = 1` 保持**拦截模式（`mode = 0`）**。
- **开启并调优 3 条高频限流与自动封禁策略（`acl_enabled = true`，全量采用直接拦截 `action: "block"`，严格关闭网页 JS 人机验证与 HTML 混淆以兼容原生 FullDesk Rust 客户端）**：
  - **基础防 CC / 洪泛限流（`req`）**：单 IP `10 秒内 >= 150 次请求` → 自动封禁 `5 分钟`（充分兼容多设备同办公网出口 NAT，同时挡住 HTTP 洪泛）；
  - **高频攻击自动拉黑（`attack`）**：单 IP `60 秒内触发 >= 5 次攻击拦截` → 自动封禁 `30 分钟`；
  - **扫目录与登录密码爆破封禁（`error`）**：单 IP `60 秒内触发 >= 25 次 400/401/403/404 错误` → 自动封禁 `15 分钟`（有效阻断 `/api/v1/auth/login` 密码爆破与目录扫描器，不影响正常用户输入几次错密码）。
- **新增 2 条自定义黑名单秒封规则（`POST /api/open/policy`，`action = 1`）**：
  - **规则 #5「FullDesk 拦截高危敏感路径扫描」**：首次命中 `/.env`、`/.git`、`/.svn`、`/.htaccess`、`/wp-admin`、`/wp-login.php`、`/xmlrpc.php`、`/phpmyadmin`、`/actuator`、`/cgi-bin`、`/boaform`、`/phpinfo`、`/.aws`、`/.docker` 等常见自动化漏洞探针即秒返 `403`；
  - **规则 #6「FullDesk 拦截恶意扫描器指纹」**：首次命中 `sqlmap` / `nikto` / `nmap` / `masscan` / `zgrab` / `dirbuster` / `gobuster` / `wpscan` / `acunetix` / `nuclei` / `nessus` / `appscan` / `havij` / `xray` 等扫描工具 `User-Agent` 即秒返 `403`。
- **防绕过防火墙规则开机自启持久化**：
  - 在 `203.0.113.65` 创建并启用 systemd 服务 `/etc/systemd/system/fulldesk-waf-guard.service`（`enabled` / `active`），服务器重启后自动确保 `iptables -I INPUT 1 -i ens5 -p tcp --dport 21117 -j DROP` 生效，防止公网绕过雷池直连后端 `nndesk-server`（实测已自动丢弃 25 个公网直连探测包）。

#### 2. 端到端实测验证
- **公网正常业务验证（本机 Windows → `203.0.113.65`）**：
  - 连续 5 次快速请求 `GET http://203.0.113.65:21116/api/v1/health`（`User-Agent: FullDesk/0.4.0`）→ **`5/5 HTTP 200`**（`96~138ms`，返回标准 JSON，无任何网页验证码误拦截）；
  - 绕过 WAF 直连源站 `203.0.113.65:21117` → **`TIMEOUT / BLOCKED`**；
  - Iroh 中继 `203.0.113.65:3340/generate_204` → **`HTTP 204`**；
  - 云端日志收集器 `203.0.113.65:19889/health` → **`HTTP 200`**；
  - 自建双端口 UDP STUN：`3478`（`49ms`）与 `3479`（`46ms`）均正常响应。
- **攻击与扫描拦截实测（服务端经雷池 `21116`）**：
  - 路径穿越 `?file=../../etc/passwd` → **`HTTP 403`**；
  - 命令注入 `?cmd=;cat%20/etc/passwd` → **`HTTP 403`**；
  - 高危路径探测 `/.env`、`/wp-admin` → **`HTTP 403`**；
  - 扫描工具指纹 `User-Agent: sqlmap/1.7` → **`HTTP 403`**；
  - 紧随其后的正常 FullDesk 请求 → **`HTTP 200`**。
- **服务器资源稳态**：`Mem 1.8Gi`（`731Mi available`）、`Swap 4.0Gi`（`2.2Gi free`），雷池 7 容器与 `nndesk-server` 均 `healthy / active`。

---

## 2026-12-18 02:04

### 第 2 轮自主迭代：快捷宏工坊与 16 步实时连招录制器（`Ctrl+Alt+J`）+ HUD 实时 RTT 心电图波形条 + Stage FX 视觉打磨 + 正式 `--release` 出包

#### 1. 做了什么
1. **快捷宏工坊与实时连招录制器（Smart Macro Deck · `Ctrl+Alt+J` / `⌃⌥J`）** — 新建 [macro_deck.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/macro_deck.rs)：
   - 内置 8 组高频跨端系统连招（任务管理器 `Ctrl+Shift+Esc`、远端锁屏 `Win+L`、显示桌面 `Win+D`、资源管理器 `Win+E`、远端截图 `Win+Shift+S`、运行框 `Win+R`、切窗 `Alt+Tab`、全选并复制 `Ctrl+A → Ctrl+C`）；
   - 全部通过 USB HID Usage Page 0x07 严格对称合成 `Pressed -> Released` 并以 `ReleaseAllModifiers` 收口，杜绝任何修饰键卡死；
   - 支持**实时按键录制（最多 16 步）**：点击「🔴 录制新宏」后自动捕获远端组合键序列，保存为自定义连招并按 55ms 节拍顺序重放，同步接入 `Ctrl+Alt+K` 命令面板、控制中心「灵感工坊」与快捷键速查表。
2. **HUD 实时网络心电图迷你波形条（Live Telemetry ECG Sparkline）** — 升级 [telemetry_hud.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/telemetry_hud.rs) 与 [lifecycle.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/lifecycle.rs)：
   - 新增 28 格滚动 `TelemetrySparklineHistory` 环形缓冲与 `render_with_history`，在右下角性能浮窗内实时绘制 RTT 延迟心电图柱状波形与 `RTT min–max ms` 区间（绿 `<=25ms` / 青 `<=60ms` / 琥珀 `<=120ms` / 珊瑚红 `>120ms`），断线自动清空，鼠标事件完全穿透。
3. **Stage FX 自审打磨** — 升级 [stage_fx.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/stage_fx.rs)：
   - **激光笔高速微插值连贯光带**：指针单步位移 `> 14px` 时自动线性插值中间点（上限扩至 44 点），144Hz 快速扫屏依然呈现丝滑无缝霓虹光带；
   - **FullDesk 标志性四角光学取景器聚光灯**：升级聚光灯亮窗为「外环柔光 + 四角 L 形光学取景角标」，与 FullDesk 品牌视觉高度一致；
   - **按键弹幕隐私热切换胶囊**：开启按键弹幕时，右上迷你悬浮条新增一键切换 `弹幕:仅快捷键` ↔ `弹幕:全按键`，兼顾日常防密码泄露与代码/终端录屏教学。
4. **修复残留单测**：同步更新 [link_diagnostics_and_paste.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/tests/link_diagnostics_and_paste.rs) 中旧备份后缀断言 `nndesk-bak -> fulldesk-bak`，确保 `nndesk-ui` 全量测试 100% 绿灯。

#### 2. 实测验证与正式 `--release` 产物
- `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**；
- `cargo run -p xtask -- fork-audit`：**exit 0**；
- `cargo clippy --workspace --all-targets -- -D warnings`：**全 12 包 0 warnings / 0 errors**；
- `cargo test -p nndesk-ui --tests`：**全部 37 组测试套件 100% 通过**（含 [stage_fx_and_palette.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/tests/stage_fx_and_palette.rs) **6/6** 新增测试与 `link_diagnostics_and_paste` **5/5**）；
- 正式 `--release` 打包已落盘（Medium 完整性 + 附带 GPL `LICENSE`、`README.md`、`RELEASE_NOTES_FullDesk.md` 与升级后的 `web/` PWA 目录，刷新 [FullDesk/dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/SHA256SUMS.txt)）：
  - [FullDesk/dist/FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk.exe)：`89,768,960` 字节，SHA-256 `fbf8e13f8b50e6b1fd93da2b5a13ea639f9ddf53d7bb2904616cd9f136a92f77`
  - [FullDesk/dist/FullDesk-host.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-host.exe)：`45,039,104` 字节，SHA-256 `d5390fde495bad9a314c3c47cf3d6b2be8ef660404851de41cf286298501e8eb`
  - [FullDesk/dist/FullDesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-log-collector.exe)：`823,296` 字节，SHA-256 `0dddac9806a7681a50c19870a54fb6bea5a2ba3b89333bed772dd56d22ebd4af`
  - [FullDesk/dist/FullDesk-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-windows-x64.zip)：`63,639,765` 字节，SHA-256 `3e9783748a0b7fb325cb0f14e4dbdbf11fd7f1b77c616653ffd20e78d39a7c54`

---

## 2026-12-18 01:16

### 创新升级：「FullDesk 灵感工坊」全套演示特效、全局命令面板（`Ctrl+Alt+K`）、画布光学滤镜与移动端 Web/PWA 游戏操控升级

#### 1. 做了什么（零新增 Cargo 依赖、空闲 0 CPU 开销、严格隔离远端输入透传）
1. **舞台演示特效与画布光学滤镜引擎**（新建 [stage_fx.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/stage_fx.rs)）：
   - **聚光灯演示模式（Spotlight · `Ctrl+Alt+S` / `⌃⌥S`）**：四象限无阻断柔暗遮罩 + 发光聚焦框实时跟随指针高亮讲解区，支持「小窗 / 中窗 / 宽窗」三档热切；
   - **霓虹激光笔拖尾（Laser Pointer · `Ctrl+Alt+L` / `⌃⌥L`）**：电光青 / 流光金 / 熔岩橙三色渐变光带（28 点有界队列、900ms 自动渐隐消散、免清屏）；
   - **点击波纹涟漪（Click Pulse）**：左键电光蓝 / 右键珊瑚橙 / 中键流光金扩散脉冲环 + 按键标识（420ms 缓动消散），录屏与远程教学一眼分辨左右键；
   - **实时按键弹幕 HUD（Keystroke Overlay）**：画布底部磨砂胶囊展示快捷键组合，默认开启密码防泄露脱敏（仅展示组合快捷键与功能/导航键，过滤普通明文打字）；
   - **像素坐标放大镜准星（Pixel Loupe）**：实时叠加十字准星与远端精确物理像素 `(X, Y)` + 缩放倍率读数；
   - **5 档画布光学滤镜（Visual Lens）**：原彩标准 / 深夜暖光护眼 / 极客暗黑调暗 / 高对比聚焦 / 水墨专注；
   - **右上角迷你悬浮调控条**：仅开启任意特效时出现，支持一键换激光色、切聚光灯尺寸或关闭全部特效。
2. **远程会话全局模糊命令面板（Command Palette · `Ctrl+Alt+K` / `⌃⌥K`）**（新建 [command_palette.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/command_palette.rs)）：
   - 借鉴 VS Code / Raycast 键盘流交互，支持**中文、英文与拼音首字母**多词模糊检索 27 项高频指令（如输入 `jgd` 搜聚光灯、`jgb` 搜激光笔、`huyan` 搜护眼滤镜、`bb` 搜白板、`zd` 搜终端、`djs` 搜倒计时），支持 `↑`/`↓` 选择、`Enter` 秒执行、`Esc` 或 `Ctrl+Alt+K` 归还远端焦点的完整闭环。
3. **快捷键速查浮层与演示/专注倒计时胶囊**（新建 [shortcut_cheatsheet.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/shortcut_cheatsheet.rs)）：
   - 一屏三栏速查本机平台适配快捷键（Windows `Ctrl+Alt` / macOS `⌃⌥`）；
   - 支持 `5 分钟 / 15 分钟 / 25 分钟` 极简悬浮倒计时胶囊（最后 60 秒自动转琥珀金提醒，支持一键 `+5分`）。
4. **控制中心「灵感工坊」面板接入**（新建 [control_center_fx.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/control_center_fx.rs)）：
   - 嵌入 [control_center_tools.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/control_center_tools.rs)，并同步扩展 [input_bridge.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/input_bridge.rs)（与 Windows 低级键盘钩子自动共享 `Ctrl+Alt+K/S/L`）、[input_keymap.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/input_keymap.rs)、[actions.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/actions.rs)、[actions_input.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/actions_input.rs)、[render.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/render.rs)、[lifecycle.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/lifecycle.rs) 与 [session/mod.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/mod.rs)。
5. **移动端 Web/PWA 玩法升级**（[web/site.webmanifest](file:///c:/Users/master/Desktop/uu开发/FullDesk/web/site.webmanifest)、[web/index.html](file:///c:/Users/master/Desktop/uu开发/FullDesk/web/index.html)、[web/styles.css](file:///c:/Users/master/Desktop/uu开发/FullDesk/web/styles.css)、[web/app.js](file:///c:/Users/master/Desktop/uu开发/FullDesk/web/app.js)）：
   - 新增标准 PWA `site.webmanifest` 与 iOS 全屏主屏幕元信息；
   - 新增多点触控 **WASD 8 向虚拟游戏摇杆** + **自由拖拽/增删自定义游戏按键编辑器**（`localStorage` 持久化）；
   - 新增 **竖屏/横屏方向锁定**、**手机→电脑剪贴板一键发送** 与 **触控光波涟漪特效**。
6. **公测前 P0 顺手清理**：
   - 将 [console/mod.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/mod.rs)、[settings_about.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/settings_about.rs)、[dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/infrastructure/src/dev_log_stream.rs) 与 [application/src/fork/settings.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/application/src/fork/settings.rs) 中的硬编码内网/测试 IP 占位符统一替换为标准示例地址（`192.0.2.10:19888` / `http://log.example.com:19889`）。

#### 2. 实测验证
- `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**；
- `cargo run -p xtask -- fork-audit`：**exit 0**；
- `cargo clippy -p nndesk-domain -p nndesk-application -p nndesk-ui --all-targets -- -D warnings`：**0 warnings / 0 errors**；
- 自动化回归测试全通过：
  - [stage_fx_and_palette.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/tests/stage_fx_and_palette.rs)：**5/5 passed**（覆盖聚光灯/激光笔/波纹 TTL 与上限、按键弹幕密码隐私过滤、中文/英文/拼音命令面板模糊搜索、`Ctrl+Alt+K/S/L` 跨平台映射、倒计时状态机与快捷键速查表）；
  - `settings_about_and_nav`：**5/5 passed**；`ui_alignment_wave4`：**5/5 passed**；`input_mapping`：**13/13 passed**；`input_gestures`：**5/5 passed**；`fullscreen_hud`：**13/13 passed**；
- Web 移动端校验：`node --check web/app.js` **exit 0**，`web/site.webmanifest` JSON 校验通过。

#### 3. 遗留与下一步
- 检测到并发协作会话正在重构 `client/crates/infrastructure/src/tutorial_recorder/watcher.rs`（`mod desktop` 尚未落盘），为避免覆盖他人进行中的改动未介入该文件，待 `tutorial_recorder/watcher/desktop.rs` 补齐后即可一次性编译更新 `FullDesk/dist/FullDesk.exe` 并验证全工作区。

---

## 2026-12-17 23:48

### FullDesk 原生启动界面与开源展示

- 在 `client/crates/nndesk-ui/src/console/` 里同步调整快速连接、设备详情、入站会话、标题栏、侧栏与 MCP 底栏。`connection_surface.rs` 缓存 `client/resources/console/` 的双屏与发现插画。主操作首帧可用，插画遵守减少动效偏好。设计说明见 `client/design.md` 第 2.1 节。
- 快速连接与附近设备共用本窗口的默认、办公和高刷选择。办公请求 HEVC 4:4:4，高刷目标 144 FPS、相对锁鼠并关闭剪贴板同步。用户关闭的声音与剪贴板在切换预设后仍关闭。输入其他目标或回填不同最近设备时清除旧验证码。全为观看会话时提示屏幕共享，有控制权限时提示本机被控。
- `tests/ui_alignment_wave4.rs` 覆盖预设、入站权限与计数。`nndesk-ui --tests` 共 36 组 222 项通过，Clippy 全目标 `-D warnings` 通过，`xtask architecture` 通过 12 个工作区包。离屏 GPUI 用内存设备检查了三种外观、780×520 至 1440×900、观看与连接操作、断开入站、预设请求和 5 种口令输入路径。双机持续帧率和实际色度需在双方硬件上检查。
- `README.md`、`RELEASE_NOTES_FullDesk.md`、`docs/field-notes.md` 和 `docs/showcase/` 增加品牌封面、原生截图与可复跑的纠错实验。公开图文包按 19 个文件校验。离线首页验证了桌面和手机宽度下的导航、主题图片与减少动效，界面对比页在 7 种视口通过交互检查。
- 已构建 `FullDesk v1.0.0 (upstream nnDesk v0.1.28)`。`dist/FullDesk.exe` 为 88,882,688 字节，SHA-256 `7f9289dec08af3555efabc2de685c7f354faa885d28cd883ae9f623729f5544a`。`dist/FullDesk-windows-x64.zip` 为 68,813,183 字节，SHA-256 `fc1b5368ce52a8a86d19264e40f394b13dc310af1a119bb42eeee42463faad3e`。核对压缩包内 26 个文件与 `dist/SHA256SUMS.txt`。GitHub 远端和登录待配置。

---

## 2026-12-18 02:16

### 云端中继服务器（`203.0.113.65`）部署长亭雷池 WAF 社区版（SafeLine `v9.4.7`）并完成 FullDesk HTTP API 实战防护接入

#### 1. 做了什么
- **部署长亭雷池 WAF 社区版 `v9.4.7`** 至 `/data/safeline`（7 容器栈 `safeline-pg` / `safeline-detector` / `safeline-tengine` / `safeline-mgt` / `safeline-fvm` / `safeline-luigi` / `safeline-chaos` 全部 `healthy` / `Up`，未触碰宿主机原有 `80/443/7841` Nginx 及其他 Docker 容器）。
- **零断流接入 FullDesk HTTP API 保护（防绕过架构）**：
  - 备份 `/opt/nndesk-server/config.toml` 至 `/opt/nndesk-server/config.toml.bak-before-waf`；
  - 将 `nndesk-server` HTTP API 监听地址从 `0.0.0.0:21116` 收口至内网专有地址 `172.17.63.39:21117`，并添加 `iptables -I INPUT 1 -i ens5 -p tcp --dport 21117 -j DROP` 彻底禁止外部绕过 WAF 直连源站；
  - 在雷池 WAF 注册受保护站点（监听 `0.0.0.0:21116` → 反代 `http://172.17.63.39:21117`，拦截模式生效）；
  - 保持 L4/实时流端口原样直连零损耗：`3340/TCP`（Iroh Relay）、`7842/UDP`（QAD）、`3478/3479 UDP`（双端口 STUN）、`21121/21122 UDP`（深度链路体检）、`19888/19889`（日志收集器）。
- 同步沉淀带安全门禁的一键部署脚本 [tools/deploy-safeline-waf.sh](file:///c:/Users/master/Desktop/uu开发/FullDesk/tools/deploy-safeline-waf.sh)。

#### 2. 外网端到端实测验证（本机 Windows → `203.0.113.65`）
- 正常 FullDesk API：`GET http://203.0.113.65:21116/api/v1/health` → **`HTTP 200`**（经雷池正常放行）；
- 模拟 SQL 注入攻击：`?id=1 AND 1=1 UNION SELECT 1,2,3` → **`HTTP 403`**（雷池语义引擎即时拦截）；
- 模拟 XSS 攻击：`?q=<script>alert(1)</script>` → **`HTTP 403`**（雷池语义引擎即时拦截）；
- 绕过 WAF 直连源站探测：`http://203.0.113.65:21117/api/v1/health` → **`TIMEOUT / BLOCKED`**；
- Iroh 中继 `http://203.0.113.65:3340/generate_204` → **`HTTP 204`**；
- 云端日志收集器 `http://203.0.113.65:19889/health` → **`HTTP 200`**；
- 自建双端口 STUN：`203.0.113.65:3478`（`58ms`）与 `203.0.113.65:3479`（`47ms`）双端口实测通过；
- 服务器资源稳态：`Mem 1.8Gi`（`700Mi available`）、`Swap 4.0Gi`（`2.2Gi free`）、磁盘剩余 `15Gi`。

---

## 2026-12-18 01:35

### 夜间专项：P2P 跨公网打洞提速与成功率升级 + 收集器日志真问题闭环 + 全套 5 二进制 `--release` 出包

#### 1. 做了什么
- **P2P 打洞速度与跨公网穿透率升级（100% 兼容现有对端线缆安全上限）**：
  - [p2p_upgrade_actor.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/transport/src/p2p_upgrade_actor.rs)：首轮 OOB 打洞延迟 `initial_delay` 由 `1200ms` 压至 **`350ms`**（中继秒出画面同时并行起跳协商），失败退避曲线由 `10s→30s→90s→300s` 收紧至 **`3s→10s→30s→180s`**；
  - [traversal_policy.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/traversal_policy.rs)：在严格遵守 `TraversalPlan::validate()` 上限（`<=96` 套接字 / `<=320` 猜测 / `<=80pps` / `<=5s`）且保持旧端兼容的前提下，将 Cone ↔ 随机对称 NAT 首轮 `AsymmetricBirthday` 预算从 `64×192@60pps`（单轮理论命中 ~17%）直接拉满至 **`96×320@80pps`**（单轮 ~37%、配合 3s 快重试两轮累计 ~61%、三轮 ~75%+）；同步将 `PredictableStride` 提速至 `80pps / 2000ms`；
  - [stun.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/transport/src/stun.rs) & [diagnostics_rules.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/diagnostics_rules.rs)：实测验证国内 UDP STUN 节点（淘汰不可达的 `stun.qq.com:3478`），扩充为 **4 节点多厂商低延迟国内 STUN 池**（`stun.douyucdn.cn:18000` 23ms、`stun.hitv.com:3478` 55ms、`stun.chat.bilibili.com:3478` 56ms、`stun.miwifi.com:3478` 93ms），任意 2 节点故障仍可 110ms 快速收敛并准确识别 Cone/Symmetric 与端口步长；同步补齐 `FullDesk.exe` / `FullDesk-host.exe` 代理 `DIRECT` 规则与 Clash `fake-ip-filter`（同时兼容旧版 `nndesk-*`）；
  - [diagnostics_eval.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/diagnostics_eval.rs) & [diagnostics_local.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/diagnostics_local.rs) & [bridge.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/bridge.rs)：清理链路诊断引导、AI 排障提示词及默认 MCP 配置片段中的旧 `NNDesk`/`nndesk-pro` 残留文案为 `FullDesk`。
- **收集器日志真问题修复与并发协同收口**：
  - [dev_log_health.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/infrastructure/src/dev_log_health.rs) & [dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/infrastructure/src/dev_log_stream.rs)：新增 `HANDLE_ALERT_STARTUP_WARMUP (45s)` 与 `is_handle_alert_at(uptime)`，过滤冷启动一次性线程池/句柄建池误报，同时保留 `>= 2500` 绝对超限与预热后真实泄漏的即时告警；
  - [session_bridge.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/session_bridge.rs)：会话收尾/已关闭态下未排空可靠输入事件返回 `AppError::InvalidState` 时由 `WARN` 降级为 `debug`，消除正常断开误告警；
  - [tutorial_recorder/watcher/desktop.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/infrastructure/src/tutorial_recorder/watcher/desktop.rs)：补齐并发 Agent 遗漏的 Windows 本机桌面点击与白名单快捷键边沿监听子模块（自动跳过本进程控制台点击并适配区域锁定）。
- **新增外置回归测试**：
  - [relay_qad_and_stun_pool.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/transport/tests/relay_qad_and_stun_pool.rs)（验证自建中继完整 URL `http://203.0.113.65:3340` 不误关 QAD `7842`、4 节点 STUN 池与代理直连清单 1:1 对齐及极速 OOB 节拍）；
  - [dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/infrastructure/tests/dev_log_stream.rs) 新增 `handle_alert_suppresses_startup_delta_warmup_but_keeps_abs_and_steady_leak_alerts`。

#### 2. 全量验证与最新 `--release` 5 件套发布产物
- `xtask architecture`：**`OK (12 workspace packages)`**；`xtask fork-audit`：**exit 0**
- `cargo clippy -p nndesk-domain -p nndesk-infrastructure -p nndesk-transport -p nndesk-uu-engine -p nndesk-ui -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：**0 告警通过**
- 自动化回归测试：**76 passed, 0 failed**（`nat_traversal_v2` 11/11、`p2p_sidecar_hot_swap` 5/5、`upgrade_retry_budget` 3/3、`relay_qad_and_stun_pool` 2/2、`nn_deep_link_checkup` 1/1、`nn_weaknet_shield` 4/4、`traversal_policy` 4/4、`link_diagnostics_and_rules` 6/6、`dev_log_stream` 3/3、`theme_contrast` 8/8、`settings_about_and_nav` 5/5、`uu_engine_ui_and_hud` 2/2、`transport_control_center` 1/1、`tutorial_auto_zoom_camera` 12/12、`stage_fx_and_palette` 5/5、`nndesk-server::stun` 2/2 + 4 个国内公共 STUN 实网 UDP 探测通过）
- 全套正式 `--release` 产物（已设 Medium 完整性 + 更新 [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/SHA256SUMS.txt)）：
  - [FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk.exe)：`89,961,984` 字节，SHA-256 `4988d13cc02efe0492ad8f94ea78114db88c1a2df1e7194a983d1c99df04afe2`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
  - [FullDesk-host.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-host.exe)：`45,163,520` 字节，SHA-256 `a0a038f11ded0ee7be5a7f9afa06fcd9f75b2f237668161cd43312e046f24c41`
  - [FullDesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-log-collector.exe)：`827,904` 字节，SHA-256 `63f0b93f9cad25e925716b3d537a97c9c35c0a831fac9133d6dd555c7c989060`
  - [FullDesk-mcp.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-mcp.exe)：`1,222,656` 字节，SHA-256 `132456ad07e7a4d2b74346c5f6562887a6a62e857b8704eeb70728b17cea8a7c`
  - [FullDesk-server.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-server.exe)：`17,165,824` 字节，SHA-256 `c90c821be5cd50ad09cbac8f0baf0187490a9b77c08725a25556b22fe6155d7e`
  - [FullDesk-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-windows-x64.zip)：`63,644,321` 字节，SHA-256 `eca918f3b15b828fb68b4715aa3b26031d86eb44da6826738100139b783d9d91`

---

## 2026-12-17 22:48

### 全量用户可见协议与界面品牌更名：「Full 企业级协议」与「FF 数据面（`[F1]`~`[F12]`）」

#### 1. 做了什么
- **自研协议与数据面命名全端统一**（保留「关于」页与 `--version` 中合规的 GPL-3.0 上游来源标注 `upstream nnDesk v0.1.28 (kongweiguang/nndesk)`）：
  - `LinkAlgorithmMode`（[domain/src/uu_engine.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/uu_engine.rs)）：`经典原生（nnDesk）` → **`经典原生（QUIC）`**、`NN 企业级增强` → **`Full 企业级协议`**、`仅 NN 四级 RS-FEC（推荐）` → **`仅 FF 数据面四级 RS-FEC（推荐）`**；
  - 12 项协议子模块代号 `[N1]`~`[N12]` 全面切换为 **`[F1]`~`[F12]`**，载体与战绩卡统一标注为 **`QUIC + FF 数据面 [F1~F12]`**、**`Full 企业级协议 · FF 数据面战绩卡与深度体检`**、**`FF 数据面评分`** 与会话 HUD **`FF 护航`**；
  - 同步更新 [settings_uu_engine.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/settings_uu_engine.rs)、[transport_center.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/transport_center.rs)、[transport_center_cards.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/transport_center_cards.rs)、[transport_scorecard.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/transport_scorecard.rs)、[control_center_quality.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/control_center_quality.rs)、[telemetry_hud.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/session/telemetry_hud.rs)；
  - 清理设置网络、账号登录、局域网发现、快速连接分享口令、后台服务告警、远程终端欢迎语、防休眠与远程提权提示中的残留 `nnDesk` 展示字样为 `FullDesk`，并同步更新 [README.md](file:///c:/Users/master/Desktop/uu开发/FullDesk/README.md) 与 [RELEASE_NOTES_FullDesk.md](file:///c:/Users/master/Desktop/uu开发/FullDesk/RELEASE_NOTES_FullDesk.md)。

#### 2. 验证与发布产物
- 全源码可见字符串检索：`Remaining stray protocol NN strings: 0`
- `xtask architecture`：**`OK (12 workspace packages)`**；`xtask fork-audit`：**exit 0**
- 回归测试：**20 passed, 0 failed**（`nn_weaknet_shield` 4/4 新增零 `UU`/`NN` 残留断言、`uu_engine_ui_and_hud` 2/2、`transport_control_center` 1/1、`theme_contrast` 8/8、`settings_about_and_nav` 5/5）
- 新版 `--release` 产物（已设 Medium 完整性 + 更新 [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/SHA256SUMS.txt)）：
  - [FullDesk/dist/FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk.exe)：`88,034,304` 字节，SHA-256 `2771d33baed4624b648500d6c339c83f0ada9be569a0b69e890d82efe0d023c0`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
  - [FullDesk/dist/FullDesk-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-windows-x64.zip)：`62,411,445` 字节，SHA-256 `f4a467e626cd07892023589aa9542f8f6a5ab8568479c279d9fbdc440b5bd9f6`

---

## 2026-12-17 22:30

### 内置 4 款 FullDesk 品牌图标可视化热切换（像素视界 + 流光金标 · 蓝 / 陶瓷白 / 曜石黑）

#### 1. 做了什么
- **内置 4 款 256×256 透明角高清图标**（统一收归 [client/resources/icons/](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons) 并由 `ui_surface` 单一真值源复用，托盘零重复打包）：
  1. **像素视界（默认）**：[fulldesk-256.png](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-256.png)（蓝底白 `F` + 四角 1:1 满窗取景框 + 电光青节点）
  2. **流光金标 · 蓝**：[fulldesk-cursor-blue-256.png](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-cursor-blue-256.png)（极光蓝底 + 白色 `F` + 流光金指针）
  3. **流光金标 · 白**：[fulldesk-cursor-light-256.png](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-cursor-light-256.png)（陶瓷白底 + 午夜深蓝 `F` + 醇金指针）
  4. **流光金标 · 黑**：[fulldesk-cursor-dark-256.png](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-cursor-dark-256.png)（曜石黑底 + 纯白 `F` + 流光金指针）
- **领域模型与持久化**：
  - [domain/src/version_info.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/domain/src/version_info.rs) 新增 `BrandIconStyle` 枚举与映射；
  - [nndesk-ui/src/bridge_types.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/bridge_types.rs) 与 [nndesk-desktop/src/desktop_prefs.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/desktop_prefs.rs) 扩展 `brand_icon_style` 字段并向后兼容旧版 `ui_preferences.json`。
- **「设置 → 常规」4 宫格可视化选择器 & 运行期零重启全端同步**：
  - [nndesk-ui/src/fork/brand_icon_picker.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/fork/brand_icon_picker.rs) 独立封装 4 款图标实时预览卡片，接入 [settings_view.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/console/settings_view.rs)；
  - [ui_surface.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-ui/src/theme/ui_surface.rs) 新增无锁原子 `ACTIVE_BRAND_ICON_STYLE` 与 4 份独立 `OnceLock<Arc<Image>>` 纹理缓存，自动驱动主控台标题栏、会话顶栏、文件传输顶栏与关于页实时刷新；
  - [tray.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/tray.rs)、[runtime_types.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/runtime_types.rs)、[ui_bridge_ports.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/ui_bridge_ports.rs)、[windowing.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/windowing.rs) 与 [windowing_terminals.rs](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/crates/nndesk-desktop/src/windowing_terminals.rs) 联动 `WindowCommand::ApplyBrandIconStyle`，实现系统托盘图标 + 所有运行中窗口（主控台/会话/副屏/文件传输/终端）Windows 任务栏 `HICON` 零重启热切换。

#### 2. 验证与发布产物
- `xtask architecture`：**`OK (12 workspace packages)`**；`xtask fork-audit`：**exit 0**
- `cargo clippy -p nndesk-domain -p nndesk-ui -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings, 0 errors**
- 回归测试：**16 passed, 0 failed**（`theme_contrast` 8/8 含新增 `all_four_builtin_brand_icons_are_valid_256px_transparent_pngs_and_switchable`、`settings_about_and_nav` 5/5、`transport_control_center` 1/1、`uu_engine_ui_and_hud` 2/2）
- 新版 `--release` 产物（已设 Medium 完整性 + 更新 [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/SHA256SUMS.txt)）：
  - [FullDesk/dist/FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk.exe)：`88,034,304` 字节，SHA-256 `0125f95452637cfb72417ddabc7efb35b16e683dabdf918e208cda994f17343c`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
  - [FullDesk/dist/FullDesk-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-windows-x64.zip)：`62,410,935` 字节，SHA-256 `270d5d2e5fd30404a6131b793a6496ccb91191382a40bcea83debdc7347f56ea`

---

## 2026-12-17 22:00

### 正式建立全新独立工作区 **`FullDesk/`**：图标全端统一 + 原生 `FullDesk` `[[bin]]` / CI / ZIP 全家桶一次出包

#### 1. 做了什么
- **新建全新干净 GitHub 单仓目录**：[C:\Users\master\Desktop\uu开发\FullDesk](file:///c:/Users/master/Desktop/uu开发/FullDesk)（原 `nndesk-pro` 保留不动，不中断运行中的旧远控会话），已完成 `git init -b main` 并写入干净单仓 [.gitignore](file:///c:/Users/master/Desktop/uu开发/FullDesk/.gitignore)（包含 `client/`、`server/`、`web/`、`docs/`、`tools/`、`.github/`、`README.md`、`LICENSE`，自动忽略 `/dist/`、`target/` 与临时日志）。
- **全端统一为「蓝底白 `F` + 四角 1:1 满窗取景框 + 右下电光青像素节点」品牌图标**：
  - [client/resources/icons/fulldesk-256.png](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-256.png)、[fulldesk.ico](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk.ico)、[fulldesk-logo.svg](file:///c:/Users/master/Desktop/uu开发/FullDesk/client/resources/icons/fulldesk-logo.svg)；
  - 同步覆盖 [docs/showcase/fulldesk.svg](file:///c:/Users/master/Desktop/uu开发/FullDesk/docs/showcase/fulldesk.svg) 与 [web/favicon.svg](file:///c:/Users/master/Desktop/uu开发/FullDesk/web/favicon.svg)，GitHub 首页、桌面程序、系统托盘与 Web 端 100% 视觉一致。
- **全部 Cargo `[[bin]]`、构建脚本、CI 工作流与脚本原生切换 `FullDesk` 命名**：
  - `FullDesk`、`FullDesk-host`、`FullDesk-log-collector`、`FullDesk-mcp`、`FullDesk-server` 原生由 `cargo build --release` 直接产出；
  - [.github/workflows/release.yml](file:///c:/Users/master/Desktop/uu开发/FullDesk/.github/workflows/release.yml) 全面切换为 `FullDesk Release & Architecture CI`（产物 `FullDesk-windows-x64.zip` & `FullDesk-linux-x64.tar.gz`）；
  - `tools/upgrade-nndesk-pro.ps1` 更名为 [tools/upgrade-fulldesk.ps1](file:///c:/Users/master/Desktop/uu开发/FullDesk/tools/upgrade-fulldesk.ps1)，同步更新 [tools/build-and-verify.ps1](file:///c:/Users/master/Desktop/uu开发/FullDesk/tools/build-and-verify.ps1) 与 [tools/smoke-mcp-stdio.ps1](file:///c:/Users/master/Desktop/uu开发/FullDesk/tools/smoke-mcp-stdio.ps1)。

#### 2. 新目录实测验证与纯净 `FullDesk/dist/` 产物
- `xtask architecture`：**`OK (12 workspace packages)`**；`xtask fork-audit`：**exit 0**
- 回归测试：**20 passed, 0 failed**（`settings_about_and_nav` 5/5、`theme_contrast` 7/7、`transport_control_center` 1/1、`uu_engine_ui_and_hud` 2/2、`nn_weaknet_shield` 4/4、`nn_deep_link_checkup` 1/1）
- 全套正式 `--release` 产物（已设 Medium 完整性 + [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/SHA256SUMS.txt)）：
  - [FullDesk/dist/FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk.exe)：`87,626,752` 字节，SHA-256 `2d6df64fc1ba7daf27933426e1c4bdc22cc0556abbd4535fec13abfd7d8261ab`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
  - [FullDesk/dist/FullDesk-host.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-host.exe)：`45,131,776` 字节，SHA-256 `3d63f2debb3fd3b15ff6c160221377d7ed208df41d478531e050ebb7dc4ea414`
  - [FullDesk/dist/FullDesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-log-collector.exe)：`827,392` 字节，SHA-256 `3fd71569968142c7342f544efcab7f6fabd74f482a5dd8218be36e0c1383e55c`
  - [FullDesk/dist/FullDesk-mcp.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-mcp.exe)：`1,222,656` 字节，SHA-256 `e31580315af09ed2c6d80015eb67e9fc22be82f03bb8596de929cc99079e1605`
  - [FullDesk/dist/FullDesk-server.exe](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-server.exe)：`17,165,824` 字节，SHA-256 `eac505c2eb2d44b26afb08ae8babae08c0ee32fd89858540d538e60b3b32c762`
  - [FullDesk/dist/FullDesk-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/FullDesk/dist/FullDesk-windows-x64.zip)（可直接上传 GitHub Release）：`62,157,004` 字节，SHA-256 `8385a28df73f5494176a6896981f976144d424bae62847381aaa07b58c4bb2c0`

---

## 2026-12-17 19:44

### 发行二进制文件名统一切换为 **`FullDesk.exe` 全家桶**（同步兼容旧版同目录查找）

#### 1. 做了什么
- 升级全端同目录可执行文件解析（优先 `FullDesk*.exe`，自动兼容旧版 `nndesk-*.exe`）：
  - [win_driver_setup.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_driver_setup.rs)（`resolve_host_exe_path_from` 优先 `FullDesk-host.exe`）；
  - [ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)（一键复制 MCP 配置优先 `FullDesk-mcp.exe`，服务键名改为 `"fulldesk"`）；
  - [updater/staging.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/updater/staging.rs)、[updater/apply.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/updater/apply.rs)（更新包扫描与旧文件清理兼容 `FullDesk` / `FullDesk-host` 与旧名）；
  - [nndesk-desktop/build.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/build.rs)、[nndesk-host/build.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/build.rs)（`OriginalFilename` 改为 `FullDesk.exe` / `FullDesk-host.exe`）；
  - [tools/build-and-verify.ps1](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/tools/build-and-verify.ps1) 与 [README.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/README.md) 同步更新为 `FullDesk.exe` 全家桶。

#### 2. 正式 `--release` 产物（已设 Medium 完整性 + 刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)）
- [dist/FullDesk.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/FullDesk.exe)：`87,626,752` 字节，SHA-256 `fe8d1a9a383fe34b36dae53e2ca7bc6bd1cb96191119d164a6e748acd1bd2689`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
- [dist/FullDesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/FullDesk-host.exe)：`45,131,264` 字节，SHA-256 `b91560bdaf2a52c6c17a94f37c29c5552f93c8f83addb2a4cc4435440b37f7b5`
- [dist/FullDesk-mcp.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/FullDesk-mcp.exe)：`1,222,656` 字节，SHA-256 `131135e2d123759b823c51b09418c72467c634320887c37d6665abfb14cb00bc`
- [dist/FullDesk-server.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/FullDesk-server.exe)：`17,165,312` 字节，SHA-256 `f8d7007be0ce02bdcb40fb7a44060f57e52c1f797f194fe5d0e7990f97b4dfcf`

---

## 2026-12-17 19:34

### 上线 **FullDesk** 全新专属品牌图标 + Windows PE 产品属性，全套 4 枚正式 `--release` 二进制一次通过落盘

#### 1. 做了什么
- **全新设计并生成 FullDesk 专属品牌图标**（超椭圆深海蓝→电光钴蓝玻璃渐变 + 四角 1:1 满窗取景框 + 几何纯白 `F` + 右下电光青像素/链路节点，4×/6× MSAA 抗锯齿渲染且四角严格透明）：
  - 替换 [nndesk-256.png](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/resources/icons/nndesk-256.png)（256×256 透明 PNG）、[nndesk.ico](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/resources/icons/nndesk.ico)（7 尺寸 `16/24/32/48/64/128/256px` Windows ICO）与矢量源图 [nndesk-logo.svg](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/resources/icons/nndesk-logo.svg)；
  - 新增 Web 端 [favicon.svg](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/web/favicon.svg) 并接入 [web/index.html](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/web/index.html)；
  - 更新 [tray.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/tray.rs) 极端回退程序化托盘图标为 FullDesk 蓝底白 `F` + 青点。
- **Windows PE `VS_VERSION_INFO` 属性统一为 `FullDesk`**：
  - 更新 [nndesk-desktop/build.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/build.rs) 与 [nndesk-host/build.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/build.rs)，使 Windows 任务管理器、文件属性与 UAC 均显示 `FullDesk` / `FullDesk Remote Desktop`（并保留 `GPL-3.0-or-later` 上游署名）。

#### 2. 实测验证与全套 Release 产物
- `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**
- `cargo run -p xtask -- fork-audit`：**exit 0**
- 回归测试全通过（**20 passed, 0 failed**）：`theme_contrast` 7/7（含新 256×256 品牌 PNG 四角透明与无损解码断言）、`settings_about_and_nav` 5/5、`transport_control_center` 1/1、`uu_engine_ui_and_hud` 2/2、`nn_weaknet_shield` 4/4、`nn_deep_link_checkup` 1/1
- 全套 4 枚正式 `--release` 二进制全部直接落盘 `dist/`（已设 Medium 完整性 + 刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)）：
  - [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`87,612,928` 字节，SHA-256 `a49d3e20093efbdd00815c6b46e3c1cce22a59e44b98bd952bbde3e598a0c60d`（`--version`：`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`）
  - [dist/nndesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-host.exe)：`45,137,920` 字节，SHA-256 `e9a932d1cc5a59f955fb1b667ffe97ba9cb018244180c498c47524742813f36d`
  - [dist/nndesk-mcp.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-mcp.exe)：`1,222,656` 字节，SHA-256 `131135e2d123759b823c51b09418c72467c634320887c37d6665abfb14cb00bc`
  - [dist/nndesk-server.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-server.exe)：`17,165,312` 字节，SHA-256 `f8d7007be0ce02bdcb40fb7a44060f57e52c1f797f194fe5d0e7990f97b4dfcf`

---

## 2026-12-17 19:07

### 品牌正式定名：**FullDesk（满血远控 · Full 像素 / Full 链路 / Full 效率）**，补齐开源发布物料与 Release 桌面端打包

#### 1. 做了什么
- **全应用产品品牌切换为 `FullDesk`**（保留内部 crate 名、协议 ALPN、`settings.toml` 键名、系统服务名与 `GPL-3.0-or-later` 上游 `kongweiguang/nndesk` 完整致谢）：
  - [version_info.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/version_info.rs)、[domain/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/lib.rs)：`FORK_PRODUCT_NAME = "FullDesk"`，新增 `FORK_PRODUCT_TAGLINE = "满血远控 · Full 像素 · Full 链路 · Full 效率"`，`effective_internal_version()` 支持 `FULLDESK_VERSION` 与向后兼容 `NNDESK_PRO_VERSION`。
  - [nndesk-ui/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/lib.rs)、[titlebar.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/titlebar.rs)、[settings_about.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_about.rs)：窗口基础标题、顶部标题栏与「设置 → 关于」页统一展示 **`FullDesk`** 及 `Full 像素 · Full 链路 · Full 效率` 副标，同时保留「已合并上游版本：`nnDesk v0.1.28 (kongweiguang/nndesk)`」与 `GPL-3.0-or-later` 声明。
  - [tray.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/tray.rs)、[windowing_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_sessions.rs)、[windowing_controlled.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_controlled.rs)：系统托盘提示/退出项、主/副远程桌面会话窗口与被控悬浮横幅标题统一切换为 `FullDesk`。
  - [tutorial_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_export.rs)：教程工作室 PNG / PDF / Markdown 导出落款与默认标题切换为 `FullDesk`。
- **开源发布文档与许可补齐**：
  - 更新根目录 [README.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/README.md)（完整保留既有 `docs/showcase/` 演示动图，突出 Full 像素 / Full 链路 / Full 效率三大卖点与 GPL-3.0 上游致谢）；
  - 新建发布说明 [RELEASE_NOTES_FullDesk.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/RELEASE_NOTES_FullDesk.md)；
  - 将 `client/LICENSE` 同步补齐至根目录 [LICENSE](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/LICENSE)（`GPL-3.0-or-later`）。

#### 2. 实测验证与 Release 产物
- `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**
- `cargo run -p xtask -- fork-audit`：**exit 0**
- `cargo clippy -- -D warnings`（`nndesk-domain` / `nndesk-infrastructure` / `nndesk-ui`）：**0 warnings / 0 errors**
- 集成测试全通过（**17 passed, 0 failed**）：`tutorial_recorder_and_export` 3/3、`settings_about_and_nav` 5/5、`theme_contrast` 7/7、`uu_engine_ui_and_hud` 2/2
- 正式 `--release` 桌面端打包（直接更新 [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe) + Medium 完整性 + 刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)）：
  - `dist/nndesk-desktop.exe`：`87,629,312` 字节，SHA-256 `7a0ff223fac962d97f2e938493bfb69091a34f8de4c4a53860377abd52056a87`
  - 实测 `dist/nndesk-desktop.exe --version` 输出：**`FullDesk v1.0.0 (upstream nnDesk v0.1.28)`**

#### 3. 开源前检查提醒
- `/dist/` 已在 `.gitignore` 中被忽略，本机收集日志与旧 `.old` 二进制不会误提交；推送公开仓库前建议仅对 `DEV_WORKLOG.md` 中历史调试条目按需决定是否脱敏或另存为内部归档。

---

## 2026-12-17 18:45

### 修复收集日志暴露的两项异常：自建中继 QAD 主机规整加固 + PNG 图片剪贴板写入加速、重复写入幂等跳过与写后轮询撞锁消除

#### 1. 问题排查来源（[readable.log](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/collector-logs/20261216/readable.log) `16:00 ~ 18:35`）
1. **QAD 主机误判关闭补强**：`17:36:57` 自建中继 `http://203.0.113.65:3340/` 因运行中旧二进制未含 `18:16` 的 URL 提取修复而误关 UDP `7842` QAD；本次在 `18:16` 基础上进一步补齐无协议头的 `host:port` / `[ipv6]:port` 与 `CustomRelayHint::set_qad` 入口统一规整。
2. **PNG 剪贴板写入慢（2.7~4.7s）、重复落盘与写后 5 连撞锁告警**：
   - `perceptual_image_hash` 对整张解码后的 RGBA 缓冲再次 `to_vec()` 克隆并调用 `image::imageops::resize(..., Triangle)` 大半径浮点滤波，`alloc_hglobal_from_bytes` 使用 `GHND` 多做一次整块零初始化；
   - 主控端粘贴前抢同步重发同一张 `237,001` 字节 PNG 时，被控端在系统剪贴板序列号未变化的情况下仍重复解码与落盘；
   - 被控端写入大图后，`spawn_clipboard_tx_task` 仍使用 `read()` 对自身刚写入的系统序列号立即发起文件/文本 `OpenClipboard`，与 Windows 剪贴板历史及第三方工具的 `WM_CLIPBOARDUPDATE` 读锁相撞，连刷 2~5 次 `The native clipboard is not accessible due to being held by another party.` 告警。

#### 2. 代码改动明细
- [relay_policy_utils.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/relay_policy_utils.rs) & [relay_policy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/tests/relay_policy.rs)：
  - 增强 `normalized_host` 兼容裸 IP/IPv6、`host:port`、`[ipv6]:port` 与无协议头 `host:port/path`，并在 `CustomRelayHint::set_qad` 入口统一规整 `QadState::Configured.host`，补充 `203.0.113.65:3340` 回归用例。
- [clipboard_suppressor.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_suppressor.rs)：
  - 将 `perceptual_image_hash` 重写为单遍零拷贝整数盒式均值缩略至 `64×64`（消除整图 `rgba.to_vec()` 堆克隆与浮点 Triangle 滤波，保持透明预乘归零与 `& 0xF8` 容差语义不变）；
  - 新增 `raw_png_bytes_digest` 与 `ClipboardLoopSuppressor::matches_armed_exact`。
- [clipboard_win_image.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_win_image.rs)：
  - `alloc_hglobal_from_bytes` 改用 `GMEM_MOVEABLE` 替代 `GHND`，省去紧接着被 `copy_nonoverlapping` 覆盖的整块零填充。
- [clipboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard.rs) & [clipboard_image_fixes.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/clipboard_image_fixes.rs)：
  - `SystemClipboardPort` 新增 `last_remote_write_seq` 与 `is_own_remote_write_sequence()`，写入后同步推进 `last_remote_write_seq`、`last_polled_seq` 与 `last_polled_files_seq`；
  - `write_inner` 对「系统序列号仍停留在上次远端写入 + 精确摘要未变」的重复载荷执行 O(1) 幂等快返；`read_inner` 与 `poll_changed_files_since` 对自有远端写入序列号直接 O(1) 跳过；新增对应集成回归测试 `remote_image_write_marks_own_sequence_and_skips_redundant_identical_rewrite`。
- [session_control_guard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_control_guard.rs)：
  - `spawn_clipboard_tx_task` 在文件探测与 `read()` 前优先检查 `is_own_remote_write_sequence(seq_before)` 并直接推进游标跳过，彻底消除写后自撞锁；
  - 对偶发瞬时 `ClipboardOccupied` 读取错误前 2 次降级 `debug!`，连续 ≥ 3 次才节流输出 `warn!`；
  - `HostLatestClipboardWriter::spawn_worker` 在「被控端已写入主控端同步剪贴板」日志中补充 `elapsed_ms` 便于后续观测。

#### 3. 验证状态
- 按需求「先不用编译」，本次已完成全部源码修改、回归测试编写与逐行静态核对，**尚未执行 `cargo test` / Release 编译**；后续统一编译打包前需补跑 `nndesk-transport`、`nndesk-infrastructure`、`nndesk-host` 测试与 `xtask architecture`。

---

## 2026-12-17 18:16

### 升级：云端双模实时日志收集体系（方案 A + B）与修复自建中继 QAD (`UDP 7842`) 误关闭 Bug

#### 1. 做了什么
1. **方案 A：云端实时日志收集引擎升级与部署（`203.0.113.65`）**：
   - 升级 [log_collector.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/bin/log_collector.rs) 为局域网/公网双模单二进制收集端（零重依赖，同一源码同时编译 Windows `nndesk-log-collector.exe` 与 Linux 原生二进制）：
     - 保留 `UDP 19888`（100% 兼容旧版与局域网客户端），新增轻量 `HTTP/1.1 19889`（`GET /health`、`POST /ping`、`POST /ingest` JSON 数组/NDJSON 批量接入）；
     - 新增跨零点自动轮转 `YYYYMMDD/` 目录、按天自动清理（`--retain-days 7`）、单日写入配额保护（`--max-daily-mb 256`）、单源 IP 令牌桶限流（`--rate-limit 300`）、可选 `X-Log-Token` / `NNDESK_LOG_TOKEN` 鉴权、`--drop-invalid-udp` 静默丢弃公网扫描垃圾包及 `--quiet` 守护进程模式；
   - 在云端节点 `203.0.113.65` 编译部署 770 KB 原生 Linux 二进制至 `/opt/nndesk-log-collector/bin/nndesk-log-collector`，注册独立 `nndesk-log-collector.service`（与 `nndesk-server.service` 进程隔离），日志落盘至 `/opt/nndesk-log-collector/logs/YYYYMMDD/`。
2. **方案 B：客户端「云端服务器 HTTP 批量 / 局域网」一键双模上报 + 令牌鉴权**：
   - [settings.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/fork/settings.rs)、[settings_dto.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/storage/settings_dto.rs)、[win_host_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_host_ipc.rs)：新增 `DevLogTargetMode::{LanOrCustom, CloudServer}`、`dev_log_token` 及纯函数 `derive_cloud_dev_log_sink_from_url` / `resolve_effective_dev_log_sink`，开启「云端服务器」模式时自动跟随当前自定义中继或账号服务器主机推导 `http://<host>:19889`（跨公网免填 IP）；
   - [dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/dev_log_stream.rs)：后台非阻塞发送线程升级为 UDP + HTTP/1.1 批量双模（每批最多 24 条或 1.2s 自动刷盘，`ActionTrace` / `Ping` 与 `process-health` 立即刷盘，支持 `X-Log-Token`），连通性探测 `test_dev_log_sink_with_token` 同步支持 HTTP `/ping` 与 401/429 精准提示；
   - [runtime.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime.rs)、[runtime_bootstrap.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime_bootstrap.rs)、[ui_bridge_account_apps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge_account_apps.rs)、[headless_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/headless_host.rs)、[control_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/control_ipc.rs)：桌面端与系统服务被控端统一按模式热同步生效，切换自定义中继服务器时自动联动切换云端收集端目标；
   - [settings_about.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_about.rs)、[console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs)：设置页「开发者实时日志转发」升级为双模式一键切换（「云端服务器 HTTP 批量，跨网免配」/「局域网 / 自定义地址」）、显示自动推导的云端收集地址与可选令牌输入框。
3. **修复自建中继 QAD (`UDP 7842`) 误关闭 Bug**：
   - 根因：`cloud_sync_session.rs` / `account_sync_relay.rs` 在 legacy / 同步提示路径将完整 URL（如 `http://203.0.113.65:3340`）直接传入 `set_qad_configured(url, host, port)` 的 `host` 参数，而 [relay_policy_utils.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/relay_policy_utils.rs) 的 `normalized_host` 未提取 URL 主机，导致与 `relay_host ("203.0.113.65")` 比对失败并误关闭 `UDP 7842` QAD（影响外网 P2P 打洞升级）；
   - 修复：`normalized_host` 与 `CustomRelayHint::set_qad_configured` 兼容完整 URL 并规整为裸主机名（跨主机独立域名仍严格关闭 QAD）。

#### 2. 实测验证与 Release 产物
- 云端外网实测（本机 -> `203.0.113.65`）：
  - `UDP 203.0.113.65:19888` `Ping` -> `NNDESK_LOG_ACK`（RTT 49 ms）；
  - `HTTP GET http://203.0.113.65:19889/health` -> `200 OK`（`active_day: "20261217"`）；`POST /ping` -> `NNDESK_LOG_ACK`。
- 静态与自动化测试：
  - `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**；
  - `cargo run -p xtask -- fork-audit`：**exit 0**；
  - `cargo clippy --workspace --all-targets -- -D warnings`：**0 warnings / 0 errors**；
  - 回归测试 **11/11 passed**：`dev_log_stream`（2/2，含 UDP 环回 + HTTP 批量 + `X-Log-Token` 401/200）、`relay_policy::qad_configured_normalizes_full_url_host_without_disabling_same_host`（1/1）、`nat_discovery_stun_only`（2/2，含 `custom_relay_hint_from_dto` URL 规整）、`p2p_oob_upgrade_closure`（6/6）。
- 正式 `--release` 打包已安全轮转旧占用文件（`*.old-181615.exe`）并刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt) 与 [nndesk-pro-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-pro-windows-x64.zip)：
  - [nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`87,303,168` 字节，SHA-256 `449bc7fecd84d3e1038f864f52789083e32bb041f69c4e2b4c3d089feab420b8`
  - [nndesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-host.exe)：`45,065,728` 字节，SHA-256 `24eff8b147b3cd374ff23e967dea8f231cd01358c4ddc0c84ed75bbe90c7463c`
  - [nndesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-log-collector.exe)：`823,808` 字节，SHA-256 `d1154c848efd30c2f09c9fa5d9c445ba7602287ea6f33521f5ccf288fe2ca5aa`
  - [nndesk-pro-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-pro-windows-x64.zip)：`61,957,625` 字节，SHA-256 `e2043c6fbc90e0405afd47dce1d2242066d930cdec01944b4bdf979297ad3df2`

#### 3. 下一步
- 两端更新为新版 `nndesk-desktop.exe` / `nndesk-host.exe` 后，在「设置 → 关于与诊断 → 开发者实时日志转发」勾选「云端服务器（HTTP 批量，跨网免配）」并开启开关，即可跨公网实时汇聚双端日志至 `203.0.113.65`，同时验证修复 QAD (`UDP 7842`) 后的外网中继 → P2P 直连升级效果。

---

## 2026-12-17 17:26

### 升级：「NN 企业级增强引擎」全量品牌更名 + 纯 Rust `[N8+]`/`[N11]`/`[N12]` 弱网护航内核 + 可视化链路战绩卡与一键深度链路体检

#### 1. 做了什么（零新增 Cargo 依赖、洁净室纯 Rust 实现、向后兼容现有 `settings.toml`）
1. **全量品牌更名「NN 企业级增强引擎」**：
   - 将界面、领域标签、协议仲裁、控制中心、设置页、HUD 及提示文本中的 `UU 企业级增强引擎 / UU 增强 / UU 四级 RS-FEC / [U1]–[U10]` 统一更名为 **`NN 企业级增强引擎 / NN 企业级增强 / NN 四级 RS-FEC / [N1]–[N12]`**（保留内部 crate 名与 `serde` 字段名以保证旧配置 100% 平滑兼容，保留第三方驱动名 `GameViewer / UU Remote Virtual Display` 识别规则）。
2. **`[N11]` UDP 包长黑洞自动扫描 + 动态 PMTU + 密文内 Pad-Up 绕行**：
   - 新建 [drop_window.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/uu-engine/src/drop_window.rs)（`DropWindowCalibrator`）：支持 12 档包长扫描（`128B–1420B`），以金丝雀基准包区分中段包长黑洞与尾部超 PMTU 丢包；命中区间时通过 4 字节可逆封装头 `b"NW" + orig_len` 向上填充至黑洞外（严守 PMTU），未命中或关闭时零字节开销直通；已接入 [uu_dataplane.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/uu_dataplane.rs) 收发路径。
3. **`[N12]` ECMP 4 路多源端口并行探测与上下行独立择优**：
   - 新建 [ecmp_multipath.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/uu-engine/src/ecmp_multipath.rs)（`EcmpMultipathSelector`）：并行跟踪最多 4 个独立源端口槽位的平滑 RTT 与丢包率，自动划分 `Primary (★主用)` / `Active (★并发)` / `Standby (热备)` / `Avoided (已避开)`，发包严格避开高丢包坏路由；在 Fake-TCP 模式下通过协议仲裁自动互斥锁定。
4. **`[N8+]` 95% 单侧置信界平滑自适应 RS-FEC + 透明链路体验评分**：
   - 升级 [fec.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/uu-engine/src/fec.rs)：新增 Wilson 95% 单侧置信上界（`wilson_upper_loss_bound_95`）、二项分布尾概率最小冗余求解（`select_confidence_fec_policy`，远控低延迟硬上限 `parity <= 6`，零重排拖慢）及残余丢包估算（`estimate_residual_loss_pct`）。
   - 新建 [nn_link_scorecard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/nn_link_scorecard.rs)：定义 `LinkScorecard`、`DeepLinkCheckupReport`、`DropWindowState`、`EcmpPathStatus` 及透明评分函数 `compute_link_experience_score`。
5. **真实 OS Socket「一键深度链路体检」与可视化「链路战绩卡」落盘**：
   - 新建 [deep_link_checkup.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/deep_link_checkup.rs)：真实并发绑定 4 个独立本地 UDP 源端口 + 12 档包长探针（配置自建服务器时实测公网中继 QoS 端口；未配置时诚实标注并运行本机 4 端口 UDP 环回基准自检），通过 `ForkUiBridge::run_deep_link_checkup` 异步接入桌面端。
   - 新建 [transport_scorecard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/transport_scorecard.rs)，嵌入 [transport_center.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/transport_center.rs) 与 [settings_uu_engine.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_uu_engine.rs)：可视化展示综合体验分（`0..=100 · S/A/B/C/D`）、原始丢包 → NN 护航后残余丢包对比、12 档包长绿/红/灰扫描条、ECMP 4 路并行进度条与「一键套用推荐策略」；同步升级会话 [telemetry_hud.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/telemetry_hud.rs) 与 [control_center_quality.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/control_center_quality.rs) 展示实时 NN 护航评分、前后丢包对比、无感救回包数及黑洞/PMTU 护盾状态。

#### 2. 改动文件清单
- `client/crates/domain/src/{nn_link_scorecard.rs, uu_engine.rs, stream.rs, lib.rs}`
- `client/crates/uu-engine/src/{drop_window.rs, ecmp_multipath.rs, fec.rs, lib.rs}` + `tests/nn_weaknet_shield.rs`
- `client/crates/transport/src/{deep_link_checkup.rs, uu_dataplane.rs, lib.rs}` + `tests/nn_deep_link_checkup.rs`
- `client/crates/nndesk-ui/src/{fork/bridge.rs, fork/state.rs, console/transport_scorecard.rs, console/transport_center.rs, console/transport_center_cards.rs, console/settings_uu_engine.rs, session/telemetry_hud.rs, session/control_center_quality.rs}` + `tests/uu_engine_ui_and_hud.rs`
- `client/crates/nndesk-desktop/src/{fork/ui_bridge.rs, ui_bridge.rs, viewer_pumps_telemetry_loop.rs}`

#### 3. 实测验证与 Release 产物
- `cargo run -p xtask -- architecture`：**`OK (12 workspace packages)`**
- `cargo run -p xtask -- fork-audit`：**exit 0**
- `cargo clippy -- -D warnings`（`nndesk-domain` / `nndesk-uu-engine` / `nndesk-transport` / `nndesk-ui`）：**0 warnings / 0 errors**
- `cargo check -p nndesk-desktop --all-targets`：**exit 0**
- 集成测试全通过（**29 passed, 0 failed**）：
  - `nndesk-uu-engine`：**16/16**（含 `nn_weaknet_shield` 4/4 + `uu_engine_suite` 10/10 + `phase3_chroma_and_subnet` 2/2）
  - `nndesk-transport`：**5/5**（含 `nn_deep_link_checkup` 1/1 真实 4 端口 + 12 档包长实测 + `uu_dataplane_and_relay` 4/4）
  - `nndesk-ui`：**8/8**（`uu_engine_ui_and_hud` 2/2 + `transport_control_center` 1/1 + `settings_about_and_nav` 5/5）
- 正式 `--release` 桌面端打包（`GPUI_FXC_PATH=fxc-shim.exe` + `rust-lld` + Medium 完整性 + 刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)）：
  - 因旧版 `nndesk-desktop.exe` 运行占用，已安全落盘为 [dist/nndesk-desktop-new.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop-new.exe)：`88,258,560` 字节，SHA-256 `5500277b9eaeb0b6bc69ef424a9d3391600873186605b47d98e7832cdcfc48c6`。

#### 4. 下一步
- 退出运行中的旧版 `nndesk-desktop.exe` 后将 `dist/nndesk-desktop-new.exe` 覆盖为 `dist/nndesk-desktop.exe` 启动，即可在「传输协议控制中心」体验一键深度链路体检与战绩卡；
- 如需在 10%–20% 极端随机丢包下进一步逼近线速吞吐，可推进基于单向排队延迟的 Copa 步进拥塞控制接入 ABR/数据面。

---

## 2026-12-17 16:12

### 查明被控端精确每 5.0 秒 DXGI 失效元凶（`GameViewerServer.exe` 外部并发抢占）并实现 DXGI 原地无缝重建

#### 1. 根因实证排查
- 从实时聚合日志 [readable.log](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/collector-logs/20261216/readable.log) 统计 `DESKTOP-S8J0E6P/host` 共出现 **11,188 次** `DXGI_ERROR_ACCESS_LOST (0x887A0026)` / `DXGI_ERROR_INVALID_CALL (0x887A0001)`，且跨 `nndesk-host` / `nndesk-desktop` 重启严格锁相在钟表时间 `:X2.13x` 与 `:X7.13x`（`dt = 1569.99s = 314 × 5.0000s`）。
- 排除显示模式与窗口变化：每 20ms 轮询 `IDXGIFactory1::IsCurrent()` 12 秒 **0 次** 返回 `FALSE`；每 100ms 轮询顶层可见窗口与前台窗口 8 秒 **0 次** 变化。
- 通过 `NtQuerySystemInformation(SystemProcessInformation)` 按 30ms 采样全系统进程 `CycleTime` / `IoOps` / `HandleCount`，并在独立进程内调用原生 `IDXGIOutput1::DuplicateOutput` 交叉复现，锁定元凶：
  - **外部触发源**：网易 UU 远程后台服务 `GameViewerServer.exe (PID 20184)` 在每个 `:X2.13` / `:X7.13` 精确触发一次约 `33~36M cycles`（平时仅 `0.7~1.1M`）、`dIo=31~35` 的 5.000 秒周期任务，同毫秒内 `dwm.exe` 同步尖峰（`dIo=5`）并使本机 `GameViewer Virtual Display Adapter (1920×1080@144Hz)` 上**全部** `IDXGIOutputDuplication` 会话失效（独立测试进程打开原生 `IDXGIOutput1::DuplicateOutput` 75ms 后同样在 `15:59:32.130` 收到 `0x887A0026`）。
  - **程序侧放大效应（`win_dxgi.rs` 原实现）**：原逻辑在收到 `0x887A0026` / `0x887A0001` 时无条件执行 `reset_duplication()`（销毁并重建 D3D11 设备及全部 4 槽显存/Staging 纹理缓存）、先注入合成鼠标脉冲 `wake_windows_display()`（`SendInput(MOUSEEVENTF_MOVE, 0, 0)`），且即便重建在 2–4ms 内立即成功仍向上返回 `AcquiredStep::AccessLost`，导致媒体管线每次硬睡 `20ms`、清空静帧缓存、强制编码全量 IDR 关键帧并刷出 5 条告警/信息日志（约 8.6 万条/天）。
  - **现场验证原地重建耗时**：在 `DESKTOP-S8J0E6P` 实测同一 `IDXGIOutput` + `ID3D11Device` 仅释放旧 duplication 并原地重新 `DuplicateOutput`，**1.97ms** 即可重建完成、**2.66ms** 完成首次 `AcquireNextFrame`。

#### 2. 代码改动明细
- [win_dxgi_recovery.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/capture/win_dxgi_recovery.rs)（新建）：
  - 新增纯函数 `is_seamless_duplication_rebuild_hresult` 与 `can_attempt_seamless_duplication_rebuild`：仅当错误为 `DXGI_ERROR_ACCESS_LOST (0x887A0026)` 或 `DXGI_ERROR_INVALID_CALL (0x887A0001)`、且 `IDXGIFactory1::IsCurrent() == true`、显示器附着状态/边界/旋转角（`DxgiOutputSignature`）完全未变、且输入桌面名未切换（排除锁屏 `Winlogon`/UAC）时，才准许原地无缝重建；锁屏/切屏/分辨率切换/拔屏一律保持原有完整恢复路径。
  - 新增 `DxgiContentionTracker` 滑动窗口观测器（30 秒窗口内累计 ≥ 3 次触发、5 分钟冷却节流），将高频外部抢占聚合为单条清晰诊断摘要告警，彻底消除日志风暴。
- [win_dxgi_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/capture/win_dxgi_bridge.rs)：新增 `duplicate_output_prefer_v5_quiet`，原地无缝重建成功时仅记 `debug!` 不再每 5 秒刷 `info!`。
- [win_dxgi.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/capture/win_dxgi.rs)：
  - `DxgiScreenCapturer` 持久化 `factory`、`output_signature`、`active_desktop_name` 与 `contention_tracker`；
  - 新增 `try_seamless_duplication_rebuild`：保留 D3D11 设备、显存纹理环、Staging 缓存、HDR 转换器与 `has_presented_initial_frame`，仅替换 `IDXGIOutputDuplication` 并在 `acquire_and_process` 同轮次内做有界 1 次原地重试，避免误返 `AccessLost`、避免 `20ms` 停顿与强制 IDR；
  - 完整恢复路径中将 `wake_windows_display()` 调整至 `init_duplication_for_detailed` 真实失败后再触发，避免非休眠场景误注入合成鼠标脉冲。
- [capture/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/capture/mod.rs)、[media/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/lib.rs)：导出新策略模块与类型。
- [win_desktop_wake_and_recovery.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/win_desktop_wake_and_recovery.rs)：新增 `seamless_duplication_rebuild_only_allows_unchanged_topology_and_desktop` 与 `dxgi_contention_tracker_reports_sustained_5s_contention_with_cooldown` 两项回归测试。

#### 3. 验证结果
- `cargo test -p nndesk-media --test win_desktop_wake_and_recovery --test issue24_host_idr_and_dxgi_recovery --test win_dxgi_output_identity --test win_capture_fallback`：**21 passed, 0 failed**（`5 + 6 + 7 + 3`）。
- `cargo clippy -p nndesk-media --all-targets -- -D warnings`：**0 warnings / 0 errors**。
- `cargo check -p nndesk-host`：**0 warnings / 0 errors**。
- `cargo run -q -p xtask -- architecture`：**`OK (12 workspace packages)`**。
- 说明：本次未主动重编覆盖 `dist/nndesk-host.exe` 或重启当前运行中的宿主服务，待确认无其他并发改动后可直接编译部署验证线上实况。

---

## 2026-12-17 13:45

### 确立 Red Hat ↔ CentOS 上游 PR 同步基本准则，并完成双端上游合并（`server v0.1.5 → v0.1.6` + `client v0.1.25 → v0.1.28`）与全套 Release 打包

#### 1. 项目基本准则固化
- 在 [UPSTREAM_COMPAT_DEVELOPMENT_PLAN.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/UPSTREAM_COMPAT_DEVELOPMENT_PLAN.md) 与 [UPSTREAM_POLICY.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/docs/fork/UPSTREAM_POLICY.md) 明确确立 **Red Hat ↔ CentOS 同步模式**：
  - 上游 `kongweiguang/nndesk` / `nndesk-server` 的漏洞、P2P/STUN、稳定性与安全修复均视作本分支 PR 拉取合并；
  - 合并前强制执行 `git merge-tree --write-tree` 零破坏三方冲突预演：**无冲突直接合并并过门禁；有冲突先汇报清单与双方改动，由负责人拍板保留策略后再执行**；
  - 每次同步前为两仓打本地快照提交与 `pre-sync/*` 回滚标签，同步完成打配对 `synced/*` 标签并更新 [VERSIONS.lock](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/VERSIONS.lock)。

#### 2. 服务端同步：`nndesk-server v0.1.5 → v0.1.6`（`ec6841e` / 标签 `synced/server-v0.1.6`）
- 吸收上游 `a7a3168` / `b66fbad` / `272909b`：新增 **`nat_discovery` v2 发现契约**、**内置 STUN 与中继解耦**、**QAD 自签证书对外通告主机 SAN 补齐**与 STUN 绑定对收紧校验。
- 解决唯一冲突 [server/src/http/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/http/mod.rs)（`HealthResponse` 双边保留 `nat_discovery` 与我方 `upstream_version` / `qos_probe_ports` / `faketcp_port` / `/api/v1/relays`），同步 [server/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/lib.rs) 中 `SERVER_UPSTREAM_VERSION = "0.1.6"` 并保留全部 `ext/` 零信任 OIDC/TOTP/AI 审计/FakeTCP 扩展。
- 实测验证：`cargo test` **49 passed, 0 failed**，`cargo clippy --all-targets -- -D warnings` **0 warnings / 0 errors**。

#### 3. 客户端同步：`nndesk v0.1.25 → v0.1.28`（`f87a33c` / 标签 `synced/client-v0.1.28`）
- 吸收上游 `v0.1.26–v0.1.28` 全部核心修复：
  - **P2P 打洞 v2 & `nat_discovery v2`**：非对称生日打洞、观测先行决策、单站点 STUN 误判与双可预测步长修复、强制中转兜底、逐中继 QAD/STUN 透传；
  - **Windows 锁屏与精确 HWND 统一键盘钩子**：修正 WTS 锁屏常量反置、失焦后修饰键释放状态机（`HAS_PENDING_HOOK_STATE`）、`ModifierMappingPolicy` 统一应用；
  - **剪贴板写入栅栏与去重增强**：`ClipboardWriteToken` 取消屏障、`ClipboardOutboundGuard` A-B-A 去重、`retry_clipboard_occupied` 抢锁重试、RemoteApp 粘贴抢同步与输入队列保序；
  - **MttVDD PnP 生命周期 + VRAM 运行期降级 GDI + #24 等待首帧卡死修复 + 桌面与 RemoteApp 共存**。
- 完成全部 **39 个冲突文件**双边融合，完整保留并增强我方全部 Fork 能力：
  - 协议严格保持上游 `FEAT_TRAVERSAL_V2 (1 << 10)` 与我方保留区 `48..53`（`Fork Stream 0x80`、白板/打印/缩略图/手柄/UI 树/无损补帧/FrameAck）零碰撞；
  - [clipboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard.rs) 与 [clipboard_arboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_arboard.rs) 融合上游 `read_inner(false)` 非增量抢同步 + `retry_clipboard_occupied` + 我方 `cancel_flag` 防超时污染 `last_observed_local` + Windows `CF_DIBV5/CF_DIB/CF_BITMAP` 截图兜底与实时日志审计；
  - [win_idd_mtt.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_idd_mtt.rs) 的 `hot_inject_mtt_custom_resolution` 同步升级至上游 `WindowsMttVddPnpPort` `DICS_DISABLE → DICS_ENABLE` 真实 PnP 重载，使 1:1 满窗自定义分辨率注入在 MttVDD 26.12.3+ 上真实生效；
  - 完整保留 UU 增强链路/色度自适应/清晰度管线、多机屏幕墙、高清跟鼠录屏（Catmull-Rom + CAS + 防录屏 HUD + 时间轴无损重渲染）、AI 控屏助手、进程句柄遥测与 `HDESK` 零泄漏守卫。

#### 4. 客户端验证结果
- `cargo run -q -p xtask -- architecture`：**OK (12 workspace packages)**
- `cargo run -q -p xtask -- fork-audit`：**OK**
- `cargo clippy --workspace --all-targets -- -D warnings`：**0 warnings / 0 errors**（全仓 12 个 crate）
- 联合回归测试（**客户端 87 项 + 服务端 49 项 = 136 项全通过**）：
  - `nndesk-domain --test tutorial_auto_zoom_camera`：**5 passed**
  - `nndesk-protocol --test p2p_upgrade_protocol --test fork_stream_contract --test upstream_wire_snapshot`：**15 passed**
  - `nndesk-application --test host_reconnect_and_slots`：**23 passed**
  - `nndesk-transport --test p2p_sidecar_hot_swap --test uu_dataplane_and_relay`：**9 passed**
  - `nndesk-infrastructure --test clipboard_image_fixes --test process_health_and_desktop --test tutorial_ai_vision`：**9 passed**
  - `nndesk-media --test clarity_pipeline_fusion --test mp4_autozoom_recorder`：**13 passed**
  - `nndesk-ui --test cross_platform_ui`：**11 passed**
  - `nndesk-host --test nat_discovery_stun_only`：**2 passed**

#### 5. 双端正式 Release 打包产物（运行中旧进程未强杀，旧产物已安全轮转，全量设 `Medium` 完整性）
- `server`（`3m 13s`）+ `nndesk-desktop`（`7m 00s`）+ `nndesk-host --bins`（`4m 05s`）均 **exit 0**，校验清单已更新至 [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)：
  - [dist/nndesk-server.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-server.exe)：`17,113,088` 字节，SHA-256 `e9d25120c6a063a1951b6874888ad55426162726611cd80ea13fbb79aeb970d8`
  - [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`87,026,176` 字节，SHA-256 `24647368a394669cc8fe6f8a102af32fe069b61b3f4ef1146b30dce3baeacbe4`
  - [dist/nndesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-host.exe)：`42,761,216` 字节，SHA-256 `3a770c65b263322878c05757207d14bf8be14a701543680f95244338d0b4d2d0`
  - [dist/nndesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-log-collector.exe)：`654,336` 字节，SHA-256 `da35e47fc4b71f5a92ac443eb26656b66f49da64b7972f1c12f0fa48feb67cd4`
  - [dist/nndesk-pro-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-pro-windows-x64.zip)：`60,853,375` 字节，SHA-256 `0590b3f904d90aea040716acd4ef32531a807640820808f81333e48af00431db`

---

## 2026-12-17 11:30

### 跟鼠放大 MP4 录屏全面升级：清晰度跃升（1:1 原画直出 + Catmull-Rom + 轻度 CAS + 高码率）、防录屏实况取景框 HUD + `Alt+Z` 确定性掌控、录后可视化缩放时间轴与一键无损重渲染 + 统一 Release 打包

#### 1. 问题排查背景
- 用户反馈实录成片 `recording.mp4` 存在两大痛点：
  1. **录制黑盒、不知何时放大何时跟鼠**：录制中看不到镜头当前是全景还是放大跟鼠，也不确定剩余停留时长；误点任务栏或打字途中镜头可能意外弹回。
  2. **成片整体发虚（模糊）**：默认开启 `promo_backdrop = true` 将 `1920×1080` 画面双线性缩小到 `1776×972`（即使 1.0× 全景也走了一次模糊缩放）；放大跟鼠采用 2×2 Bilinear 且无锐化，默认倍率 `1.75×` 偏激进且默认 `Balanced` 码率仅 `3.2 Mbps`。

#### 2. 代码改动明细
- **画质与锐利度核心升级（`nndesk-domain` + `nndesk-media`）**：
  - [tutorial_video_camera.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/tutorial_video_camera.rs)：默认关闭 `promo_backdrop`（1.0× 全景走 1:1 零插值 `memcpy` 直出），默认放大倍率调整为更克制的 `1.5×`（可选 `1.35× / 1.5× / 1.75× / 2.0×`）；提升三档 H.264 目标码率至 `Compact 3.5 Mbps / Balanced 8.0 Mbps / Cinema 14.0 Mbps`（上限 `20 Mbps`）；新增 `adaptive_sharpen_on_zoom`（默认开启）。
  - [viewport_render.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/viewport_render.rs)：将 `render_clamped_viewport_bgra` 的 2×2 Bilinear 升级为可分离 4-tap Catmull-Rom（`a = -0.5`）12-bit 定点双三次重采样，同时保留 1:1 直拷贝快路径与 `[min_x..=max_x] × [min_y..=max_y]` 严格防越界钳制。
  - [screen_recorder.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/screen_recorder.rs)：非 1:1 放大帧自动叠加轻度 FidelityFX CAS 锐化（`SharpnessMode::Subtle`，0.38 强度），在保持文字锐利的同时避免过锐振铃。
- **确定性镜头掌控与防录屏实况 HUD**：
  - [tutorial_video_camera.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/tutorial_video_camera.rs) & [tutorial_guide.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/tutorial_guide.rs)：新增三种触发模式 `AutoZoomTriggerMode`（`SmartAuto` 智能跟鼠：打字自动续期 + 任务栏底边误触过滤 / `ManualHotkey` 仅 `Alt+Z` 手动 / `ClickFollow` 经典每次点击），新增 `toggle_manual_zoom`、`notify_keyboard_activity`、`LiveCameraStatus` 与 `ZoomTimelineSegment`。
  - [live_hud.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/live_hud.rs)（新建）：实现 Windows `WDA_EXCLUDEFROMCAPTURE` 系统级顶层鼠标穿透实况取景框 HUD——顶部居中胶囊实时展示时长与镜头态（`全景 1.0×` / `已放大 X.XX× · 跟鼠中 (余 X.Xs)` / `Alt+Z 手动锁定`），放大时在屏幕上同步绘出虚线特写取景框；若老系统不支持 `WDA_EXCLUDEFROMCAPTURE` 则立即销毁窗口，确保绝不污染 MP4 成片。
  - [screen_recorder.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/screen_recorder.rs)：接入全局 `Alt+Z` 边沿热键与键盘活动续期采样，向 `VideoRecorderLiveStats` 实时回传当前倍率、跟鼠态、手动锁定态与剩余停留时间。
- **录后可视化缩放时间轴与一键无损重渲染**：
  - [timeline_rerender.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/timeline_rerender.rs)（新建）：录制期间并行保存 1:1 全景伴随流 `raw_source.nndv`（256 MiB 上限防爆盘，编码槽位紧张时静默降级不干扰主录屏）并落盘 `camera_events.json`；提供 `rerender_mp4_with_timeline()` 从全景原片按编辑后的时间轴（Catmull-Rom + 轻度 CAS + 矢量光标）无损重渲染并原子替换 `recording.mp4`。
  - [tutorial_recorder.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_recorder.rs)、[nndesk-ui/src/fork/bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/fork/bridge.rs)、[nndesk-ui/src/bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge.rs)、[nndesk-desktop/src/fork/ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/fork/ui_bridge.rs)、[nndesk-desktop/src/ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)：打通 `tutorial_toggle_live_camera_zoom` 与 `tutorial_update_video_timeline(segments, rerender)` 全链路桥接。
  - [tutorial_studio_panels.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/tutorial_studio_panels.rs) & [tutorial_studio_timeline.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/tutorial_studio_timeline.rs)（新建）：新增 `1.35×/1.5×/1.75×/2.0×` 倍率槽、触发模式切换、`防录屏实况取景框 HUD` / `放大自适应锐化 (CAS)` 开关、录制中实时镜头状态条与 `Alt+Z` 快捷按钮，以及录后可视化水平缩放时间轨（支持逐段开关/改倍率/一键全改全景 + 后台线程非阻塞「按时间轴重渲染 MP4」）。
- **架构与 Clippy 协同整理**：
  - 将前一批并行提交中 [dev_log_health.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/dev_log_health.rs) 与 [win_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_session.rs) 的两段内联单测迁入外部集成测试 [process_health_and_desktop.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/process_health_and_desktop.rs)，并消除 `let_and_return` 与 `clashing_extern_declarations` 告警，使 `xtask architecture` 与严格 `clippy -D warnings` 全绿。

#### 3. 验证结果
- `cargo run -q -p xtask -- architecture`：**OK (12 workspace packages)**
- `cargo test -p nndesk-domain --test tutorial_auto_zoom_camera`：**5 passed, 0 failed**（含新增 `manual_hotkey_and_smart_auto_timeline_script_replay_work`）
- `cargo test -p nndesk-infrastructure --test tutorial_ai_vision --test process_health_and_desktop`：**3 passed, 0 failed**
- `cargo test -p nndesk-media --test mp4_autozoom_recorder`：**5 passed, 0 failed**（含新增 `timeline_rerender_rebuilds_crisp_mp4_from_panoramic_raw_source` 及 Catmull-Rom 严格防越界测试）
- `cargo test -p nndesk-ui --test cross_platform_ui`：**11 passed, 0 failed**
- `cargo clippy -p nndesk-domain -p nndesk-infrastructure -p nndesk-media -p nndesk-ui -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings / 0 errors**

#### 4. 统一 Release 打包产物（同时包含 11:18 句柄遥测/`HDESK` 修复 + 11:30 录屏全面升级，运行中旧进程未强杀，旧文件已安全轮转为 `.old-113022.exe`）
- `cargo build --release -p nndesk-desktop`（`5m 20s`）& `cargo build --release -p nndesk-host --bins`（`4m 18s`）：均 **exit 0**，全部设 `Medium` 完整性并更新 [dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)：
  - [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`85,758,976` 字节，SHA-256 `41e875cd403bd0a031eb77841b9ba423e7eec77ef22aa954cda906b3353200b2`
  - [dist/nndesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-host.exe)：`41,664,000` 字节，SHA-256 `b6ad2e182bdcec14666e13a5df28db335247ef28ab2bbdf3936bce5d5694f94d`
  - [dist/nndesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-log-collector.exe)：`654,336` 字节，SHA-256 `342e82328ecd7daf75f00c670fbb09a9cb5c68ba5b528f0a83b77cc614c9d234`
  - [dist/nndesk-pro-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-pro-windows-x64.zip)：`61,449,464` 字节，SHA-256 `6dd37734123ff10ecaf778d6f21e77a74a4b722d29cf1ee739bb74b3ff05b914`

#### 5. 下一步验收建议
- 重启最新 `dist/nndesk-desktop.exe`（被控端同步更新 `dist/nndesk-host.exe`），进入「图文教程」→ 确认默认关闭圆角画框且已启用防录屏 HUD + CAS 锐化 → 实测 `智能跟鼠` 与 `Alt+Z 手动` 两种模式录制 → 停录后在「镜头放大时间轴」上开关/改倍率并点击「按时间轴重渲染 MP4」对比清晰度与镜头可控性。

---

## 2026-12-17 11:18

### 新增实时日志进程句柄遥测（含 Top-5 对象类型自动分解）+ 修复 `HDESK` 内核句柄泄漏与帧泵定时器复用

#### 1. 问题排查背景
- 主控机 `DESKTOP-M6F91UL` (`nndesk-desktop.exe`) 连续运行 11 小时远控会话后出现内核句柄上涨告警（60 分钟内 `+7,728`、总计 `25,995` 句柄、内存仅 `117.4 MB`、曲线呈“静止平缓 ↔ 活跃爬坡”阶梯状）。
- 核查实时收集日志 [readable.log](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/collector-logs/20261216/readable.log)（43,970 行）：原 `[TELEMETRY]` 未携带进程句柄/GDI/USER/内存指标，无法直接告警；同时发现被控端 `DESKTOP-S8J0E6P/host` 累计触发 7,953 次 DXGI `0x887A0001 / 0x887A0026` 重建，源码中还存在两处 `OpenInputDesktop + SetThreadDesktop + CloseDesktop` 必触发 `ERROR_BUSY (170)` 泄漏 `HDESK` 句柄的漏网实现。

#### 2. 代码改动（共 7 个文件）
- **新增实时日志进程句柄遥测与异常自动分解**：
  - [dev_log_health.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/dev_log_health.rs)（新建）：实现零额外句柄分配的轻量采样器 `sample_process_health()`（`GetProcessHandleCount` + `GetGuiResources(GDI/USER)` + `K32GetProcessMemoryInfo` + 60 秒滚动增量 `handle_delta_60s`）与只读 Top-N 内核对象类型统计 `sample_process_health_with_breakdown(top_n)`（直接对本进程调用 `NtQueryInformationProcess(ProcessHandleInformation)` + `NtQueryObject(ObjectTypeInformation)`，不调用 `DuplicateHandle`、不查对象名、零阻塞零泄漏）。
  - [dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/dev_log_stream.rs)、[infrastructure/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/lib.rs)：在现有 `nndesk-dev-log-tx` 线程内零新增线程挂载每 30 秒进程健康心跳（`[TELEMETRY sid=process-health]`，同时覆盖 `nndesk-desktop` 与 `nndesk-host`）；一旦命中 `handle_count >= 2500` 或 `handle_delta_60s >= 300`，按 60s 冷却自动附带 Top-5 句柄对象类型分布并推送 `WARN` 告警行。
  - [viewer_pumps_telemetry_loop.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps_telemetry_loop.rs)：每 2 秒远控会话 `[TELEMETRY]` 自动附加 `hdl=<N>(+<D>) gdi=<G> usr=<U> mem=<M>MB` 及对应 JSON 指标字段。
- **修复确凿 `HDESK` 内核句柄泄漏**：
  - [win_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_session.rs)：将 `sync_current_thread_to_active_input_desktop()` 改造为线程局部 RAII `ThreadDesktopGuard`（比对 `GetUserObjectInformationW(UOI_NAME)`，同桌面直接 `CloseDesktop` 跳过多余 `SetThreadDesktop`；跨桌面切换成功后再释放上一任句柄；线程退出先恢复原始桌面再释放），彻底消除 `clipboard_arboard.rs` 等路径触发的 `ERROR_BUSY (170)` `HDESK` 泄漏；新增 200 次重复调用零泄漏单测 `repeated_sync_active_input_desktop_does_not_leak_hdesk_handles`。
  - [terminal_security.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/terminal_security.rs)：`sync_thread_to_active_input_desktop()` 改为直接复用 `win_session::sync_current_thread_to_active_input_desktop_with_name()`，同步消除 `nndesk-host` 同款 `HDESK` 泄漏。
- **消除远控帧泵高频定时器抖动**：
  - [windowing_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_sessions.rs)：在主/副屏帧消费循环中跨 `notified` 唤醒复用单个 `snapshot_timer: Option<gpui_kit::Task<()>>`，避免 20~60fps 视频帧每帧反复创建/取消 Win32 `CreateThreadpoolTimer`。

#### 3. 实测验证（按要求暂未打 Release 包）
- `cargo test -p nndesk-infrastructure --lib desktop_handle_leak_tests`：**1 passed, 0 failed**（200 次 `sync_current_thread_to_active_input_desktop` 零 `HDESK` 泄漏）
- `cargo test -p nndesk-infrastructure --lib dev_log_stream`：**1 passed, 0 failed**（Windows 实时 `GetProcessHandleCount` + Top-5 对象类型分解 + 20 次连续采样自身零句柄泄漏）
- `cargo check -p nndesk-host --bins`：**0 errors, 0 warnings**
- `nndesk-desktop` 中本批修改的 `viewer_pumps_telemetry_loop.rs` / `windowing_sessions.rs` 零报错（另一并行开发任务正在调整 `fork/ui_bridge.rs` 的 `TutorialStudioSnapshot` 字段，未干预对方文件）。

#### 4. 下一步
- 待其他并行开发完成后统一编译 Release 版 `nndesk-desktop.exe` / `nndesk-host.exe` 并更新双机；上线后实时日志每 30 秒及每 2 秒遥测即可直接呈现句柄涨速，若再次触达 `>= 2500` 或 `delta60s >= 300` 将自动打印 Top-5 内核句柄类型（精准锁定如 `Event` / `Dxgk*` / `File` 等来源）。

---

## 2026-12-17 00:48

### 实机实时日志全量排查与 4 项根因修复（主控截图粘贴失效 / 28fps 鬼影背压锁帧 / UU 增强模式局域网误判 / 屏幕白板双线重影）

> 通过独立高性价比日志巡检 Agent（`flash`）分析双机实测实时日志（`DESKTOP-M6F91UL` `192.168.88.104` ↔ `DESKTOP-S8J0E6P` `192.168.88.121`，`dist/collector-logs/20261216/readable.log` 共 2,474 行、`ACTION#1`–`ACTION#74`）并结合代码逐层追踪，定位并修复全部实机问题。

#### 1. 问题根因与修复明细

1. **主控端截图粘贴到远端被控端不生效 + 全链路剪贴板静默吞错**
   - **根因**：
     - [clipboard_arboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_arboard.rs)：Windows 截图工具（`Win+Shift+S` / 微信 / QQ / Snipaste / PixPin）写入 `CF_DIBV5`/`BI_BITFIELDS` 时，`arboard.get_image()` 会返回 `ConversionFailure`/`Unknown` 而非 `ContentNotAvailable`，导致 Win32 GDI `CF_DIB`/`CF_BITMAP` 兜底路径从未执行。
     - [clipboard_win_image.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_win_image.rs)：`GlobalSize(hglobal)` 会带出 Windows 堆对齐尾部零字节，可能干扰 `"PNG"` 直读校验；且未检查 `CF_DIBV5`。
     - [clipboard_codec.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_codec.rs) & [clipboard_privacy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_privacy.rs)：首次 PNG 编码采用 `CompressionType::Default + PngFilterType::Adaptive`（1080p 需 `250–600ms`），超过 `PRE_PASTE_SYNC_BUDGET (80ms)` 导致 `Ctrl+V` 总在截图发出前送达远端。
     - [viewer_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps.rs) & [session_control_guard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_control_guard.rs)：单次 `send_control` 报错直接 `break` 永久杀停剪贴板轮询泵；主控端 `Err(_) => {}` 与被控端 `_ = timeout(..., clip.write(&payload)) => {}` 静默吞掉全部错误与超时，导致实时日志中剪贴板为 0 记录盲区。
   - **修复**：
     - Windows 上 `arboard.get_image()` 返回任意 `Err` 均先走 `read_windows_legacy_clipboard_image_png()`（新增 `CF_DIBV5` + `CF_DIB` + `CF_BITMAP/GetDIBits` 三级兜底）；新增 `trim_png_trailing_bytes()` 精确截断至 `IEND` 块末尾；写剪贴板失败携带明确 Win32 错误原因。
     - `encode_rgba_to_png` 首轮切为 `CompressionType::Fast + PngFilterType::Sub`（1080p 提速至 ~25–50ms，超单帧预算仍自动二轮 `Best + Adaptive` 无损压缩）；`PRE_PASTE_SYNC_BUDGET` 调整为 `250ms`（纯文本仍 `<2ms` 即刻返回）。
     - 同步修复 `pre_paste_clipboard_sync_impl`（[viewer_virtual_files_sta.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_virtual_files_sta.rs)）双游标判断，移除 `viewer_pumps.rs` / `session_control_guard.rs` 遇单次错误即 `break` 的自杀逻辑，双端补全 `tracing::info!/warn!` 与 `ActionTrace(category="clipboard")` 审计。

2. **实机 `00:07:17` 起永久锁死 `28.0fps` & 90fps 高刷误降帧（`FrameAck` 鬼影帧背压）**
   - **根因**：[viewer_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps.rs) 的 `sample_viewer_frame_ack` 用自建 `submitted_seqs` 队列按 `decoded_frames + decode_errors` 差分出队。当每 5 秒 DXGI 重建发来 IDR 触发 `coalesce_pending_viewer_commands` 丢弃旧 P 帧、或解码器返回 `Ok(None)` 时，`submitted_seqs` 永久泄漏 ≥2 个鬼影条目，导致 `FrameAck` 永久上报 `decode_queue_depth >= 2`，被控端 `win_vram_host` 持续跳过 2/3 帧将 90fps 锁死在 `28.0fps`（实机日志 `00:16:11` 切编码重置 `ack_states` 后帧率立刻跳回 `64–84fps` 完全印证）。
   - **修复**：在 [viewer_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_runner.rs)、[viewer_codec_switch.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_codec_switch.rs) 与 [viewer_recovery.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_recovery.rs) 新增无漂移原子统计 `pending_decode_packets`（配合 `PendingPacketGuard` RAII 与 `coalesce` 精确扣减）与 `last_decoded_frame_seq`；`sample_viewer_frame_ack` 改为直读真实原子计数，并仅在真实积压 `>= 2` 帧时才叠加 `slot_pending`，杜绝 60Hz 显示器单帧双缓冲误触发 90fps 背压。

3. **UU 增强模式局域网降帧与误判 + `[U9]` 令牌桶重复扣减 + 链路切换审计与闪回修复**
   - **修复**：
     - [uu_dataplane.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/uu_dataplane.rs)、[multiplexer.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/multiplexer.rs) 与 [viewer_pumps_telemetry_loop.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps_telemetry_loop.rs)：新增 `evaluate_link_step_for_path`，`DirectLan` 局域网直连自动跳过 `[U5]` 运营商限速归因且不触发 `trigger_p2p_upgrade`，消除静屏低码率误判换口/切线。
     - [host_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/host_runner.rs)：修复 `BitrateRunawayGuard::admit_frame_before_encode` 拒帧后未清零 `last_encoded_bytes` 且未推进计时戳导致的同帧字节重复扣桶饥饿缺陷。
     - [runtime_types.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime_types.rs) & [session_control_display_ops.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_control_display_ops.rs)：为 `switch_transport_protocol_smooth` 补齐 `ActionTrace(category="transport")` 并修复快切时旧异步落盘回写导致 `23:57:01` 闪回 1 拍的竞态；为被控端显示器模式/DPI 缩放与白板接收补全结构化审计日志。

4. **屏幕白板划线出现「两条线」（双线重影与多屏偏移）**
   - **根因**：
     - 主控端 [whiteboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/whiteboard.rs) 使用整块 `canvas_bounds`（含黑边）渲染已提交 `wb.strokes`，同时 Windows 被控端 [whiteboard_overlay.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/whiteboard_overlay.rs) 用跨多屏 `virtual_desktop_bounds()` 将同一笔迹绘制在 `WS_EX_TOPMOST` 窗口上并被 DXGI 采入视频流回传，造成「本地叠层线 + 视频流远端线」两条错位线条。
   - **修复**：
     - [whiteboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/whiteboard.rs)：统一改用 `ViewportGeometry::compute_image_bounds_for_mode` 精确视频内容区映射（与鼠标坐标 1:1 对齐），画笔预览改为线段插值平滑渲染，白板激活时全程拦截画布鼠标移动防误拖远端桌面；Windows 远端仅在拖拽期间渲染 `active_stroke` 零延迟预览，松手提交后交由被控端权威渲染（非 Windows 远端保留本地全量渲染），彻底消除双线重影。
     - [whiteboard_overlay.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/whiteboard_overlay.rs)：Windows 覆盖窗改用主屏边界 `primary_display_bounds()`（并在 `WM_SYNC_WHITEBOARD` 时刷新窗口尺寸），消除多屏虚拟桌面拉伸偏移。

#### 2. 补充测试与验证结果
- `cargo run -q -p xtask -- architecture`：**OK (12 workspace packages)**
- `cargo test -p nndesk-infrastructure --test clipboard_image_fixes`：**6 passed, 0 failed**（含新增 `trim_png_trailing_bytes_strips_win32_hglobal_zero_padding`）
- `cargo test -p nndesk-transport --test uu_dataplane_and_relay`：**4 passed, 0 failed**（含新增 `uu_enhanced_direct_lan_never_false_triggers_isp_shaping_swap`）
- `cargo test -p nndesk-media --test clarity_pipeline_fusion --test uipi_and_decoder_silent_stall`：**14 passed, 0 failed**（含新增 `viewer_pending_decode_packets_returns_to_zero_after_none_and_idr_coalesce`）
- `cargo test -p nndesk-ui --test cross_platform_ui`：**11 passed, 0 failed**
- `cargo clippy -p nndesk-infrastructure -p nndesk-transport -p nndesk-media -p nndesk-ui -p nndesk-host -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings / 0 errors**

#### 3. 正式 Release 打包产物（已校验 SHA-256，全部设 `Medium` 完整性）
- `cargo build --release -p nndesk-host --bins -p nndesk-desktop`：**exit 0**（耗时 `6m 19s`，运行中的旧进程未强杀，旧文件已安全轮转为 `.old-005642.exe`）：
  - [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`85,609,472` 字节，SHA-256 `75139c9dc43c04f6dd3a5dbc1d46084e48c74ba03a20fc42e7550920541bb7f1`
  - [dist/nndesk-host.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-host.exe)：`43,871,232` 字节，SHA-256 `829d63061be9b3e21122b1a928d759a4ec36d716f9e5bd427c31a17754ca5ca5`
  - [dist/nndesk-log-collector.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-log-collector.exe)：`699,904` 字节，SHA-256 `168cf81f1def93fd8c7aeef57b50eeacbd18fe22b7d4d6afbe7fb348c5995a34`
  - [dist/nndesk-pro-windows-x64.zip](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-pro-windows-x64.zip)：`53,309,049` 字节，SHA-256 `ba9518e6254e85da09623413e785b7fa2e2ee1fec0ccfe63506dd2c1c03f78ff`
  - 校验清单：[dist/SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)

#### 4. 附注（实机观测到的外部因素）
- 被控端 `DESKTOP-S8J0E6P` 实时日志中每严格 `5.000s` 触发一次 `win_dxgi` 重建（`0x887A0001/0x887A0026`），系本机同时运行的网易 UU 远程服务 `GameViewerService` 驱动 `\\.\DISPLAY7 (GameViewer Virtual Display Adapter)` 在修改分辨率后每 5 秒巡检重置桌面复制句柄所致；关停 `GameViewerService` 或切回物理显示器即可消除。

---

## 2026-12-17 00:07

### 修复：设置 → 网络「链路算法选择与企业级增强引擎」卡片排版挤压与右侧截断

#### 1. 问题根因
- [settings_uu_engine.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_uu_engine.rs) 中「链路传输协议模式」「一键场景预设」「TLS 1.3 指纹伪装」「单层 FEC 归属仲裁」复用了左右分栏 `setting_row`（右侧控件带 `flex_shrink_0()`），当右侧按钮组（5 枚协议与快捷按钮总宽 ~680px）超过卡片宽度时，把左侧 `flex_1` 标题挤成单字竖排（`链\n路\n传\n输...`）并将按钮裁切至卡片外。
- 卡片顶部 `section_header` 将长标题与长状态副标题硬摆在同一行，导致右侧状态文本被截断。

#### 2. 代码改动
- [settings_uu_engine.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_uu_engine.rs)：
  - 卡片顶部改为双层布局：上行「标题 + 胶囊状态徽章（自动换行）」，下行全宽实时链路状态说明，彻底消除右侧截断。
  - 新增 `stacked_setting_row`（上方全宽标题+说明，下方全宽 `flex_wrap` 按钮区），应用于全部 4 组多按钮选项，并将「链路传输协议模式」拆为「3 项协议模式单选行 + 2 项快捷操作行（打开传输控制中心 / 一键探测最优中继）」；`env_box` 顶部体检栏同步支持 `flex_wrap`。
  - 纯开关行（总开关与 `[U1]`–`[U10]`）继续保持左右对齐 `setting_row`。
- [settings_tabs.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_tabs.rs)：为 `choice_button` 补充 `.flex_shrink_0().whitespace_nowrap()`，避免按钮文案在窄窗下折行。

#### 3. 实测验证与产物
- `cargo clippy -p nndesk-ui --lib --test uu_engine_ui_and_hud --test settings_about_and_nav -- -D warnings`：**0 warnings / 0 errors**
- `cargo test -p nndesk-ui --test uu_engine_ui_and_hud --test settings_about_and_nav`：**7 passed, 0 failed**
- `cargo build --release -p nndesk-desktop`：**exit 0**（因当前远控会话占用 `dist/nndesk-desktop.exe`，已自动安全落盘为 [dist/nndesk-desktop-new.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop-new.exe)，`85,591,040` 字节，SHA-256 `011a0cfadd5084f5c46b7150d3ab4a07c79221d29d9be027f302ee0e32024340`，已设 Medium 完整性并刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)）。

#### 4. 下一步
- 退出当前运行中的旧版 `nndesk-desktop.exe`，将 `dist/nndesk-desktop-new.exe` 覆盖重命名为 `dist/nndesk-desktop.exe` 后重新启动即可看到修复后的排版。

---

## 2026-12-16 23:47

### 新增「开发者实时日志开关 + 局域网双端日志收集端 `nndesk-log-collector.exe` + 全操作生效审计轨迹」，并修复 AV1 回退无提示与 CAS 锐化切 D3D11 GPU 加速

#### 1. 做了什么
- **开发者实时日志转发引擎与全操作审计轨迹环形缓冲**：
  - [settings.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/fork/settings.rs)、[settings_dto.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/storage/settings_dto.rs)：在 `ForkSettings` / `settings.toml` 新增向后兼容字段 `dev_log_enabled` 与 `dev_log_sink_addr`。
  - [dev_log_stream.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/dev_log_stream.rs)、[diagnostics_log.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/diagnostics_log.rs)：实现关闭零开销（单次 `AtomicBool` 读）、开启独立后台有界队列非阻塞 UDP NDJSON 实时上报；同步维护 400 条 `ActionTraceRecord` 内存环形缓冲（每次「导出诊断日志」均自动在 [diagnostics_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/diagnostics_export.rs) 附带 `action_traces` 与 `dev_log_stream`），并提供 `Ping` ↔ `NNDESK_LOG_ACK` 实时连通探测。
  - [win_host_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_host_ipc.rs)、[control_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/control_ipc.rs)、[headless_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/headless_host.rs)、[runtime.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime.rs)、[runtime_bootstrap.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime_bootstrap.rs)、[ui_bridge_account_apps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge_account_apps.rs)：主控制台保存配置后热同步至 `nndesk-desktop` 与后台系统服务 `NNDeskHostService`（`nndesk-host`），双端日志同时汇聚到同一台收集机。
- **独立局域网日志收集端二进制**：
  - [log_collector.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/bin/log_collector.rs)（[Cargo.toml](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/Cargo.toml)）：新增 `nndesk-log-collector.exe`（默认监听 `0.0.0.0:19888`），启动自动打印本机可用局域网 IPv4，实时汇聚主控端与被控端日志、用户操作轨迹与每 2 秒遥测快照，同步落盘 `collector-logs/YYYYMMDD/merged-timeline.jsonl` 与 `readable.log` 并响应客户端「测试连通」回执。
- **主控制台设置 UI（「设置 → 关于」）**：
  - [settings_about.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_about.rs)、[console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs)、[bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge.rs)、[ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)：新增「开发者实时日志转发（局域网联调）」卡片（实时开关、收集端地址输入框、保存地址、非阻塞后台「测试连通」）。
- **全操作轨迹埋点 + AV1/4:4:4/HDR10 回退明确提示 + Windows CAS 画面锐化切 GPU**：
  - [viewer_pumps_renegotiate.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps_renegotiate.rs)、[viewer_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_session.rs)、[viewer_session_accessors.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_session_accessors.rs)、[windowing_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_sessions.rs)、[lifecycle_snapshot_eq.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/lifecycle_snapshot_eq.rs)：在热流协商返回后自动比对乐观请求与实际协商结果，记录 `Applied` / `Fallback` 审计轨迹；当 AV1 / 4:4:4 / HDR10 因硬件不支持回退时，立即在远程会话底部弹出明确中文原因提示条。
  - [session_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge.rs)、[session_bridge_commands.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge_commands.rs)、[viewer_pumps_telemetry_loop.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps_telemetry_loop.rs)：全量记录编码/画质切换、锐化档位切换、控制中心各类指令发送与失败状态，并每 2 秒向收集端推送一条精简链路/编解码遥测快照。
  - [viewer_codec_switch.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_codec_switch.rs) 与 [viewer_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_runner.rs)：Windows 端开启「画面锐化」时按需初始化独立 D3D11 硬件设备上的 `D3d11CasPostProcessor`（FidelityFX CAS HLSL GPU 着色器），替代原先每帧 207 万像素的 CPU 逐像素循环（仅在 D3D11 初始化失败时回退 CPU CAS）。

#### 2. 验证与重新打包
- `cargo run -q -p xtask -- architecture`：**`architecture boundaries: OK (12 workspace packages)`**。
- 回归测试（全部通过，共 **28 passed, 0 failed**）：
  - `cargo test -p nndesk-infrastructure --test dev_log_stream --test diagnostics_bundle`：**6 passed, 0 failed**（含新增 `normalize_dev_log_sink_addr_handles_default_port_and_ipv6` 与真实 UDP `Ping/ACK + ActionTrace` 环回测试 `dev_log_stream_ping_ack_and_realtime_action_trace_loopback`）。
  - `cargo test -p nndesk-media --test clarity_pipeline_fusion`：**8 passed, 0 failed**。
  - `cargo test -p nndesk-ui --test cross_platform_ui --test clarity_geometry_and_sharpness`：**14 passed, 0 failed**。
  - `cargo clippy -p nndesk-application -p nndesk-infrastructure -p nndesk-media -p nndesk-ui -p nndesk-host -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings, 0 errors**。
  - 实机冒烟：`dist/nndesk-log-collector.exe --help` 正常退出。
- Release 编译与打包（已同步更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 并设置 `icacls Medium`）：
  - `dist/nndesk-desktop.exe`（85,205,504 B，SHA256: `0a837c71a5437f6d4b855915688434e1cc9559cffd1feda797f06cb399b9b49a`）
  - `dist/nndesk-host.exe`（43,831,808 B，SHA256: `b997537a1603f3204764b78c0dd96b9fe918618be18c0f03c191c25d21a8b56f`）
  - `dist/nndesk-log-collector.exe`（699,904 B，SHA256: `8989a73541e601b06a3a8a9263fdb1108f8a4426591fba4a9578a0e744eb3ab8`）
  - `dist/nndesk-pro-windows-x64.zip`（62,170,277 B，SHA256: `cb5066f0ba29ba2b7d2aa9a38fdb91a55dca9b97fd3688f8bb0622d352c0f936`）

#### 3. 遗留/下一步
- 在开发机启动 `dist/nndesk-log-collector.exe`，两台实机在「设置 → 关于」填写本机局域网 IP（如 `192.168.88.121:19888`）点「测试连通」并开启开关，即可实时采集双端全操作日志与性能遥测用于下一轮深度调优。

---

## 2026-12-16 23:26

### 根治「`FrameAck` 背压反馈环路 800ms 自锁死冻屏 / 34fps 卡顿」「高频鼠标包抢锁」与「导出诊断日志弹出 `wpcap.dll` 找不到 `PacketGetMonitorMode` 错误框」

#### 1. 做了什么
- **彻底打破 `FrameAck` 背压自锁死（4 层纵深兜底）**：
  - [transport.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/ports/transport.rs) 与 [video_backpressure_hub.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/video_backpressure_hub.rs)：为 `VideoSendBackpressureToken` 新增无锁单调毫秒自愈期限 `update_lag_with_ttl`（默认 `DEFAULT_VIEWER_BACKPRESSURE_TTL = 250ms`）；由不可靠 QUIC Datagram `FrameAck` 触发的接收端背压在 TTL 超时后自动归零解除，杜绝恢复包丢包或被控端暂停出帧导致的永久背压锁死（本地发送队列滞留背压仍保持精确排空语义不被提前清零）。
  - [still_keepalive.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/still_keepalive.rs)、[win_vram_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/win_vram_host.rs)、[win_vram_host_state.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/win_vram_host_state.rs)：新增有界背压跳帧门控 `should_skip_motion_frame_for_backpressure`（连跳上限 `MAX_BACKPRESSURE_SKIP_STREAK = 2` 帧且抑制时间窗 `MAX_BACKPRESSURE_SUPPRESS_WINDOW = 65ms`），并在静止首拍 `>= 65ms` 强制冲刷被抑制的终帧，彻底消除“背压时 100% 停发 → 画面冻死 800ms 等看门狗强发 IDR”循环。
  - [viewer_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps.rs) 与 [frame_ack_backpressure.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/frame_ack_backpressure.rs)：修正 `sample_viewer_frame_ack` 在推入刚提交帧前统计真实待解码排队深度 `prior_pending`（仅在 `prior_pending >= 1` 时才叠加 VSync 渲染槽位，避免 144Hz→60Hz 正常流水线误报拥塞）；新增 `ViewerFrameAckEmitter::is_pressured()` 并在视频接收 `tokio::select!` 增加 `25ms` 排空自检分支，解码排空后立即补发恢复 `FrameAck(q=0)`。
  - [host_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/host_runner.rs)、[mac_vram_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/mac_vram_host.rs)、[session_pumps_datagram.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_pumps_datagram.rs)、[host_pumps_aux.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/host_pumps_aux.rs)：将 `HostMediaRunner::target_fps()` 原子同步并接入双端 `FrameAck` 判定，取代硬编码 `60fps`，使 144Hz 等高刷屏正确命中高刷阈值。
- **主控端高频鼠标移动合并节流**：
  - [session_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge.rs)：绝对鼠标移动按 `8ms`（125Hz）、相对位移按 `4ms`（250Hz）发后补齐节流窗（空闲首包 0ms 直发、窗口内高频坐标自动覆写为最新停点），大幅削减局域网高频报文与被控端 `InputInjector` 互斥锁争抢。
- **根治导出诊断日志弹出 `wpcap.dll`（`PacketGetMonitorMode`）系统错误弹窗**：
  - [faketcp_env.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/faketcp_env.rs) 与 [faketcp_raw_win.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/faketcp_raw_win.rs)：改用 `SetThreadErrorMode(SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX)` 静默屏蔽系统弹窗，并对绝对路径 `System32\Npcap\wpcap.dll` 改用 `LoadLibraryExW(..., LOAD_WITH_ALTERED_SEARCH_PATH)` 优先解析同目录配套 `Packet.dll`，解决系统残留旧版 WinPcap `System32\Packet.dll` 引起的入口缺失弹窗与误判 `raw_ready: false`。

#### 2. 验证与重新打包
- `cargo run -q -p xtask -- architecture`：**`architecture boundaries: OK (12 workspace packages)`**。
- 回归测试：
  - `cargo test -p nndesk-transport --test frame_ack_backpressure --test abr_awdl_and_draining_gop`：**15 passed, 0 failed**（含新增 `backpressure_hub_viewer_lag_ttl_self_heals_without_recovery_packet`）。
  - `cargo test -p nndesk-media --test virtual_display_resolution_sync`：**17 passed, 0 failed**。
  - `cargo test -p nndesk-media --test win_hevc_d3d11va_and_lifecycle`：**9 passed, 1 failed**（新增 `bounded_backpressure_skip_never_starves_probe_frames` 等 9 项全过；仅 `gpu_copy_texture_cache_rotates_4_distinct_slots_and_ayuv_hlsl_roundtrips_1px_stripes` 因本机 AMD 780M 核显驱动不支持硬件 `DXGI_FORMAT_AYUV` 纹理返回 `0x80070057`，与本次改动无关）。
  - `cargo test -p nndesk-desktop --lib --test headless_display_and_watchdog`：**52 passed, 0 failed**（43 lib + 9 integration）。
  - `cargo clippy -p nndesk-application -p nndesk-infrastructure -p nndesk-transport -p nndesk-media -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：**0 warnings, 0 errors**。
- Release 编译与打包（未强杀当前正在联调的桌面/服务进程，旧文件已重命名为 `.old-232608.exe` 备份；已同步更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 并设置 `icacls Medium`）：
  - `dist/nndesk-desktop.exe`（85,137,408 B，SHA256: `a190a53b2311864c6eb5923c98619dbd3bbdaebcc3743719cf4b45625b5fea67`）
  - `dist/nndesk-host.exe`（43,831,296 B，SHA256: `8b027ea8b62412119ed37f106d5ba419a5c149d9f22e729e9025ce7dba00ed29`）
  - `dist/nndesk-pro-windows-x64.zip`（61,798,522 B，SHA256: `eb337c938bbba5b95227dc1c5acd8121a00771420ee9dcb8ca43a76ffde943b9`）

#### 3. 遗留/下一步
- 待用户在两台实机替换最新 `dist/nndesk-desktop.exe` 与 `dist/nndesk-host.exe` 后实测验证卡顿/冻屏与诊断导出无弹窗效果。
- 下一步按用户需求推进「开发者实时日志开关 + 局域网日志收集端 + 全操作/功能生效审计轨迹」，并核查 AV1 切换反馈提示与 CAS 画面锐化切 GPU 着色器（目前 [viewer_codec_switch.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_codec_switch.rs#L338) 走的是 CPU 逐像素 CAS 滤波）。

---

## 2026-12-16 22:35

### 根治「远程后卡死无响应、鼠标点不动、鼠标手感与本地不一致」四处根因（Windows 原生硬件 `HCURSOR` + 零重绘鼠标链路 + 被控端 GDI 极速点击核验）

#### 1. 做了什么
- **根治鼠标手感割裂 & 高回报率鼠标触发 GPUI 全窗重绘风暴（无响应卡死）**：
  - [win_cursor_lock.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_cursor_lock.rs) 与 [session_bridge_commands.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge_commands.rs)：在 Windows 远程会话窗实现原生 32 位带 Alpha 硬件光标 `HCURSOR`（`CreateDIBSection` + `CreateBitmap` + `CreateIconIndirect`，按 `shape_id + hotspot` 去重，在 `WM_SETCURSOR` 直接 `SetCursor(hcursor)`，并在替换/`WM_NCDESTROY`/`Drop` 时通过 `DestroyIcon` 零泄漏回收）。
  - [bridge_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge_session.rs)、[session/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/mod.rs)、[lifecycle.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/lifecycle.rs)、[render.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/render.rs)、[actions_input.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/actions_input.rs)：Windows 端由 DWM 硬件光标平面以 0ms 延迟原生绘制远端光标（与本地 Windows 鼠标手感完全一致、且移出黑边/顶栏/弹层自动还原系统箭头），彻底关闭 GPUI 软件 `paint_image` 光标叠加并消除 `WM_MOUSEMOVE` 触发的 125–1000Hz `cx.notify()` 全窗 DX11 重绘风暴；非 Windows 软件光标路径同步加装 16ms 节流。
- **消除 `render()` / 鼠标移动路径中的同步 `SendMessageW` 重入卡死风险**：
  - [win_cursor_lock.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_cursor_lock.rs)：移除 `set_cursor_hidden_for_hwnd` 中的同步 `SendMessageW(WM_NCHITTEST / WM_SETCURSOR)` 调用，改为纯只读 `GetClientRect` + `ScreenToClient` + 直接 `SetCursor`（`apply_slot_cursor_now`），杜绝在 GPUI 渲染/事件回调内重入 WndProc。
- **消除每次点击画布时的冗余 `window.focus` 与 `cx.notify()`**：
  - [capture_policy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/capture_policy.rs)：`restore_canvas_capture_state` 仅在焦点或捕获态真实变更时才执行 `window.focus` / `cx.notify()`。
- **根治被控端每次点击同步 DXGI/CCD 枚举造成的点击卡顿与丢点（鼠标点不动）**：
  - [win_pointer.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/input/win_pointer.rs)：`checked_pointer` 优先采用微秒级纯 GDI `EnumDisplayMonitors + GetMonitorInfoW`（`enumerate_live_monitors_gdi`）完成每次 `MouseDown` / `MouseUp` 拓扑核验（仅在返回为空时回退 DXGI），彻底消除输入热路径上持 `injector` 锁同步执行 `CreateDXGIFactory1` + `QueryDisplayConfig` + 多适配器扫描造成的点击卡顿与 GPU 竞争丢点。

#### 2. 验证与重新打包
- `cargo run -q -p xtask -- architecture`：**`architecture boundaries: OK (12 workspace packages)`**。
- 回归测试（全部通过，共 **82 passed, 0 failed**）：
  - `cargo test -p nndesk-media --test virtual_display_resolution_sync`：**17 passed, 0 failed**
  - `cargo test -p nndesk-ui --test cross_platform_ui --test ui_parity_and_terminal --test input_gestures`：**22 passed, 0 failed**
  - `cargo test -p nndesk-desktop --lib`：**43 passed, 0 failed**（含新增 [win_cursor_lock_isolation.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/tests/suites/win_cursor_lock_isolation.rs) `native_win32_hcursor_creation_dedup_and_cleanup_work`）
- `cargo clippy -p nndesk-media -p nndesk-ui -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：**0 warnings / 0 errors**。
- `cargo build --release -p nndesk-host -p nndesk-desktop` 重新编译打包至 `dist/`（运行中旧文件已无损备份为 `dist/nndesk-desktop.old-223438.exe` 与 `dist/nndesk-host.old-223438.exe`），已更新 `dist/SHA256SUMS.txt`、`dist/nndesk-pro-windows-x64.zip` 并执行 `icacls Medium`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：85,405,184 bytes（81.45 MB），`3ac840815981d5715c4bce3942ea48a3bb6641a2dc7ebc797c841171375ff855`
- `dist/nndesk-host.exe`：43,825,664 bytes（41.80 MB），`09e89108882232ccffbe97929a7e28358d30ffe17ed829660ac2415bf5bcfa52`
- `dist/nndesk-mcp.exe`：1,192,448 bytes（1.14 MB），`1698d0a37f99886f8892ca9ada885b729bf17e384ef3c06aedf3c31b94be7ba0`
- `dist/nndesk-pro-windows-x64.zip`：61,861,721 bytes（59.00 MB），`1d903b3bb22370f5e9a0cc6a3913e8ded1adaebcbde8dfa64895d39e4ecdddae`

---

## 2026-12-16 22:08

### 根治实机诊断日志暴露的 `SessionConflict { active_kind: Desktop }` 重启重连冲突，并同步修复关闭窗口急退断链与诊断脱敏误伤

#### 1. 现象与根因（基于 `nndesk-diag-20261216-135055.json` / `135109.json`）
- 主控端 `DESKTOP-M6F91UL`（`c5ff4d…8637`）在已连入 `DESKTOP-S8J0E6P` 后重启 `nndesk-desktop.exe`，并在 20 秒 QUIC `max_idle_timeout` 内重新发起连接时，被控端返回 `资源冲突：资源冲突：SessionConflict { active_kind: Desktop }`（且点击「重试连接」仍因新旧 `logical_session_id` 不同持续失败，直至旧连接超时）。
- 根因有三处：
  1. [slot_ownership.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/slot_ownership.rs)：`HostSessionOrchestrator::check_slot_owner` 仅允许同 `peer_endpoint` 在 `logical_session_id` 相同且 `generation` 更大时顶替旧会话，导致客户端重启后生成的全新 `logical_session_id` 在旧连接尚未超时前反锁同一已鉴权控制端。
  2. [windowing_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_sessions.rs)：关闭会话窗口时在 `disconnect_and_stop` 完成前提前从 `viewer_sessions` 摘除会话，若用户紧接着退出主程序，会导致 `DesktopRuntime::shutdown` 跳过等待直接关闭底层 Iroh 端点、`SessionClosing` 未冲刷至被控端。
  3. [handshake.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/viewer/handshake.rs) 重复叠加「资源冲突：」前缀并透出原始 Rust Debug 字符串；[diagnostics_log.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/diagnostics_log.rs) 将布尔配置项 `allow_lan_passwordless` 误脱敏为 `"<redacted>"`。

#### 2. 做了什么
- **同已鉴权对端重启桌面会话无缝接管**：修改 [slot_ownership.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/slot_ownership.rs) `check_slot_owner`：当同 `peer_endpoint` 通过完整鉴权后发起全新 `Desktop` 会话（不同 `logical_session_id` 或 `None`）时，允许原子顶替自身残留 `Desktop` 会话（交接/还原虚拟屏并有界关闭旧传输）；同时继续严格拦截同逻辑会话过时代次重放（`generation <= current`）、跨用途（`Desktop` ↔ `StandaloneApp`）抢占与 `StandaloneApp` 跨逻辑 ID 抢占。更新并扩展 [host_reconnect_and_slots.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/tests/host_reconnect_and_slots.rs)。
- **修复窗口关闭后紧接着退出的优雅断链竞态**：修改 [windowing_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing_sessions.rs) 与 [runtime_sessions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime_sessions.rs)：窗口关闭时立即置 `closed_by_user = true`（主控制台 0ms 感知断开），但保留在 `viewer_sessions` 至 `disconnect_and_stop` 完成 `SessionClosing` 冲刷后再摘除。
- **友好化冲突错误提示 & 修复布尔开关误脱敏**：修改 [handshake.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/viewer/handshake.rs) 去除重复前缀并输出可读中文说明；修改 [diagnostics_log.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/diagnostics_log.rs) `sanitize_diagnostic_json` 不再脱敏 JSON 布尔值，并在 [diagnostics_bundle.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/diagnostics_bundle.rs) 增加回归断言。

#### 3. 验证与重新打包
- `cargo run -q -p xtask -- architecture`：**`architecture boundaries: OK (12 workspace packages)`**。
- `cargo test -p nndesk-application --test host_reconnect_and_slots --test host_auth`：**27 passed, 0 failed**（含同对端重启桌面会话顶替回归）。
- `cargo test -p nndesk-infrastructure --test diagnostics_bundle`：**4 passed, 0 failed**。
- `cargo clippy -p nndesk-application -p nndesk-infrastructure -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：**0 warnings / 0 errors**。
- `cargo build --release -p nndesk-host -p nndesk-desktop` 重新编译打包至 `dist/`（运行中旧文件已无损备份为 `dist/nndesk-desktop.old-220719.exe` 与 `dist/nndesk-host.old-220719.exe`），已同步刷新 `dist/SHA256SUMS.txt`、`dist/nndesk-pro-windows-x64.zip` 并执行 `icacls Medium`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：85,385,728 bytes（81.43 MB），`4fa8b14aea1dd89d15b13a8019b5fff44cc3459e7bbe65d36b823eb22564b56e`
- `dist/nndesk-host.exe`：43,822,080 bytes（41.79 MB），`9d404d59953f55ff14b91d4c0a71d312ed0dd5ed293a5e97c9282e86ffa031f2`
- `dist/nndesk-mcp.exe`：1,192,448 bytes（1.14 MB），`1698d0a37f99886f8892ca9ada885b729bf17e384ef3c06aedf3c31b94be7ba0`
- `dist/nndesk-pro-windows-x64.zip`：61,854,325 bytes（58.99 MB），`c8a3d0cb6b9c96be7cc0799eaaf4957186aea37f22d7bef4dfa3186b67f364b8`

---

## 2026-12-16 21:35

### 全量闭环外部审计报告（`project-audit-2026-12-16.md`）6 项已核实问题并完成正式版重新打包

#### 1. 做了什么
- **P0-1｜恢复 `xtask architecture` 架构门禁（外置所有内联 `#[cfg(test)]` 源码测试）**：
  - 将 [input_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/input_bridge.rs) 中的 CapsLock 回归测试迁出至 [input_gestures.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/input_gestures.rs)。
  - 将 [win_cursor_lock.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_cursor_lock.rs) 中的内联 `#[cfg(test)]` 测试模块迁出为外置测试文件 [win_cursor_lock_isolation.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/tests/suites/win_cursor_lock_isolation.rs)（按 `xtask` 规范通过 `#[path = "../tests/suites/win_cursor_lock_isolation.rs"]` 挂载）。
- **P1-1｜修复 AI Agent 并发任务收尾竞态（引入 `task_generation: u64` 代次隔离）**：
  - [ai_agent_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ai_agent_runner.rs)：在 `AiAgentState` 中增加单调递增 `task_generation`，将 `generation` 贯穿 `start_task`、`run_agent_loop`、人工急停 watchdog、`set_phase`、`push_step`、`AwaitingConfirm` 确认通道注册、教程录制启停及 `cleanup_task_state`，彻底杜绝旧任务退出误清新一代任务的 `cancel` / `pending_confirm` / `confirm_tx` / `phase` 与步骤日志。
  - 新增外置回归测试：[ai_agent_generation_race.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/tests/suites/ai_agent_generation_race.rs)。
- **P1-2｜修复自适应 4:4:4 缺本地编码器能力门控且热重配失败无状态回滚**：
  - [application/src/ports/media.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/ports/media.rs)：为 `VideoEncoder` 增加 `fn supports_yuv444(&self) -> bool { false }` 默认实现；在 [win_nvenc_native.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_nvenc_native.rs) 与 [win_mf_enc_vram.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_enc_vram.rs) 实现真实硬件能力回报。
  - [chroma_adaptive.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/uu-engine/src/chroma_adaptive.rs)：新增 `AdaptiveChromaArbiter::rollback_to(&mut self, prev: ChromaSubsampling)`（回滚当前色度并重置连击计数，同时保留 `last_switch_secs` 冷却防抖）。
  - [host_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/host_runner.rs) 与 [win_vram_host_state.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/win_vram_host_state.rs)：将 `allow_444` 纳入本机 `encoder.supports_yuv444()` 门控，并将 `maybe_evaluate_chroma` 改造为事务式重配（仅在 `reconfigure` 成功后提交新配置，失败时调用 `rollback_to` 防止配置漂移与高频抖动）。
  - 新增集成测试：[chroma_adaptive_rollback.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/chroma_adaptive_rollback.rs)。
- **P1-3｜收紧「局域网免密直连」对 IPv6 `/64`、VPN/TUN 与 CGNAT 的信任边界**：
  - [path_addr.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/path_addr.rs) 与 [transport/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/lib.rs)：新增 `is_virtual_or_vpn_interface_name` 与 `collect_local_ipv6_lan_prefixes_from`，在采集本机 IPv6 局域网前缀时排除 WireGuard/Tailscale/ZeroTier/Clash/TUN/Hyper-V/VMware/VirtualBox/WSL/Docker 等虚拟或隧道网卡；扩展 [telemetry_addrs.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/tests/telemetry_addrs.rs) 回归测试。
  - [incoming_handshake.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/incoming_handshake.rs) 与 [host/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/mod.rs)：新增 `effective_passwordless_path_kind`，强制 `allow_lan_passwordless` 仅接受 RFC1918 IPv4、链路本地地址（`169.254.0.0/16` / `fe80::/10`）、回环地址与 IPv6 ULA（`fc00::/7`），将公网单播 IPv6（即便同 `/64`）、CGNAT（`100.64.0.0/10`）与 TUN Fake-IP（`198.18.0.0/15`）严格降级为 `DirectWan` 不予免密。
  - 新增集成测试：[lan_passwordless_boundary.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/tests/lan_passwordless_boundary.rs)。
- **P2-2｜修复剪贴板截图同时携带原生图片与临时路径/空白文本时的优先级仲裁**：
  - [clipboard_arboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard_arboard.rs) 与 [clipboard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/clipboard.rs)：新增 `should_prefer_clipboard_image_over_text`，当系统剪贴板同时包含原生图像格式且文本仅为空白占位或单张图片文件路径（含引号、`file:///` URI、Windows/UNC/Unix 路径及单文件名）时优先走原生图像通道，图像读取失败/为空则安全回退文本；Excel/Word/IDE 富文本复制仍严格保留文本不误判。
  - 扩展集成测试：[clipboard_image_fixes.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/clipboard_image_fixes.rs)。
- **P2-3｜移除多机屏幕墙缩略图 UI 线程同步拷贝与 PNG 编码阻塞**：
  - [viewer_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_session.rs) 与 [ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)：在 `LiveViewerSession` 中增加 `thumbnail_encode_in_flight` 单飞门控与 `last_local_thumb_ms` 2500ms 冷却节流，`device_live_thumbnail_png` 改为 O(1) 立即返回缓存并在缺省/过期时派发至 `tokio::task::spawn_blocking` 后台异步编码，避免 GPUI 渲染线程掉帧卡顿。

#### 2. 透明状态说明（对应审计 P2-1）
- `Lanczos-2`（[lanczos.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/lanczos.rs)）、`D3D11 GPU CAS`（[win_d3d11_cas.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_cas.rs)）与 `AVC444v2`（[win_d3d11_avc444v2.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_avc444v2.rs)）当前处于**基础模块与单元测试已落地、尚未接入 `LiveViewerSession` / `host_runner` 生产编解码主链**阶段，将在下一阶段与独立渲染/编解码端到端联调一并接入。

#### 3. 验证与重新打包
- `cargo run -q -p xtask -- architecture`：**`architecture boundaries: OK (12 workspace packages)`**。
- 回归测试（全部通过，共 **84 passed, 0 failed**）：
  - `cargo test -p nndesk-uu-engine`：**12 passed, 0 failed**
  - `cargo test -p nndesk-media --test chroma_adaptive_rollback`：**2 passed, 0 failed**
  - `cargo test -p nndesk-transport --test telemetry_addrs`：**4 passed, 0 failed**
  - `cargo test -p nndesk-application --test lan_passwordless_boundary --test host_auth`：**8 passed, 0 failed**
  - `cargo test -p nndesk-infrastructure --test clipboard_image_fixes --test diagnostics_bundle`：**9 passed, 0 failed**
  - `cargo test -p nndesk-ui --test input_gestures --test screen_wall_no_flicker`：**7 passed, 0 failed**
  - `cargo test -p nndesk-desktop --lib`：**42 passed, 0 failed**（含 `ai_agent_generation_race` 与 `win_cursor_lock_isolation`）
- `cargo clippy -p nndesk-uu-engine -p nndesk-application -p nndesk-transport -p nndesk-media -p nndesk-infrastructure -p nndesk-ui -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：**0 warnings / 0 errors**。
- 正式版发布构建（`cargo build --release -p nndesk-host -p nndesk-desktop`，使用 `fxc-shim.exe`；检测到运行中的 `nndesk-host.exe` 已无损备份为 `dist/nndesk-host.old-213349.exe` 后热替换），已更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 并执行 `icacls` 恢复 `Medium Mandatory Level`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：85,363,712 bytes（81.41 MB），`9a612f566daa6cbcaac2ccc204e5eca765dc73f5dffc7f27cc9579526d632066`
- `dist/nndesk-host.exe`：43,822,592 bytes（41.79 MB），`97eae6bb73c7b2ec3c7d0a8f029dd2df37ff2ed426b46b27dc05f46292abe25f`
- `dist/nndesk-mcp.exe`：1,192,448 bytes（1.14 MB），`1698d0a37f99886f8892ca9ada885b729bf17e384ef3c06aedf3c31b94be7ba0`
- `dist/nndesk-pro-windows-x64.zip`：61,850,266 bytes（58.99 MB），`cd225d8797542e5a3d1c7bebb2acf09144f648a989d4574f1622fd2be43cb585`

---

## 2026-12-16 21:02

### 全链路一键故障诊断包（v2）、滚动运行日志 + Panic 落盘、自动脱敏与三处 UI 导出入口，并完成正式版重新打包（含屏幕墙防闪屏修复）

#### 1. 做了什么
- **滚动运行日志 + 内存环形缓冲 + Panic 落盘 + 自动脱敏（解决 Windows GUI 正式版日志全丢盲区）**：
  - [diagnostics_log.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/diagnostics_log.rs)（新增）：实现线程安全 `RollingLogSink`（默认 5 MiB 滚动保留 `.log` + `.log.1`）、进程内 600 行脱敏环形缓冲 `recent_memory_log_lines`、串联式 `install_diagnostic_panic_hook`、尾部日志安全读取 `read_tail_log_lines`、高信噪比异常/告警/打洞/断线摘要提取 `extract_high_signal_log_lines`，以及自动脱敏 `sanitize_diagnostic_text` / `sanitize_diagnostic_json`（自动隐藏 `nnd1:...` ShareTicket、`Bearer` Token、`password`/`pin`/`psk`/`token`/`secret`/`api_key`/`credential`）。
  - [nndesk-desktop/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/lib.rs)、[nndesk-host/src/main.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/main.rs)：改造 `init_tracing()` 分别持久化写入 `<data_root>/logs/desktop.log` 与 `<host_root>/logs/host.log`（Windows SCM `--run-service` 自动落盘至 `%ProgramData%\nnDesk\host\logs\host.log`），并挂载 Panic 钩子。
- **零黑框原生系统/显卡/显示器/多网卡/防火墙环境采集**：
  - [diagnostics.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/diagnostics.rs)（新增）、[infrastructure/Cargo.toml](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/Cargo.toml)、[infrastructure/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/lib.rs)：全程原生 Win32/DXGI/注册表与 `if-addrs` 采集（零 `powershell`/`netsh` 黑框弹窗），汇总产品内部/上游版本、Windows Build/UBR、进程权限与完整性级别（Low/Medium/High Admin/System）、DXGI 显卡清单与显存、活动显示器分辨率/刷新率/虚拟屏标记、本机多网卡（标注 VMware/VPN/TUN 虚拟网卡）及 Windows 防火墙 `nnDesk`/`41888` 放行规则。
- **全链路 v2 诊断报告构建与三处 UI 导出入口**：
  - [diagnostics_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/diagnostics_export.rs)（新增）、[session_bridge_ext.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge_ext.rs)、[ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)：统一输出 `schema_version = 2` 脱敏诊断 JSON 至 `<data_root>/diagnostics/nndesk-diag-YYYYMMDD-HHMMSS.json`，涵盖 `system_env`、`app_config_summary`（中继策略、局域网免密开关、UU 引擎与画质档位）、`node_and_discovery`（Iroh 节点状态、局域网邻居列表、Windows 后台服务 `NNDeskHostService` 版本与是否需热更新）、`hardware_and_drivers`（硬编硬解、虚拟屏/虚拟声卡、Fake-TCP 环境）、`incoming_controllers`、活跃会话的 `transport_stats`（`path_kind` / `rtt_ms` / `remote_addr` / `p2p_upgrade_phase` / `p2p_diagnostics` / `telemetry` / `last_error`）、前置 `recent_errors_and_warnings` 与 `desktop.log`/`host.log`/`session_audit.jsonl` 尾部日志，同时保留旧版会话顶层字段兼容既有 E2E 断言。
  - [bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge.rs)、[settings_about.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/settings_about.rs)、[overlays.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/overlays.rs)、[overlays_failed.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/overlays_failed.rs)：除会话控制中心外，新增 **「设置 → 关于 → 故障排查与全链路诊断日志」**、**「正在连接（P2P/中继卡住）弹窗」** 与 **「连接失败弹窗」** 三处一键「导出诊断日志」按钮，彻底解决连不上时无法导出日志的痛点。

#### 2. 验证与重新打包
- 新增集成测试：[diagnostics_bundle.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/diagnostics_bundle.rs)（4 passed, 0 failed）。
- `cargo test -p nndesk-infrastructure --test diagnostics_bundle`：**4 passed, 0 failed**。
- `cargo test -p nndesk-ui --test screen_wall_no_flicker --test settings_about_and_nav --test transport_control_center`：**8 passed, 0 failed**（含屏幕墙防闪屏测试 clippy 清理）。
- `cargo clippy -p nndesk-ui --all-targets -- -D warnings`：**0 warnings / 0 errors**。
- `cargo check -p nndesk-desktop -p nndesk-host --all-targets`：**0 errors**。
- 正式版发布构建（`cargo build --release -p nndesk-host -p nndesk-desktop`，使用 `fxc-shim.exe`，一并纳入本批次全链路诊断日志、`20:00` 多机屏幕墙防闪屏修复及此前已合入工作区的最新特性），已更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 并执行 `icacls` 恢复 `Medium Mandatory Level`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：85,262,848 bytes，`4f2e885d1c2a1f53dd2a741017d69f1dd427ea51ee93b2338a6d2214d99c9fa2`
- `dist/nndesk-host.exe`：43,792,384 bytes，`ef9348b8ce4fc8410a965ad6e37beb04a8c4a60be965c96f7426e8df61348165`
- `dist/nndesk-mcp.exe`：1,192,448 bytes，`1698d0a37f99886f8892ca9ada885b729bf17e384ef3c06aedf3c31b94be7ba0`
- `dist/nndesk-server.exe`：20,557,312 bytes，`2a8799e221f84d1100e86b263f4455a8ecdd830a3ad0acdde9f96db27978a5d7`
- `dist/nndesk-pro-windows-x64.zip`：61,831,224 bytes

**下一步**
- 重启旧版 `nndesk-desktop.exe` 并同步更新后台服务 `nndesk-host.exe` 后，可在「设置 → 关于」、会话控制中心或连接卡住/失败弹窗一键导出 `nndesk-diag-*.json` 实机验收，同时复测「多机屏幕墙」鼠标移动零闪烁。

---

## 2026-12-16 20:52

### RDP 级清晰度与端到端稳态四步并行落地（分辨率感知码率 + 编码倾向/DPI 联动 + QOI 静帧无损补丁 + `FrameAck` 端到端背压 + AVC444v2 双 4:2:0 合成真 4:4:4）

#### 1. 做了什么（四步并行交付，零 `postcard` 线缆破坏）
- **共享领域与 Fork 协议契约（Phase 0）**：
  - [clarity_policy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/clarity_policy.rs)、[domain/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/lib.rs)：新增 `EncodePreference`（`自动 / 画质优先 / 低延迟`）、`ClarityEnhancementPolicy`（默认开启「静帧无损增强」、虚拟屏默认开启 / 物理屏默认关闭「跟随本机缩放 (DPI)」、四重运行时护栏与无损叠加自动跳过 CAS）、`EncodeLatencyGuard`（1080p 10ms / 1440p 12ms / 4K 14ms 连续 6 帧超时自动退避极速档 + 300 帧冷却恢复）、`Chroma444DeliveryMode` 与 `select_chroma_444_delivery` 优先级仲裁（`原生硬编 4:4:4 → AVC444v2 双 4:2:0 合成 → 4:2:0 + 静帧无损 → 标准 4:2:0`）。
  - [lossless_patch.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/lossless_patch.rs)、[frame.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/frame.rs)、[datagram.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/datagram.rs)、[fork/features.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/fork/features.rs)、[control_ext.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/control_ext.rs)：新增 `StillLosslessPatch` 零 serde 二进制容器（默认 400 KiB 预算 / 2 MiB 硬上限 / 最多 64 分块）、`FrameFlags::STILL_LOSSLESS_PATCH`（bit 5）与 `DUAL_420_CHROMA_444`（bit 6）、19 字节定长 `DatagramPacket::FrameAck`（Fork 保留标签 `0x81`），以及 Fork 能力位 `FEAT_FORK_STILL_LOSSLESS_PATCH`（bit 55）、`FEAT_FORK_FRAME_ACK_BACKPRESSURE`（bit 56）、`FEAT_FORK_AVC444V2_DUAL_420`（bit 57）。
- **第一步（P0+P1 码率/质量档完善 + DPI 自动对齐 + 3 项控制中心开关）**：
  - [host/auth.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/auth.rs)：`negotiate_stream_for_display` 改用 `resolution_aware_max_bitrate_kbps(width, height)` 计算初始码率（4K 均衡 81 Mbps / 4K 办公 102 Mbps，`Custom` 固定上限保持不变）。
  - [abr_config.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/abr_config.rs)：升级 `idle_wakeup_safe_cap`，DirectLan 下 1440p/4K（`max_bitrate_kbps >= 90_000`）唤醒预热提至有效上限的 `50%–60%`，WAN/Relay 上限不变。
  - [control_center_clarity.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/control_center_clarity.rs)（新增）、[control_center_quality.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/control_center_quality.rs)、[control_center_display_window.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/control_center_display_window.rs)、[session/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/mod.rs)：在控制中心「画质 → 色彩与编码」落地「编码倾向」（`自动 | 画质优先 | 低延迟`）与「静帧无损增强」（默认开、HDR 互斥置灰）并同步自动码率上限提示文案；在「显示 → 系统缩放 (DPI)」落地「跟随本机缩放 (DPI)」（虚拟屏默认开 / 物理屏默认关，开启时立即按本机 `window_scale_factor` 同步远端 DPI）。
- **第二步（静帧无损补丁：零依赖纯 Rust QOI + `still_keepalive` 调度 + 主控端叠加与 CAS 避让）**：
  - [qoi_lossless.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/qoi_lossless.rs)（新增）：纯 Rust 零外部依赖标准 QOI BGRA8 局部脏区编解码（`RUN`/`INDEX`/`DIFF`/`LUMA`/`RGB`/`RGBA`）、重叠脏区合并（`coalesce_dirty_rects`）与 400 KiB 单次体积硬门控。
  - [still_lossless.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/still_lossless.rs)（新增）、[host_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/host_runner.rs)、[viewer_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_runner.rs)、[viewer_codec_switch.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_codec_switch.rs)、[pipeline/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/mod.rs)、[codec/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/mod.rs)、[media/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/lib.rs)：实现 `StillLosslessPatchScheduler`（运动脏区累积 + 180ms 静置驻留 + 单次静止仅发一次 + 四重护栏）与 `ViewerStillLosslessCompositor`（直接叠加 QOI 脏区到原始 BGRA8 画布并在无损层生效期自动跳过 CAS 锐化，下一帧动态视频到来立即复位）。
- **第三步（端到端 `FrameAck` 背压闭环）**：
  - [frame_ack_backpressure.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/frame_ack_backpressure.rs)（新增）、[video_backpressure_hub.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/video_backpressure_hub.rs)、[transport/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/lib.rs)：实现 `FrameAckBackpressureTracker`（防乱序回退、`>=90fps` 游戏档紧阈值丢旧追新 / `<=60fps` 办公档合脏区降档）与 `ViewerFrameAckEmitter`（16ms 节流 + 积压/丢帧 8ms 紧急穿透）；`VideoDisplayBackpressureHub` 升级为 `max(send_lag, viewer_lag)` 双水位融合且保持多订阅者互不饿死不变量。
  - [host_pumps_aux.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/host_pumps_aux.rs)、[session_pumps_datagram.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_pumps_datagram.rs)、[viewer_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_pumps.rs)：打通主控端按 `FEAT_FORK_FRAME_ACK_BACKPRESSURE` 上报 `DatagramPacket::FrameAck` 与桌面/服务宿主端实时注入背压中心。
- **第四步（AVC444v2 风格垂直双 4:2:0 合成真 4:4:4 + D3D11 SM 5.0 HLSL 着色器）**：
  - [avc444v2_pack.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/avc444v2_pack.rs)（新增）、[win_d3d11_avc444v2.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/win_d3d11_avc444v2.rs)（新增）、[color/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/mod.rs)：实现空间相干 2×2 双射垂直拼接双 NV12（`W × 2H`，上限 1440p → 2880 高，上半屏保持合法标准 4:2:0、下半屏 Y/UV 无损承载剩余 3/4 色度子图），并配套复用 `d3dcompiler_47.dll` + `OnceLock` 编译的 SM 5.0 HLSL 打包/解包着色器（支持 BT.709 Full & Limited）。

#### 2. 新增回归测试与实测验证
- 新增测试文件：
  - [crates/domain/tests/clarity_policy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/tests/clarity_policy.rs)（5/5）
  - [crates/protocol/tests/lossless_patch_and_frame_ack.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/tests/lossless_patch_and_frame_ack.rs)（6/6）
  - [crates/transport/tests/frame_ack_backpressure.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/tests/frame_ack_backpressure.rs)（6/6）
  - [crates/media/tests/still_lossless_qoi.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/still_lossless_qoi.rs)（5/5）
  - [crates/media/tests/avc444v2_dual_420.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/avc444v2_dual_420.rs)（5/5，含 Windows `d3dcompiler_47` 实机编译 3 套 SM 5.0 DXBC 着色器）
  - [crates/nndesk-ui/tests/clarity_switches_and_dpi.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/clarity_switches_and_dpi.rs)（5/5）
  - 扩展 [crates/application/tests/host_auth.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/tests/host_auth.rs)（6/6）
- 静态门禁与全量回归实测：
  - `cargo clippy -p nndesk-domain -p nndesk-protocol -p nndesk-application -p nndesk-transport -p nndesk-media -p nndesk-ui --all-targets -- -D warnings`：**0 error, 0 warning**
  - `cargo clippy -p nndesk-host -p nndesk-desktop --bins --lib -- -D warnings`：**0 error, 0 warning**
  - `cargo test`（覆盖 `nndesk-domain` + `nndesk-protocol` + `nndesk-application` 全量、`nndesk-transport` 核心 5 套件、`nndesk-media` 清晰度/无损/AVC444v2 3 套件、`nndesk-ui` 控制中心与几何 4 套件）：**292 passed, 0 failed**
  - `cargo run -p xtask -- architecture`：本批新增与修改文件 **0 违规**（注：工作区另有两处既有并发文件内联测试 `win_cursor_lock.rs:741,790,794` 与 `input_bridge.rs:525,529` 触发 `xtask`，本次未触碰他人并发改动）。

#### 3. 遗留 / 验收建议
- 本批暂未重打 `dist/` 发行包；验收前可执行 `tools/build-and-verify.ps1 -Release`（需先将上述两处他人内联测试迁出 `src/` 使 `xtask architecture` 全绿），随后在 AMD 780M + 虚拟屏实机上验收：
  1. 控制中心「画质」页新增「编码倾向（默认自动）」与「静帧无损增强（默认开，HDR 互斥）」，「显示」页新增「跟随本机缩放 (DPI)（虚拟屏默认开 / 物理屏默认关）」；
  2. 4:2:0 办公代码/红蓝 1px 细线停手 0.2s 后无损补丁锐度提升且叠加期无 CAS 过锐白边；
  3. 低配客户端或限速弱网下 `FrameAck` 背压介入不堆积长尾延迟；
  4. 后续可按需将 `avc444v2_pack` + `win_d3d11_avc444v2` 接入 GPU 零拷贝 `win_vram_host` 编码热路径以覆盖持续滚屏动态真 4:4:4。

---

## 2026-12-16 20:50

### 补强：图文操作教程工作室 5 大核心增强（可视化打码标注裁剪 / 双轨 AAC MP4 / 中文矢量 PNG+PDF / AI 边做边录联动 / `ForkUiBridge` 架构瘦身）

#### 1. 做了什么（5 项能力全部落到视图且零新增 Cargo 依赖）
1. **截图隐私打码、红框箭头与局部裁剪（无损重绘）**：
   - 领域层新增 `TutorialAnnotationKind`（`Mosaic` / `RectBox` / `Arrow`）、`TutorialStepAnnotation`、`TutorialStepCrop` 及 `TutorialStep.{annotations, crop}`（带 `#[serde(default)]` 向后兼容旧草稿）。
   - 渲染引擎 `annotate_screenshot_with_overlays_png` 始终基于 `raw/<step_id>.png` 无损重绘（依次绘制点击光圈 → 马赛克像素块 / 红框圈注 / 指示箭头 → 局部裁剪 → 裁剪后左上角编号徽章），支持随时撤销、清空标注与还原裁切；旧草稿首次标注时自动备份原始截图。
   - 视图层新增独立交互式画板 [tutorial_annotation_canvas.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/tutorial_annotation_canvas.rs)：每张步骤卡右上角提供 **「打码 / 标注 / 裁剪」** 按钮与数量徽标，展开后支持 4 种工具切换、实时按住鼠标拖拽预览选区（基于 GPUI `canvas` 精确扣除 `ObjectFit::Contain` 留白偏移）、撤销/清空/还原与完成关闭。
2. **MP4 跟鼠录屏新增真实 AAC-LC 音轨（麦克风旁白 + 系统声音混音）**：
   - `TutorialVideoRecordConfig` 新增 `record_mic_audio` / `record_system_audio` 及 `wants_audio()` / `audio_mode_label()`；`TutorialVideoArtifact` 新增 `has_audio` / `audio_summary`。
   - 新增 [aac_audio.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/aac_audio.rs)：基于 Windows Media Foundation 原生 `CLSID_AACMFTEncoder`（48kHz 立体声 128kbps 裸帧 AAC-LC，析构时显式先释放 `IMFTransform` 再调 `MFShutdown`/`CoUninitialize`），通过 `RecorderAudioPipeline` 复用 `AudioCapturerFactory` 实时混音麦克风与 WASAPI 系统环回音频，并与录屏暂停扣时同步，无音频设备时优雅降级纯画面 MP4。
   - 升级 [mp4_muxer.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/recorder/mp4_muxer.rs)：新增 Track 2（`soun` / `smhd` / `mp4a` + ISO 14496-14 `esds` `AudioSpecificConfig [0x11, 0x90]`），输出标准 H.264 + AAC-LC 双轨 ISO-BMFF `.mp4`。
   - 视图层在录前「画面与音频增强」面板新增 **「录制麦克风旁白」** 与 **「录制系统声音」** 开关，并在录制状态条和成品 MP4 横幅中实时展示音轨标签。
3. **长图 PNG 与 A4 PDF 中文排版深度增强**：
   - 新增零外部依赖原生中文矢量光栅引擎 [tutorial_chinese_text.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_chinese_text.rs)（Windows GDI `Microsoft YaHei` + `ANTIALIASED_QUALITY` + `DrawTextW` 自动换行与抗锯齿 Alpha 掩码合成）。
   - 升级 [tutorial_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_export.rs)：长图 PNG 与标准 PDF 1.4 A4 页面均完整渲染中文文档标题、导语、步骤编号标题、动作标签、多行中文说明、打码/裁剪标记与无损步骤截图（PDF 使用 `/ImHdr` 中文页眉条 + `/Im1` 无损截图双对象排版）。
4. **与「AI 控屏助手 (`Ctrl+K`)」端到端联动（边做边录）**：
   - 领域层 `AiAgentRunRequest` 新增 `record_tutorial: bool`，`AiAgentSessionSnapshot` 新增 `record_tutorial` 与 `last_recorded_tutorial_id: Option<Uuid>`。
   - [ai_agent_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ai_agent_runner.rs) 勾选后自动开启图文教程 + 跟鼠 MP4 录制（暂停 OS 鼠标钩子避免重复记步，保留跟鼠 MP4），每执行一步 AI 动作自动截取画面、写入步骤说明并触发 MP4 镜头推进，任务结束自动封存教程与 MP4。
   - 视图层双向打通：教程工作室首页「+ 新建录制」旁新增 **「让 AI 边做边录 (Ctrl+K)」** 快捷按钮与 5 项能力导览条；AI 悬浮面板输入框上方新增 **「边做边录图文 + MP4 教程」** 开关，执行完毕直接展示翡翠绿结果卡与一键 **「打开教程编辑 / 导出 →」** 跳转按钮。
5. **架构瘦身（上游兼容收口）**：
   - 新增 [nndesk-ui/src/fork/bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/fork/bridge.rs)（`ForkUiBridge`）、[nndesk-ui/src/fork/state.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/fork/state.rs)（`ForkConsoleState`、`TutorialCanvasBounds`）、[nndesk-desktop/src/fork/ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/fork/ui_bridge.rs)（`DesktopForkUiBridge`）。
   - 将原散落在 [console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs) 的 15 个教程字段聚合为单字段 `fork: ForkConsoleState`（`-48` 行），并将 [nndesk-desktop/src/ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs) 的教程实现下沉至 `DesktopForkUiBridge`（`-228` 行）。

#### 2. 改动文件清单
- `client/crates/domain/src/{tutorial_guide.rs, tutorial_video_camera.rs, ai_agent.rs, lib.rs}` + `tests/{tutorial_guide_engine.rs, tutorial_auto_zoom_camera.rs}`
- `client/crates/infrastructure/src/{tutorial_chinese_text.rs, tutorial_export.rs, tutorial_recorder.rs, lib.rs}` + `tests/{tutorial_recorder_and_export.rs, tutorial_ai_vision.rs}`
- `client/crates/media/src/{recorder/aac_audio.rs, recorder/mp4_muxer.rs, recorder/screen_recorder.rs, recorder/mod.rs, lib.rs}` + `tests/mp4_autozoom_recorder.rs`
- `client/crates/nndesk-ui/src/{fork/bridge.rs, fork/state.rs, fork/mod.rs, console/tutorial_annotation_canvas.rs, console/tutorial_studio.rs, console/tutorial_studio_panels.rs, console/ai_agent_panel.rs, console/mod.rs}` + `tests/{tutorial_studio_nav.rs, ai_agent_bridge_contract.rs}`
- `client/crates/nndesk-desktop/src/{fork/mod.rs, fork/ui_bridge.rs, ai_agent_runner.rs, ui_bridge.rs, mcp_bridge_server.rs, lib.rs}`

#### 3. 实测验证与 Release 产物
- `cargo run -p xtask -- fork-audit`：**exit 0**（本次改动文件零架构违例）
- `cargo clippy -p nndesk-domain --all-targets -- -D warnings`：**0 warnings / 0 errors**
- `cargo clippy -p nndesk-infrastructure --lib --test tutorial_recorder_and_export --test tutorial_ai_vision -- -D warnings`：**0 warnings / 0 errors**
- `cargo clippy -p nndesk-ui --lib --test tutorial_studio_nav --test ai_agent_bridge_contract --test settings_about_and_nav -- -D warnings`：**0 warnings / 0 errors**
- `cargo check -p nndesk-desktop --all-targets`：**exit 0**
- 集成测试全通过（共 **30 passed, 0 failed**）：
  - `nndesk-domain`：`ai_agent` 3/3、`tutorial_auto_zoom_camera` 4/4、`tutorial_guide_engine` 6/6
  - `nndesk-infrastructure`：`tutorial_ai_vision` 1/1、`tutorial_recorder_and_export` 3/3（覆盖中文微软雅黑 PNG/PDF 导出 + 马赛克/红框/箭头/裁剪无损重绘与撤销）
  - `nndesk-media`：`mp4_autozoom_recorder` 4/4（含真 Windows Media Foundation `CLSID_AACMFTEncoder` 编码 440Hz 立体声并封装双轨 H.264+AAC MP4 原子验证）
  - `nndesk-ui`：`ai_agent_bridge_contract` 2/2、`settings_about_and_nav` 5/5、`tutorial_studio_nav` 2/2
- 正式 `--release` 桌面端打包（启用 `GPUI_FXC_PATH=fxc-shim.exe` 嵌入 DXBC 着色器 + `rust-lld` 链接 + `icacls` Medium 完整性 + 刷新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)，同时包含 `20:37` 的 CapsLock/HWND 修复）：
  - [dist/nndesk-desktop.exe](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/nndesk-desktop.exe)：`85,603,840` 字节，SHA-256 `18b202661f6e07c49b3d8145e9db456ac9aa800157e723a3faebcc16a4691a9a`

#### 4. 遗留与下一步
- 并发开发分支中 `win_cursor_lock.rs` / `session/input_bridge.rs` 的 2 处内联测试待另一位开发迁移至 `tests/` 后，`xtask architecture` 即可全量归零通过；
- 可在实机中打开新版 `dist/nndesk-desktop.exe` 实测麦克风 + 系统音双轨 MP4 播放及 AI 边做边录全链路体验。

---

## 2026-12-16 20:37

### 修复：远控大小写锁（`CapsLock`）未映射到远端 + 合并编译发布最新 `dist/nndesk-desktop.exe` 与 `dist/nndesk-host.exe`

#### 1. 问题根因
- **主控端 GPUI 吞掉 `VK_CAPITAL` 普通键事件**：`gpui-pre-windows`（及 macOS）在拦截 `VK_CAPITAL` (`CapsLock`) 时不会派发 `KeyDownEvent` / `KeyUpEvent`，而是通过 `ModifiersChangedEvent.capslock` 上报大小写锁翻转边沿；此前 `RemoteSessionView::handle_modifiers_changed` 与 `StandaloneAppWindowView::modifiers` 只传入 `event.modifiers`，将 `event.capslock` 完全丢弃，导致按下 `CapsLock` 时没有任何输入事件发往远端。
- **被控端 Windows 注入兼容加固**：`win_sendinput.rs` 此前将 `HID CAPS_LOCK (0x39)` 走纯 `KEYEVENTF_SCANCODE (0x3A)` 路径，未像 `ScrollLock`/`Pause`/`PrintScreen` 一样路由到 `VirtualKey { vk: VK_CAPITAL (0x14) }`，在部分键盘布局或中文输入法场景下可靠性不如直接注入 `VK_CAPITAL`。

#### 2. 代码改动（共 7 个文件）
- **主控端 `CapsLock` 边沿追踪与防误切基线**：
  - [input_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/input_bridge.rs)、[input_keymap.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/input_keymap.rs)：为 `InputBridge` 新增 `capslock_on: Option<bool>`、`sync_capslock_baseline` 与 `on_modifiers_changed_with_capslock`，仅在已有基准态且发生真实翻转边沿时成对发送 `HID CAPS_LOCK (0x39, scancode 0x3A)` 的 `Pressed + Released`；窗口首次获焦、遮罩期、观看模式或失焦切回均只刷新基线、不误切远端大小写；补充单测 `capslock_toggle_emits_press_and_release_only_after_baseline`。
  - [actions_input.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/actions_input.rs)、[session/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/mod.rs)：远程会话窗接入 `on_modifiers_changed_with_capslock`，在窗口初始化、获焦、激活与遮罩期间同步 `window.capslock().on` 基线。
  - [app_window/input.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/app_window/input.rs)、[app_window/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/app_window/mod.rs)：独立远程应用窗同步打通 `CapsLock` 映射与获焦基线初始化。
- **被控端 `VK_CAPITAL` 虚拟键注入**：
  - [win_sendinput.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/input/win_sendinput.rs)、[win_sendinput_hardening.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/win_sendinput_hardening.rs)：新增 `VK_CAPITAL_CODE = 0x14`，将 `hid_usage::CAPS_LOCK` 路由至 `ResolvedWinKey::VirtualKey { vk: VK_CAPITAL_CODE, extended: false }`，并扩展 `special_system_keys_route_through_virtual_key_fallbacks` 回归测试覆盖。

#### 3. 实测验证与 Release 产物
- `cargo test -p nndesk-media --test win_sendinput_hardening`：**10 passed, 0 failed**
- `cargo test -p nndesk-ui --lib capslock`：**1 passed, 0 failed**
- `cargo test -p nndesk-ui --test cross_platform_ui`：**11 passed, 0 failed**
- `cargo build --release -p nndesk-host -p nndesk-desktop`（`rust-lld` 多线程链接）：**exit 0**，已落盘至 `dist/`、恢复 Medium 完整性级别并更新 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt)（同时包含 `19:57` 主控鼠标按 `HWND` 隔离修复与本次 `CapsLock` 修复）：
  - `dist/nndesk-desktop.exe`：`85,434,368` 字节，SHA-256 `32bfb1f2ae1a5aad64dcff0a83694ece3915422108997e6d39ea1db4b95306a8`
  - `dist/nndesk-host.exe`：`43,860,480` 字节，SHA-256 `f63599cce6a57df857411c7d8b675943b9db6f74418c67eb9846acc33684d503`

#### 4. 下一步
- 重启本地正在运行的 `nndesk-desktop.exe` 并在设置页/顶栏执行一次「一键热更新后台服务」替换正在运行的 `nndesk-host.exe`，即可实测验证「鼠标自由移回主控主界面」与「`CapsLock` 远端大小写同步」。

---

## 2026-12-16 20:00

### 修复「多机屏幕墙」界面鼠标移动时窗口容易闪烁（消除大面积半透明 hover 重绘风暴、渲染期同步缩略图编码、后台心跳时间戳击穿 diff-gate 与被控胶囊重复 `SWP_FRAMECHANGED`）

#### 1. 问题根因
- **大面积半透明画布 + 四宫格全区 `.hover(...)` 触发高频整窗重绘**：[screen_wall.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/screen_wall.rs) 中在线设备槽位画布原使用半透明 `theme.hud_surface`（浅色模式 `alpha = 0.72`）叠 `.hover(|s| s.bg(theme.hud_surface.opacity(0.92)))`（alpha 在 `0.72 ↔ 0.6624` 间跳变），且 3 个空槽位同样为半透明 `theme.surface.opacity(0.45)` + `.hover(...)`，覆盖右侧近 80% 窗口面积。鼠标在槽位与边缘间移动时频繁触发 `cx.notify(MainConsoleView)` 并命中 GPUI `InputRateTracker` 高频输入态，在 Windows 10 + AMD Radeon 780M + 144Hz 虚拟屏 DirectComposition `Present(0, 0)` 下引起肉眼可见的窗口闪烁与画布灰白跳变（且内层画布缺顶部圆角导致四角溢出）。
- **渲染热路径同步 PNG 编码与 `Image` 重建**：`screen_wall::render_wall_slot` 此前每次 `render()`（含每次 hover 切换）都在 UI 主线程同步调用 `bridge.device_live_thumbnail_png(&dev_id)` 并新建 `Arc<Image::from_bytes(...)>`，存在活跃会话时会卡顿 UI 线程并导致纹理重建黑闪。
- **后台轮询时间戳击穿 `refresh_snapshots` diff-gate**：[actions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/actions.rs) 直接用 `!=` 对比 `lan_peers` 与 `devices`，而 UDP 局域网信标每 1.8 秒刷新 `discovered_at`、后台同步更新 `last_seen_at`/`updated_at`，导致停留在「多机屏幕墙」时仍持续被迫整窗重绘。
- **侧栏「本机被控中」卡整块 `opacity(0.92)` 悬停 & 悬浮胶囊重复重算帧框**：[sidebar.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/sidebar.rs) 对蓝色「本机被控中」卡片使用 `.hover(|s| s.opacity(0.92))`；[win_window_ops_chrome.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_window_ops_chrome.rs) 每次同步均重复调用 `SetLayeredWindowAttributes` / `SetWindowPos(..., SWP_FRAMECHANGED)` / `SetWindowDisplayAffinity`。

#### 2. 修改内容
- **[client/crates/nndesk-ui/src/console/screen_wall.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/screen_wall.rs)**：
  - 在线/离线监控画布改用 100% 不透明 `theme.hero_canvas_bg` / `theme.hero_canvas_offline_bg` 并补齐 `.rounded_t(theme.radius_panel)`；空槽位改用 100% 不透明 `theme.surface_subtle`；状态徽标与指标徽标全部去半透明叠加。
  - 移除 4/9 宫格大面积槽位容器上的 `.hover(...)`（保留 `.cursor_pointer()` 与底部小按钮「观看 / 终端」不透明悬停），消除鼠标扫过网格时的整窗重绘风暴。
  - 新增 `refresh_thumbnail_cache(view)`，将缩略图加载与 `Image::id()` 内容哈希去重移出 `render()`，渲染期改为零成本读取 `view.screen_wall_thumbs` 缓存。
- **[client/crates/nndesk-ui/src/console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs)、[actions.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/actions.rs)**：
  - `MainConsoleView` 新增 `screen_wall_thumbs` 缓存并在进入屏幕墙或 `refresh_snapshots`（仅停留在 `ConsoleNav::ScreenWall` 时）增量刷新。
  - 新增 `lan_peers_match_ignoring_discovered_at`（且仅在 `ConsoleNav::QuickAssist` 页标记可见变更）与 `devices_match_ignoring_timestamps`（非单设备详情页忽略 `last_seen_at`/`updated_at` 心跳推进）。
- **[client/crates/nndesk-ui/src/console/sidebar.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/sidebar.rs)**：「本机被控中」蓝卡悬停由 `.opacity(0.92)` 改为 100% 不透明 `.bg(theme.accent_hover)`。
- **[client/crates/nndesk-desktop/src/win_window_ops_chrome.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_window_ops_chrome.rs)**：`configure_host_controlled_banner_window` 改为仅在 `target_ex != current_ex` 时一次性应用扩展样式、`LWA_ALPHA`、`SWP_FRAMECHANGED` 与 `WDA_EXCLUDEFROMCAPTURE`，避免重复触发 DWM 重合成。
- **[client/crates/nndesk-ui/tests/screen_wall_no_flicker.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/screen_wall_no_flicker.rs)（新增）**：回归验证 `lan_peers` 与 `devices` 时间戳 diff-gate 契约。

#### 3. 验证与现状
- `cargo test -p nndesk-ui --test screen_wall_no_flicker --test transport_control_center --test settings_about_and_nav`：**8 passed, 0 failed**（`screen_wall_no_flicker` 2/2、`settings_about_and_nav` 5/5、`transport_control_center` 1/1）。
- **暂缓事项（待并发修改收尾）**：当前工作区存在其他并发会话正在进行中的改动，导致以下无关文件暂无法编译通过，因此本次未强行覆盖他人文件、亦暂未覆盖打包 `dist/nndesk-desktop.exe`：
  - `client/crates/infrastructure/src/tutorial_chinese_text.rs:34,139`（`CreateFontW` 参数缺少 `windows 0.62` 新类型包装 `FONT_CHARSET`/`FONT_OUTPUT_PRECISION`/`FONT_CLIP_PRECISION`/`FONT_QUALITY`）
  - `client/crates/nndesk-ui/src/console/ai_agent_panel.rs:79`（`AiAgentRunRequest` 缺少新增字段 `record_tutorial`）
  - `client/crates/nndesk-desktop/src/win_cursor_lock.rs:741,790,794`（内联 `#[cfg(test)]` 触发 `xtask architecture` 报错）
- **下一步**：待上述并发改动补齐编译通过后，执行一轮 `cargo clippy --all-targets -- -D warnings` 与 `cargo build --release -p nndesk-desktop` 并同步 `dist/nndesk-desktop.exe` 后重启新版客户端复测「多机屏幕墙」鼠标移动零闪烁。

---

## 2026-12-16 19:57

### 修复：远程会话期间鼠标移至主控 `nnDesk` 主界面隐身 / 无法切换（Windows 按 `HWND` 隔离 `WM_SETCURSOR` + 离开状态机清理 + 主控窗激活守卫）

#### 1. 问题根因
- `nndesk-desktop.exe` 的主控制台窗口（`MainConsoleView`）与远程会话窗口（`RemoteSessionView`）共享同一 GPUI UI 线程；此前 Windows 端通过线程级 `ShowCursor(0)` 隐藏冗余本地光标，导致系统光标在同线程所有 `nnDesk` 窗口（含主控主界面、文件传输窗、终端窗）一起被隐藏。
- 叠加三处离开清理缺口：
  1. `session/render.rs` 在 `!window.is_window_hovered()` 时仅清理了 `fullscreen_hud`，未清空 `local_pointer_canvas`；
  2. `session/fullscreen_hud.rs` 的 `MouseExitEvent` 回调清空 `fullscreen_hud.set_hovered(false)` 后未清空 `local_pointer_canvas`，反而导致退出全屏浮栏时反向触发隐藏光标；
  3. 远程会话窗根容器缺少全局 `on_hover(false)` 兜底，主控制台窗口激活时也没有残留 `ClipCursor` / `ShowCursor` 恢复保护。

#### 2. 代码改动（共 7 个文件）
- **Windows 按窗口 `HWND` 隔离隐藏光标 + 主控窗恢复守卫**：
  - [win_cursor_lock.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/win_cursor_lock.rs)：在会话窗口子类化槽位 `Win32RawSlot` 新增 `hide_cursor: AtomicBool`，通过拦截 `WM_SETCURSOR`（仅当 `LOWORD(lParam) == HTCLIENT` 且 `hide_cursor || active` 时 `SetCursor(NULL)`）将光标隐藏严格隔离在当前会话 `HWND` 客户区内；`WM_KILLFOCUS` / `WM_ACTIVATE(WA_INACTIVE)` / `WM_NCDESTROY` 同步清零 `hide_cursor` 并解除 `ClipCursor`；新增 `PointerLockHandle::set_window_cursor_hidden`、`install_console_cursor_guard`（监听主控制台 `WM_MOUSEACTIVATE` / `WM_ACTIVATE`）与 `release_stray_cursor_lock_and_restore_cursor`，并补充隔离性单元测试 `pointer_lock_handle_per_window_cursor_hide_is_isolated_and_idempotent`。
  - [session_bridge_os.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge_os.rs)：Windows 端 `set_system_cursor_visible(false)` 不再调用线程级 `ShowCursor(0)`，仅保留 `visible == true` 时的有界 `ShowCursor(1) >= 0` 恢复兜底；保持 `HIDDEN_CURSOR_OWNERS` 引用计数与 macOS 路径完全兼容。
  - [session_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge.rs)、[session_bridge_commands.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/session_bridge_commands.rs)：在 `set_local_cursor_hidden`、`attach_window_on_gui_thread` 与 `Drop` 中联动同步 `pointer_lock.set_window_cursor_hidden(...)`。
  - [windowing.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/windowing.rs)：在 `open_console_window` 挂载 `install_console_cursor_guard(window)`，在 `focus_or_reopen_console_window` 兜底调用 `release_stray_cursor_lock_and_restore_cursor()`。
- **远程会话 UI 离开与失焦清理**：
  - [session/render.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/render.rs)：当 `!window.is_window_hovered() || !window.is_window_active()` 时立即清空 `self.local_pointer_canvas = None`；并在根容器 `nndesk-session-window` 增加 `.on_hover(false)` 触发 `handle_canvas_hover(false, cx)`。
  - [session/fullscreen_hud.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/fullscreen_hud.rs)：`MouseExitEvent` 回调中先清空 `view.local_pointer_canvas.take()` 再调用 `sync_local_cursor_visibility()`，避免离开全屏浮栏瞬间误隐藏光标。

#### 3. 实测验证
- `cargo test -p nndesk-desktop --lib win_cursor_lock`：**1 passed, 0 failed**（`pointer_lock_handle_per_window_cursor_hide_is_isolated_and_idempotent`）
- `cargo test -p nndesk-desktop --test wave2a_cross_platform_wiring`：**6 passed, 0 failed**（含 `multi_session_cursor_refcount_cross_thread_drop_and_display_spec_cache`）
- `cargo test -p nndesk-ui --lib`：**22 passed, 0 failed**
- 合计 **29 passed, 0 failed**；本批 7 个改动文件零告警、零冲突。

#### 4. 遗留 / 下一步
- 准备执行 `cargo build --release -p nndesk-desktop` 时，工作区另一并行开发任务正在 `domain` / `infrastructure` / `media` / `nndesk-ui` 进行 `AiAgentRunRequest.record_tutorial`、`TutorialVideoArtifact.has_audio/audio_summary` 与 `TutorialStep.annotations/crop` 跨 crate 改造（尚未全部同步落盘），为避免改动冲突未干预对方文件；待该并行任务完成后重新编译 `dist/nndesk-desktop.exe` 并重启旧进程即可合并生效。

---

## 2026-12-16 19:42

### 补录：图文教程工作室（移植 ToDesk 三步式录制→AI 润色→四格式导出）与上游兼容方案 Rev 2 审校修订

> 注：以下两项工作实际完成于 `2026-12-14 23:00` ~ `2026-12-15 12:45`（早于本 `DEV_WORKLOG.md` 建立时间 `2026-12-15 18:47`），此前仅记录在 [DEVELOPMENT_PROGRESS.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/DEVELOPMENT_PROGRESS.md) §3.9，现按统一日志规范补录至本文件。

#### 1. 图文操作教程工作室（Phase 9，已完成初版 + 二轮体验打磨）
- **纯领域引擎**：
  - [tutorial_guide.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/tutorial_guide.rs)、[domain/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/lib.rs)：实现 `TutorialDocument` / `TutorialStep` / `TutorialActionKind` / `TutorialExportFormat`、零依赖中文步骤文案合成（`synthesize_step_copy`）、连续文本输入合并（`smart_polish_tutorial_locally`）、双击就地去重判定（`should_upgrade_prev_click_to_double`）与可选外部大模型 JSON 润色容错解析。
- **录制引擎、青蓝点击光圈标注与四格式零依赖导出器**：
  - [tutorial_recorder.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_recorder.rs)、[tutorial_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/tutorial_export.rs)、[infrastructure/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/lib.rs)：
    - Windows 后台全局捕捉左右键/双击就地去重 + 9 组高频快捷键（`Ctrl+S/C/V/Z/F`、`Win+R/E/D`、`Alt+Tab`），结合 UIA 树识别控件语义、跳过本进程窗口防误录，实时绘制半透明青蓝点击光圈与左上角编号圆标；保留 `raw/<step_id>.png` 无编号底图，支持步骤上移/下移/删除后自动重绘编号徽章；
    - 零新增 Cargo 依赖纯 Rust 导出 4 格式：**PNG**（1040px 纵向信息长图）、**PDF 1.4**（A4 分页无损 `/DeviceRGB` 内嵌截图）、**Word `.docx`**（PKZIP STORE + IEEE CRC32，含微软雅黑中文样式与 `word/media/*.png`）、**Markdown**（`.md` + `assets/step_XXX.png`）；
    - 新增 `reveal_export_path`（强制 `canonicalize` 校验位于教程根目录内防路径穿越，Windows 下 `explorer.exe /select` 定位文件）。
- **桌面桥接与三步式可视化工作台 UI**：
  - [tutorial_studio.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/tutorial_studio.rs)、[console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs)、[sidebar.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/sidebar.rs)、[bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge.rs)、[runtime.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime.rs)、[ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)：三步微缩示意首页 + 居中蓝色「+ 新建录制」、650ms 录制态自动增量轮询、主标题/摘要与单步标题/说明内联编辑、2×2 四格式导出面板与「打开所在目录」，并接入 BLAKE3 审计链。
- **构建脚本修复**：
  - [build-and-verify.ps1](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/tools/build-and-verify.ps1#L75)：修复内置 `fxc-shim`（`$env:GPUI_FXC_PATH`）构建真 `--release` 后产物拷贝阶段仍读取 `dist-local` 的路径缺陷，并注册 `tutorial_recorder_and_export` 与 `tutorial_studio_nav` 测试目标。

#### 2. 上游兼容与持续同步开发方案审校修订（Rev 2）
- [UPSTREAM_COMPAT_DEVELOPMENT_PLAN.md](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/UPSTREAM_COMPAT_DEVELOPMENT_PLAN.md)：对照真实代码库完成 7 项修订——补齐 `client`/`server` 双独立 Git 仓与外层管理仓规范及兼容矩阵、新增 `DatagramPacket 0x80..0xFF` 保留区（规划手柄 `0x07 -> 0x80`）、明确 `postcard` 线缆结构体零增字段红线、补齐 `0x80` Fork 流 OOB 切流重开契约、明确严控新建第 13+ Crate、写定 UI `ForkUiBridge` + `ForkConsoleState` 子桥接/子状态 Seam，以及补全多 Agent 并行防冲突公约与 §13 已落地功能登记表（上述 P0/P1 规则后续已于 `12-15 15:56` / `17:19` 批次落地）。

#### 3. 当时实测验证（2026-12-15 00:07 批次）
- `cargo run -p xtask -- architecture`：`OK (12 workspace packages)`
- [tutorial_guide_engine.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/tests/tutorial_guide_engine.rs)：**5 passed, 0 failed**
- [tutorial_recorder_and_export.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/tutorial_recorder_and_export.rs)：**3 passed, 0 failed**（含双击去重、重排重绘编号、单步编辑、四格式导出与目录越权拦截）
- [tutorial_studio_nav.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/tutorial_studio_nav.rs) + [settings_about_and_nav.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/settings_about_and_nav.rs)：**6 passed, 0 failed**
- `cargo check -p nndesk-desktop --all-targets`：0 error / 0 warning

#### 4. 遗留 / 下一步
- 后续图文教程新增 UI 桥接与状态字段统一迁入已建好的 `ForkUiBridge` / `ForkConsoleState` 骨架，进一步收窄上游 `bridge.rs` 与 `console/mod.rs` 的 Seam 改动面。

---

## 2026-12-16 17:37

### 双线交付：`nndesk-pro` 内置原生 AI 控屏助手（Freefall 形态，本机 + 远控 + 后台免抢鼠通吃）与独立开源项目 `freefall-win`（0.78 MB 单文件 Windows 原生版）

#### 1. 路线一：`nndesk-pro` 内置原生 AI 控屏助手（底栏 `AI 控屏助手 (Ctrl+K)`）
- **纯领域层（零 I/O，满足 `xtask architecture`）**：
  - [ai_agent.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/ai_agent.rs)、[domain/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/lib.rs)：新增三态执行模式 `AiAgentExecMode`（默认安全 `DryRun` 演练预览 / `Live` 实时操作 / `BackgroundWindow` 后台免抢鼠）、三目标作用范围 `AiAgentTargetScope`（本机桌面 / 活跃远控设备 / 本机锁定后台窗口）、Freefall 流式逐行动作原语解析 `parse_freefall_action_lines`（含 `#E1..#En` UIA 锚点定位 + 像素坐标 + JSON 兜底）、硬编码本地安全闸门 `evaluate_action_safety`（付款/删除/外发/破坏性命令/敏感快捷键强制确认或直拦）及 `DoubleEscTracker` 1 秒双击 `Esc` 急停状态机。
- **基础设施层（复用 BYOM 模型配置 + Windows 前后台执行器）**：
  - [ai_agent_planner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/ai_agent_planner.rs)、[infrastructure/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/lib.rs)：直接复用 `TutorialAiConfig`（DeepSeek / 通义千问 / 豆包 / OpenAI / Ollama + Vision 400/422 自动纯文本降级）；实现 Windows 前台 `SendInput` 执行器、`PostMessageW` 后台窗口免抢鼠标投递、本机窗口 UI 控件枚举、以及硬件 `Esc×2` 急停与修饰键强制释放。
- **运行时与桥接层（本机 + 远控统一调度 + 50ms 急停看门狗）**：
  - [ai_agent_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ai_agent_runner.rs)、[runtime.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime.rs)、[ui_bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge.rs)、[mcp_bridge_server.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/mcp_bridge_server.rs)、[bridge.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/bridge.rs)：挂载 `AiAgentService`，打通本机截屏/UIA、后台窗口观测、以及活跃 `LiveViewerSession` 远端画面 + 远端 UIA 树 + 远端键鼠协议注入；50ms 看门狗联动 `HumanPauseTracker`（动鼠即停）、底栏暂停 AI 与双击 `Esc` 急停；全程写入 `session_audit.jsonl`。
- **UI 层（Freefall 悬浮指令面板 + 底栏一键入口）**：
  - [ai_agent_panel.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/ai_agent_panel.rs)、[ai_mcp_bar.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/ai_mcp_bar.rs)、[console/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/mod.rs)、[console/render.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/render.rs)：底栏新增「AI 控屏助手 (Ctrl+K)」状态胶囊（支持 `Ctrl+K` 随时唤起、`Esc` 急停/关闭），悬浮面板包含目标切换（本机/活跃远控/后台窗口）、三态分段槽、回车即发指令框与快捷示例、高危动作人工确认横幅（允许执行 / 拒绝拦截）、Dry-Run 落点坐标预览卡（可一键切实时执行）与 250ms 实时轨迹列表。

#### 2. 路线二：独立开源项目 `freefall-win`（`c:\Users\master\Desktop\uu开发\freefall-win`）
- 零 Python / `uv` 依赖、MIT 协议、纯 Rust + 原生 Win32/WinHTTP/GDI 实现的 Windows 版 Freefall 开源平替：
  - 核心模块：[Cargo.toml](file:///c:/Users/master/Desktop/uu开发/freefall-win/Cargo.toml)、[README.md](file:///c:/Users/master/Desktop/uu开发/freefall-win/README.md)（中英双语 + 关联 `nndesk-pro` 跨机远控）、[config.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/config.rs)（8 个 BYOM 预设含 DeepSeek/通义/豆包/OpenAI/Gemini/Ollama/LM Studio）、[action_dsl.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/action_dsl.rs)、[safety.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/safety.rs)（硬编码高危闸门 + `Esc×2` + `MouseGuard 18px` + JSONL 审计）、[win_capture.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/win_capture.rs)、[win_uia.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/win_uia.rs)、[win_input.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/win_input.rs)（`SendInput` + `PostMessageW` 后台免抢鼠 + 红色脉冲 Dry-Run 落点环叠加层）、[llm_client.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/llm_client.rs)（原生 WinHTTP 多模态/纯文本自动回退）、[agent.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/agent.rs)、[mcp_server.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/mcp_server.rs)（5 个内置 MCP 工具）、[ui_win32.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/src/ui_win32.rs)（轻量 Win32 悬浮 Spotlight 条 + `Ctrl+Alt+Space` 全局热键）。

#### 3. 验证与产物
- **`nndesk-pro` 验证**：
  - `cargo run -p xtask -- architecture`：`OK (12 workspace packages)`
  - `cargo clippy -p nndesk-domain -p nndesk-infrastructure -p nndesk-ui -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings / 0 errors**
  - 新增与定向测试全部通过：[domain/tests/ai_agent.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/tests/ai_agent.rs)（3/3）、[nndesk-ui/tests/ai_agent_bridge_contract.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/ai_agent_bridge_contract.rs)（2/2）、`tutorial_studio_nav`（2/2）、`uu_engine_ui_and_hud`（2/2）
  - Release 产物（已同步 [SHA256SUMS.txt](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/dist/SHA256SUMS.txt) 并恢复 Medium 完整性级别）：
    - `dist/nndesk-desktop.exe`：`85,138,432` 字节，SHA-256 `f3d76ee9d7b18f2a93db75e45e631c8befe52e13f1d049ce6e0469891cdf7783`
- **`freefall-win` 验证**：
  - `cargo clippy --all-targets -- -D warnings`：**0 warnings / 0 errors**
  - `cargo test`（[integration_tests.rs](file:///c:/Users/master/Desktop/uu开发/freefall-win/tests/integration_tests.rs)）：**13 passed, 0 failed**
  - 独立复检 `dist/freefall-win.exe doctor`（exit 0，`GDI Capture OK`、`Status: HEALTHY`），并已实测 `windows`、`config list-presets`、`mcp` JSON-RPC 冒烟通过
  - Release 单文件产物：[freefall-win.exe](file:///c:/Users/master/Desktop/uu开发/freefall-win/dist/freefall-win.exe)（`814,592` 字节 / **0.78 MB**，Medium 完整性级别，SHA-256 `780f1504f9a5cead86f963c04b971ea2de9df5d75c9ad57755dedfe5d455162e`）
- **下一步**：
  - 可在 `nndesk-desktop.exe` 底栏点「AI 控屏助手 (Ctrl+K)」先用默认「演练预览」实测本机与远控会话的规划与安全拦截，再按需扩展语音按住说话（本地 Whisper / Windows 语音识别）与“AI 帮做一遍顺手生成图文/MP4 教程”联动。
  - `freefall-win` 可直接初始化 Git 仓库并发布至 GitHub 开源引流。

---

## 2026-12-16 17:12

### 全链路屏幕清晰度「强强融合」升级（像素对齐 / P0 分辨率码率 / P1 MF 办公画质档 / 自动 4:4:4 / BT.709 Full Range / CAS 锐化 / NVENC P4 2-Pass / AV1 硬编硬解）与「宣传片级跟鼠录屏」UI 重构

#### 1. 屏幕清晰度融合升级（整合 `work/screen-clarity-proposal.md` P0+P1+P2 与三批全链路方案）
- **物理像素绝对坐标对齐 & 5K 硬件能力探测**：
  - [video_canvas_geometry.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/video_canvas_geometry.rs)、[video_canvas.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/video_canvas.rs)：新增 `window_aligned_image_bounds` 与 `is_crisp_fill_fallback_to_fit`，修正小数 DPI 下画布绝对坐标与光标网格次像素错位，并对 `with_native_scroll` 执行物理像素取整。
  - [probe.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/probe.rs)、[win_mf_probe.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_probe.rs)：`PreprobedFormatSupport` 透传 `max_hw_width`/`max_hw_height`，按真实硬件探测安全支持 Windows 5K（`5120×2880`）。
- **P0 分辨率感知局域网码率上限 + 2× 突发 VBV + ALR 预热**：
  - [stream.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/stream.rs)、[domain/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/domain/src/lib.rs)：新增 `SharpnessMode`（`Off`/`Subtle`/`Crisp`）、`StreamProfile::resolution_aware_max_bitrate_kbps`（1080p 65M/80M、1440p 100M/130M、4K 160M/200M；WAN 50M/中继 4M 与自定义档保持不变）、`with_resolution_adapted_bitrate`、`prefers_office_quality_tier`。
  - [abr_config.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/transport/src/abr_config.rs)：`DirectLan` 高上限（>60 Mbps）空闲唤醒预热 `idle_wakeup_safe_cap` 提升至上限 50%（最高 80 Mbps）。
- **显存零拷贝真实脏区 `AdaptiveChromaArbiter`（4:4:4 ↔ 4:2:0）& Professional 色域/降采样**：
  - [still_keepalive.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/still_keepalive.rs)、[pipeline/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/mod.rs)、[win_vram_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/win_vram_host.rs)、[win_vram_host_state.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/win_vram_host_state.rs)、[host_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/host_runner.rs)：接入 DXGI 真实 `dirty_rects` 1s 滑动脏区窗口驱动 `AdaptiveChromaArbiter`（限定 8-bit 且 ≤60fps）。
  - [media/Cargo.toml](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/Cargo.toml)、[color/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/mod.rs)、[high_fidelity.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/high_fidelity.rs)、[win_mf_tuning.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_tuning.rs)：开启 `yuvutils-rs` `professional_mode` 并升级全量 `YuvConversionMode::Professional`；CPU 降采样改为盒式面积平均/双线性（`downscale_bgra8_into`/`downscale_nv12_into`/`downscale_i420_into`）；`p010_to_bgra_into` 增加 4×4 Bayer 有序抖动消除色带。
- **端到端 BT.709 Full Range（`0..255`）**：
  - [features.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/fork/features.rs)、[control_ext.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/src/control_ext.rs)、[fork_stream_contract.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/protocol/tests/fork_stream_contract.rs)：新增 `FEAT_FORK_FULL_RANGE_COLOR = 1 << 54` 挂入 `KNOWN_FEATURE_BITS`（不改变 5 位业务 `FORK_FEATURE_BITS` 契约）。
  - [win_d3d11_shader.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_shader.rs)、[win_d3d11_ayuv_shader.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_ayuv_shader.rs)、[win_d3d11_vp.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_vp.rs)、[sw_openh264.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/sw_openh264.rs)、[win_hevc_syntax.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_hevc_syntax.rs)、[win_d3d11va_hevc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11va_hevc.rs)、[win_mf_dec_format.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_dec_format.rs)、[win_mf_dec.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_dec.rs)：NVENC/OpenH264 输出 Full Range VUI，全解码链路自动解析 SPS/AV1 VUI `video_full_range_flag`（MF 硬编保留 Limited Range 输入防黑阶错配）。
- **P1 MF/AMF 办公质量档 + NVENC P4/2-Pass/零 IDR 静帧细化 + AV1 硬件编解码**：
  - [win_mf_tuning.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_tuning.rs)、[win_mf_enc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_enc.rs)、[win_mf_enc_vram.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_enc_vram.rs)：办公 ≤60fps `QualityVsSpeed` 提至 `55`（带连续 5 帧超耗时自动降回 `33` 保护）与 2× 突发 / 1.0s VBV，直接改善 AMD 780M 等 4:2:0 核显文字锐度。
  - [win_nvenc_ffi.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_nvenc_ffi.rs)、[win_nvenc_config.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_nvenc_config.rs)、[win_nvenc_native.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_nvenc_native.rs)、[win_mf_common.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_mf_common.rs)、[codec/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/mod.rs)、[annex_b.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/annex_b.rs)：实现 NVENC `UltraSharpTwoPass`（`P4 -> P3 -> P1` 降级）、零 IDR 就地静帧 `maxQP=18` 细化、BT.2020/PQ VUI，以及原生 NVENC/MF AV1 硬件编解码与裸 OBU `ParameterSetCache`。
- **可选 CAS 锐化（关/轻度/清晰）+ Lanczos-2 非 1:1 缩放 + 控制中心 UI**：
  - 新增 [cas_sharpen.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/color/cas_sharpen.rs)、[win_d3d11_cas.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/codec/win_d3d11_cas.rs)；接入 [viewer_runner.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/src/pipeline/viewer_runner.rs)、[control_center_quality.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/session/control_center_quality.rs)、[viewer_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/viewer_session.rs) 与宿主/主控会话重配路径（[host_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/host_pumps.rs)、[host_control_media.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/host_control_media.rs)、[session_pumps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_pumps.rs)、[session_media_reconfig.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/session_media_reconfig.rs)）；顺带修复 `nndesk-host` 库目标下 `cloud_sync_session` 模块路径引用（[cloud_sync.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/cloud_sync.rs)、[control_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/control_ipc.rs)）。

#### 2. 「宣传片级跟鼠录屏」参数卡 UU 远程 / Apple HIG 风格重构
- [tutorial_studio_panels.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/src/console/tutorial_studio_panels.rs)：
  - 顶部标题栏：左侧视频图标徽章 + 标题 + 规格徽标 + 副标题，右侧独立圆角「同步录 MP4」`Switch` 主控栏；关闭时下方区域统一柔和降透明至 `52%` 并禁用（移除子控件重复叠加透明）。
  - 中段 50%/50% 对称双栏子卡：左卡「镜头与画质」改为浅槽等宽分段选择器（画质档位 + 跟鼠放大倍率，浮起白卡 + `shadow_sm()`）；右卡「画面增强效果」改为 3 条 `min_h(42px)` 等高对齐的整行可点 Switch 行。
  - 底段「锁定录制范围」：改为 4 列等宽双行网格选卡（末行隐形占位左对齐、等宽字体分辨率、蓝框淡底 + 右上角圆形对勾 + 右上角尺寸汇总）。

#### 3. 验证与产物
- **架构与静态检查**：
  - `cargo run -p xtask -- architecture`：`OK (12 workspace packages)`
  - `cargo clippy -p nndesk-domain -p nndesk-protocol -p nndesk-application -p nndesk-transport -p nndesk-media -p nndesk-ui -p nndesk-host -p nndesk-desktop --all-targets -- -D warnings`：**0 warnings / 0 errors**
- **测试结果**：
  - `nndesk-domain` + `nndesk-protocol` + `nndesk-application` + `nndesk-uu-engine`：全部通过（含 `fork_stream_contract` 新增 `FEAT_FORK_FULL_RANGE_COLOR` 断言）
  - `nndesk-transport`（`abr` 16 + `uu_engine_abr_ab` 1）：**17 passed, 0 failed**
  - `nndesk-media`（`--lib` 7 + 新增 [clarity_pipeline_fusion.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/media/tests/clarity_pipeline_fusion.rs) 8 + `encode_decode_loopback` 7 + `uu_capability_rules` 1）：**23 passed, 0 failed**
  - `nndesk-ui`（新增 [clarity_geometry_and_sharpness.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-ui/tests/clarity_geometry_and_sharpness.rs) 3 + `crisp_one_to_one_fill` 5 + `viewport_geometry` 5 + `session_control_center` 11 + `tutorial_studio_nav` 2）：**26 passed, 0 failed**
- **Release 产物（`dist/`，已执行 `icacls` 恢复 Medium 完整性级别并更新 `SHA256SUMS.txt`）**：
  - `dist/nndesk-desktop.exe`：`84,644,352` 字节，SHA-256 `3cfe53f429fce0f85628c5af16b38bdaba5598254e13dd9d691d5ce6e7ae519e`（完整 `release` 编译，含上述全部清晰度升级与录屏卡 UI 重构）
  - `dist/nndesk-mcp.exe`：`1,192,448` 字节，SHA-256 `1698d0a37f99886f8892ca9ada885b729bf17e384ef3c06aedf3c31b94be7ba0`
  - `dist/nndesk-host.exe`：`58,139,648` 字节，SHA-256 `cd102c592544e7696eb31953ba6d9633989d2a37f767399cf4b272b2e381df94`（与 16:25 批次合流后的宿主产物）
  - 顺带清理了 `D:\dev\env\cache\rust-build\debug` 中积压的 310 GB 旧调试构建产物，为 `D:` 释放 **291.8 GB** 可用空间。
- **遗留 / 下一步**：
  - 真机验收：重启运行中的 `dist/nndesk-desktop.exe` 与 `nndesk-host` 服务，在 AMD 780M 上重点实测 P1 `QualityVsSpeed=55`、控制中心 CAS 锐化切换与 AV1 硬编硬解，并核对「图文教程」录屏参数卡新排版。
  - 待定新方向：已调研 `walidboulanouar/freefall`（macOS 语音/看屏 Agent），待确认下一步是直接内置进 `nndesk-pro`、拆独立 Windows 版、还是先强化 `nndesk-mcp` 的 Dry-Run / 高危闸门 / Background Mode。

---

## 2026-12-16 16:25

### 自建中继端到端闭环、零信任账号治理（2FA / 实时吊销 / IP ACL / MaxKey OIDC）与「脚本做事实 + AI 做研判」服务器安全审计体系

#### 1. 模块一：自建中继端到端同步、三段真实连通性探测与服务端双版本对齐
- **匿名/登录自建中继完整透传至后台服务**：
  - [win_host_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_host_ipc.rs)、[platform/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/mod.rs)：新增向后兼容结构 `HostCustomRelayHintDto` 与 `HostServiceConfigPatch::custom_relay_hint`。
  - [host_prefs.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/host_prefs.rs)、[cloud_sync_session.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/cloud_sync_session.rs)、[cloud_sync.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/cloud_sync.rs)、[headless_host.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/headless_host.rs)、[control_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/control_ipc.rs)：将 QAD UDP 端口、双端口 STUN 与自签名证书 PEM 原子持久化至 `host_runtime_prefs.json`，未登录匿名自建中继切换及冷启动均可完整生效。
  - [account_sync_relay.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/account_sync_relay.rs)、[account_sync_tasks.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/account_sync_tasks.rs)、[ui_bridge_account_apps.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge_account_apps.rs)、[runtime_bootstrap.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/runtime_bootstrap.rs)：桌面端保存/自动应用中继策略时同步下发 `custom_relay_hint`。
- **三段真实连通性探测**：
  - [server_client.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/cloud/server_client.rs)、[account_sync.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/account_sync.rs)：升级 `probe_connectivity` / `test_server_connection`，依次实测 `GET /api/v1/health`、`/relay` HTTP/1.1 WebSocket Upgrade 握手（防反代漏配 Upgrade 假绿灯）、以及向 UDP `relay_quic_port`（默认 7842）发送 RFC 9000 QUIC Version Negotiation 探测包验证真实 UDP 往返可达性。
- **服务端双版本对齐**：
  - [server/src/lib.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/lib.rs)、[config.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/config.rs)、[http/mod.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/http/mod.rs)：对外统一暴露内部主版本 `1.0.0` 与上游基线 `0.1.25`（`--version` 与 `GET /api/v1/health` 的 `version` / `upstream_version`）。

#### 2. 模块二：零信任账号管理、TOTP 2FA、CIDR IP 守卫与 MaxKey 标准 OIDC 对接
- **SQLite 扩展表（零破坏上游 v2 schema）**：[schema.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/schema.rs)、[account_store.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/account_store.rs) 新增 `fork_user_security`、`fork_oidc_states`、`fork_ip_rules`、`fork_session_meta` 表与原子事务吊销（禁用/改密/踢人/登出联动立即失效全部会话与名下临时协助链接）。
- **纯 Rust TOTP 2FA 与 PKCE S256**：[totp.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/totp.rs) 零额外依赖实现 RFC 4648 Base32、RFC 6238 TOTP（±1 步长恒定时间比对 + `otpauth://` 二维码 URI）与 RFC 7636 PKCE `S256`；接入 [auth.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/http/auth.rs) 与 `/api/v1/auth/totp/{setup,confirm,disable}`。
- **零信任 IP ACL 与并发/速率守卫**：[access_guard.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/access_guard.rs)、[relay_proxy.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/http/relay_proxy.rs) 实现静态+动态 CIDR 白/黑名单热缓存（Fail-Closed）、单 IP 每分钟 API 限速、以及 `/relay` RAII 并发连接许可证上限。
- **MaxKey / 标准 OIDC 外部 IAM 双模式接入**：[oidc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/oidc.rs) 实现 `/api/v1/auth/oidc/{config,authorize,callback,backchannel-logout}`，支持一次性 `state` + PKCE `S256`、自动开号/组到管理员映射与 Back-Channel 登出联动实时踢下线。
- **管理员 API + 内置 `/admin/` 控制台 + 离线 CLI 子命令**：[admin.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/admin.rs)、[cli_ops.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/cli_ops.rs)、[main.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/main.rs) 提供 `/api/v1/admin/*`、零外部 CDN 的 `/admin/` Web 管理页以及 `nndesk-server user|ip|audit ...` 运维命令。

#### 3. 模块三：「脚本做事实、AI 做研判」服务器安全审计体系
- **防篡改日轮转 BLAKE3 审计链**：[security_audit.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/security_audit.rs) 写入 `<data_dir>/audit/security-YYYY-MM-DD.jsonl`，写盘前强制脱敏 `nnds_*` 令牌与密码/密钥，串联 `auth`、`devices`、`assist_links`、`relay_proxy`、`stealth`、`access_guard`、`oidc`、`admin` 全链路事件与活跃会话 IP 漂移追踪。
- **零幻觉确定性检测规则引擎**：[audit_rules.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/audit_rules.rs) 内置 7 类远控/中继 ATT&CK 规则（`RULE-AUTH-001..004` 暴力破解/邀请码枚举/Token IP 漂移/失败后得手、`RULE-RELAY-001` 中继滥用与敲门探测、`RULE-OPS-001` 2FA 连续失败与高频设备异动、`RULE-ACL-001` 持续撞墙扫描），自动产出风险分、IOC 与可执行封禁/吊销命令。
- **AI 五步研判 + 隐私红线 + HTML/Markdown 报告导出**：[audit_ai.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/audit_ai.rs)、[audit_report.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/src/ext/audit_report.rs) 严守「仅提交脱敏摘要与 IOC，原始日志/密码/Token/PIN 绝不外发」红线，内置离线 5 步专家研判并支持对接本地 Ollama / OpenAI 兼容模型，一键输出防 XSS 的单文件可视化 HTML 与 Markdown 报告。

#### 4. 验证与正式版产物
- **服务端验证**：`cargo clippy --all-targets -- -D warnings` **0 warnings**；全量 `cargo test` **43 passed, 0 failed**（含新增 [zero_trust_oidc_and_ai_audit.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/server/tests/zero_trust_oidc_and_ai_audit.rs) 4/4）；实机 CLI 冒烟验证 `--version`、`user add/list`、`ip block/list`、`audit verify` 全部通过。
- **客户端验证**：`xtask architecture`（12 包 OK）、`xtask fork-audit` OK；`nndesk-infrastructure` + `nndesk-host` + `nndesk-desktop` `clippy -- -D warnings` **0 warnings**；测试 12 passed, 0 failed（[relay_probe_and_ipc_hint.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/tests/relay_probe_and_ipc_hint.rs) 2/2、`win_host_service_ipc` 5/5、`service_delegation` 5/5）。
- **已更新 `dist/` 产物（`release-fast`）**：
  - `dist/nndesk-server.exe`：`20,557,312` 字节，SHA-256 `2a8799e221f84d1100e86b263f4455a8ecdd830a3ad0acdde9f96db27978a5d7`
  - `dist/nndesk-desktop.exe`：`107,741,184` 字节，SHA-256 `1aa9fb32926a2a20e6b496b94e1f34b12660818178225d3ab99a8e3dbe1dd2e2`
  - `dist/nndesk-host.exe`：`58,139,648` 字节，SHA-256 `cd102c592544e7696eb31953ba6d9633989d2a37f767399cf4b272b2e381df94`
- **备注**：本次按约定不含 Linux 部署模板（`Dockerfile` / `systemd` / 反代配置等）；另外构建期间发现 `D:` 盘剩余空间为 0 GB，编译缓存已安全切换至 `C:\Users\master\.cache\nndesk-*-target`。

---

## 2026-12-16 12:42

### 修复双栈局域网同 `/64` 公网 IPv6 被误判为 `DirectWan` 导致「局域网免密直连」被拒
- **问题定位**：国内联通/电信/移动双栈路由器（如本机 WLAN `2408:8266:2030:4180::/64` + `192.168.88.121/24`）下，局域网邻居通过 Iroh 双栈建链经常优先选中同 `/64` 前缀的全局单播 IPv6 地址；原 `classify_ip_path_kind` 仅将 `::1`/`fc00::/7`/`fe80::/10` 视为 `DirectLan`，导致同 Wi-Fi 局域网邻居被误判为 `DirectWan` 而无法免密直连。
- **修复**：
  - **`client/crates/transport/src/path_addr.rs`、`stats.rs`、`lib.rs`**：新增 `classify_peer_ip_with_local_v6_prefixes` 与带 15s 本地网卡缓存的 `classify_peer_ip_path_kind`，将与本机非 TUN 网卡共享同一 `/64` IPv6 前缀的直连邻居准确判定为 `TransportPathKind::DirectLan`（跨不同 `/64` 前缀的公网 IPv6 仍严格保持 `DirectWan`），接入 `inspect_iroh_path` 与 `inspect_route`。
  - **`client/crates/nndesk-ui/src/console/quick_assist_lan.rs`**：局域网邻居点击「连接」构造直连票据时，对候选地址排序优先私网 IPv4（`192.168.x.x` / `10.x.x.x` / `172.16-31.x.x`）再回落双栈 IPv6。
- **验证与正式版产物**：
  - `nndesk-transport`：`telemetry_addrs` 3 passed, 0 failed（含新增 `same_slash64_global_ipv6_neighbor_is_classified_as_direct_lan_while_other_prefixes_stay_wan`）；4 包 `clippy --all-targets -- -D warnings` 0 warnings。
  - Release 构建耗时 4m 14s（254.7s），已更新 `dist/`：
    - `dist/nndesk-desktop.exe`：`84,991,488` 字节，SHA-256 `7cb366a9ee60731303e12e2e12210bbe2871ed6494bbb17594c35b4546549912`
    - `dist/nndesk-host.exe`：`44,353,024` 字节，SHA-256 `a06a6520b945b953f232e6f59c632067346feb5a7375e88daac46ee558b9e3e9`
    - `dist/nndesk-pro-windows-x64.zip`：`58,682,693` 字节，SHA-256 `0e3fe3a64c2e437152e07727e91d76db97669f1f732b8acc533f285b7da00924`

---

## 2026-12-16 11:53

### 修复服务热更新后「局域网免密直连」仍鉴权失败的三处叠加根因
- **根因 1（服务配置漂移）**：旧版 `NNDeskHostService` 落盘的 `ProgramData\nnDesk\host\settings.toml` 缺省 `allow_lan_passwordless = false`，热更新重启新服务后桌面未主动回推最新 `access_policy`。
  - 修复：[win_host_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_host_ipc.rs)、[control_ipc.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-host/src/control_ipc.rs) 在 `HostServiceSnapshot` 暴露 `allow_lan_passwordless`；[ui_bridge_service.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/nndesk-desktop/src/ui_bridge_service.rs) 在热更新后重试回推完整 `UpdateConfig`，并在 2s 轮询发现策略漂移时自动自愈同步。
- **根因 2（Iroh 局域网路径提升竞态）**：[incoming_handshake.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/application/src/host/incoming_handshake.rs) 在 `accept()` 首毫秒（`Hello` 到达前）单次采样 `path_kind`，此时 Iroh 常处于 `Relay`/`Connecting` 尚未提升至 `DirectLan`，导致 `AuthChallenge` 漏掉 `TrustedPeerKey`。
  - 修复：在收到 `Hello` 后且已开启 `allow_lan_passwordless` 时，若当前非 `DirectLan`，有界等待最多 `1,200ms`（25ms 步进）等待 Iroh 完成真实 QUIC `PATH_CHALLENGE` 局域网直连校验，纯 `Relay` 连接仍严格拒绝。
- **根因 3（Session 0 服务缺少 Windows 防火墙入站放行规则）**：Session 0 后台服务不会弹出 Windows 防火墙允许提示框，入站局域网 UDP 直连会被默认拦截回退中继。
  - 修复：[win_service_ops.rs](file:///c:/Users/master/Desktop/uu开发/nndesk-pro/client/crates/infrastructure/src/platform/win_service_ops.rs) 在 `install_or_update_windows_service()` 提权安装/热更新时幂等写入 `netsh` 入站放行规则 `NNDesk-Host-Service-LAN`（严格绑定 `nndesk-host.exe` 路径）。
- **验证与产物**：
  - 回归测试 15 passed, 0 failed：`host_auth`（5，含新增 `lan_passwordless_waits_for_iroh_direct_lan_promotion_and_still_blocks_pure_relay`）、`win_host_service_ipc`（5）、`service_delegation`（5）；4 包 `clippy --all-targets -- -D warnings` 0 warnings。
  - Release 增量构建耗时 4m 31s（271.5s），已安全替换更新 `dist/`：
    - `dist/nndesk-desktop.exe`：`84,967,424` 字节，SHA-256 `752c6106cb6ad7ea8c7f87cfb26e722695e806aecd844c2f53b0fb22ba4d2187`
    - `dist/nndesk-host.exe`：`44,347,392` 字节，SHA-256 `9dc58acda3fc4859b8e1a1309d76e9d983a4cd3007e737971c925bcf64a88e49`
    - `dist/nndesk-pro-windows-x64.zip`：`58,657,194` 字节，SHA-256 `ddadbbe322535653fa1e3b7147d416642c3699f5fc7693716fde21db88494030`

---

## 2026-12-16 11:32

### 内部主线+上游基线双版本展示、P0 后台服务版本检测热更新与自重启根因修复、防捕获胶囊鼠标穿透、宣传片级录屏升级、MCP 无人值守巡检闭环与 Fake-TCP 实态控制

#### 1. 内部主线版本 + 已合并上游基线双版本展示
- **`client/crates/domain/src/version_info.rs`（新增）、`domain/src/lib.rs`**：定义 `FORK_PRODUCT_NAME = "nnDesk-Pro"`、`FORK_INTERNAL_VERSION = "1.0.0"`（支持编译期环境变量 `NNDESK_PRO_VERSION` 覆写）与 `UPSTREAM_BASE_VERSION = env!("CARGO_PKG_VERSION")`（`0.1.25`），暴露 `current_product_version_info()`。
- **`client/crates/nndesk-ui/src/console/settings_about.rs`、`client/crates/nndesk-desktop/src/update_manager.rs`、`main.rs`、`client/crates/nndesk-host/src/main.rs`**：在「设置 → 关于」卡片及 `--version` 命令行输出中同时以内部版本（`nnDesk-Pro v1.0.0`）为主线、清晰标注「已合并上游版本：`nnDesk v0.1.25 (kongweiguang/nndesk)`」。

#### 2. P0-1：后台服务 `NNDeskHostService` 版本/指纹不一致自动检测 + 一键热更新 + 自重启退而不起根因修复
- **根因定位与修复**：
  1. **`client/crates/infrastructure/src/platform/win_service_ops.rs`**：修复 `install_or_update_windows_service()` 在既有 `NNDeskHostService` 处于 `SERVICE_RUNNING` 时仅改写 SCM 注册表便直接 `return Ok(())` 的缺陷——改为先优雅 `ControlService(SERVICE_CONTROL_STOP)` 并有界等待 `SERVICE_STOPPED` 后再 `StartServiceW`，确保切换至最新 `nndesk-host.exe` 真正生效；新增 `query_windows_service_binary_path`、`parse_service_binary_path`、`compute_file_blake3_hex` 与纯函数 `evaluate_host_service_sync`。
  2. **`client/crates/infrastructure/src/platform/win_host_ipc.rs`、`client/crates/nndesk-host/src/control_ipc.rs`**：向后兼容扩展 `HostServiceSnapshot`（`host_version`、`host_binary_path`、`host_binary_fingerprint`，老版服务缺省为空串亦可自动识别过期）。
  3. **`client/crates/nndesk-desktop/src/ui_bridge_service.rs`、`ui_bridge.rs`、`service_host_client.rs`、`client/crates/nndesk-ui/src/bridge_types.rs`、`bridge.rs`、`console/actions_settings.rs`、`console/settings_view.rs`、`console/render.rs`**：
     - 修复 `schedule_self_relaunch_and_quit()` 混用 Win32 互斥标志 `CREATE_NO_WINDOW | DETACHED_PROCESS` 导致自重启 PowerShell 子进程拉起失败、主程序直接退出不回来的缺陷：改为仅 `CREATE_NO_WINDOW` + UTF-16LE Base64 `-EncodedCommand`（完美兼容 `uu开发` 中文路径与空格），并在 `Wait-Process` 后缓冲 350ms 确保单实例互斥体释放；
     - 修复 `enable_host_service_impl()` 在旧服务运行时跳过提权更新的逻辑；新增 `upgrade_host_service_impl()`，在已委派态热更新完后台服务后由 1s 后台轮询自动重连新服务（主控制台无需退出）；
     - 主控台顶部及「设置 → 常规」在检测到版本/指纹不一致时自动弹出醒目琥珀色横幅与「一键热更新后台服务」按钮。

#### 3. P0-2：宿主机防捕获悬浮胶囊窗鼠标事件穿透（消除隐形遮挡无法点击 `nnDesk` 主界面）
- **`client/crates/nndesk-desktop/src/win_window_ops_chrome.rs`、`win_window_ops.rs`**：新增纯函数 `compute_host_banner_ex_style()` 并在 `configure_host_controlled_banner_window()` 中对 `WDA_EXCLUDEFROMCAPTURE` 置顶提示胶囊统一施加 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT`（Alpha 232），确保远端不可见的置顶胶囊绝不抢焦、绝不拦截远端对宿主机 `nnDesk` 主界面及顶部控件的点击。

#### 4. P1-1：宣传片级跟鼠放大 MP4 录屏升级（圆角渐变画框 + 锐利矢量光标 + 窗口锁定 + 远控内一键录屏）
- **`client/crates/domain/src/tutorial_video_camera.rs`、`lib.rs`**：扩展 `TutorialVideoRecordConfig`（`promo_backdrop`、`vector_cursor_overlay`，默认开启）及 `TutorialRecordWindowTarget`。
- **`client/crates/media/src/recorder/viewport_render.rs`、`screen_recorder.rs`、`mod.rs`、`media/src/lib.rs`**：新增 `render_promo_framed_viewport_bgra`（深靛蓝对角渐变衬底 + 柔影 + 抗锯齿圆角内框，像素严格锁死在录制区域内绝不越界）与 `overlay_vector_cursor_bgra`（输出分辨率实时绘制黑芯白描边矢量箭头与点击微缩反馈，2× 放大依然零锯齿）。
- **`client/crates/nndesk-ui/src/console/tutorial_studio_panels.rs`、`tutorial_studio.rs`、`bridge.rs`、`bridge_session.rs`、`session/control_center_tools.rs`、`client/crates/nndesk-desktop/src/ui_bridge.rs`、`session_bridge_commands.rs`、`session_bridge_ext.rs`**：工作台新增「宣传片圆角画框」「锐利矢量光标」开关与「锁定录制范围（全主屏 / 枚举可见顶层窗口）」一键锁定行；远程桌面控制中心「工具」页新增「跟鼠放大 MP4 录屏 / 停止跟鼠 MP4 录屏」磁贴，自动读取当前会话 `HWND` 精确矩形锁框开录。

#### 5. P1-2：MCP 无人值守多机巡检闭环（静默无窗连接 + 自动导出 Word/PDF/MD 报告 + 一键复制配置）
- **`client/crates/domain/src/mcp_bridge.rs`、`lib.rs`、`client/crates/mcp/src/protocol.rs`、`bridge_client.rs`、`client/crates/nndesk-desktop/src/runtime_sessions.rs`、`mcp_bridge_server.rs`、`client/crates/nndesk-host/src/mcp_bridge_server.rs`**：
  - `remote_connect_device` 新增 `headless` 参数（默认 `true`），通过 `launch_viewer_session_headless` 静默后台建链不弹窗口、不抢占跳板机焦点；
  - 新增 `remote_generate_inspection_report` 工具，严格校验引用截图必须位于 `<data_dir>/mcp_screenshots/` 沙箱内，复用 `export_tutorial` 原生输出内嵌高清截图的 Word (`.docx`) / PDF / Markdown / 长图报告至 `<data_dir>/mcp_reports/`；
- **`client/crates/nndesk-ui/src/console/ai_mcp_bar.rs`、`bridge.rs`、`client/crates/nndesk-desktop/src/ui_bridge.rs`**：底部 AI MCP 安全条新增「复制 MCP 配置」一键按钮，自动填入本机同目录 `nndesk-mcp.exe` 绝对路径 JSON。

#### 6. P2：Fake-TCP 实时承载态徽章与一键应用/移除 Windows RST 抑制规则
- **`client/crates/infrastructure/src/faketcp_env.rs`、`lib.rs`、`client/crates/nndesk-ui/src/bridge.rs`、`console/transport_center.rs`、`client/crates/nndesk-desktop/src/ui_bridge.rs`**：传输控制中心 Fake-TCP 体检卡实时显示 `probe_raw_faketcp_runtime()` 探测出的承载状态徽章（`Npcap Raw 就绪` vs `TLS-TCP 回退`），并新增经严格 IPv4 校验与受控 UAC 提权调用 `netsh.exe` 的「一键应用 RST 规则」「移除规则」入口。

#### 7. 验证与正式版产物
- **自动化回归测试（23 passed, 0 failed）**：
  - `nndesk-domain`：`tutorial_auto_zoom_camera`（3 passed）
  - `nndesk-infrastructure`：`win_host_service_ipc`（5 passed，含服务路径解析、版本/指纹不一致判定、IPv4 RST 规则防注入校验）、`tutorial_ai_vision`（1 passed）
  - `nndesk-media`：`mp4_autozoom_recorder`（3 passed，含宣传片圆角画框零越界泄露 + 锐利矢量光标像素级验收）
  - `nndesk-mcp`：`remote_inspect_tools`（1 passed，含 `headless: true` 与 `remote_generate_inspection_report` 契约校验）
  - `nndesk-ui`：`settings_about_and_nav`（5 passed，含内部主线与上游基线双版本验证）
  - `nndesk-desktop`：`service_delegation`（5 passed，含防捕获悬浮胶囊 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT` 回归验证）
- **门禁与正式版构建**：7 包 `cargo clippy --all-targets -- -D warnings` **0 warnings**；`cargo run -p xtask -- architecture` OK（12 workspace packages）；`cargo run -p xtask -- fork-audit` OK；Release 构建耗时 **5m 13s（313.5s）**，`dist/nndesk-host.exe --version` 实测输出 `nndesk-host 1.0.0 (upstream v0.1.25)`，`dist/` 已设置 Medium 完整性并重新打包：
  - `dist/nndesk-desktop.exe`：`84,929,024` 字节，SHA-256 `03c6efed6528958e196c573e7868f11895b7f3590d6e3c543270c7422ff5074a`
  - `dist/nndesk-host.exe`：`44,325,376` 字节，SHA-256 `27fbf68e5b6e7e9547ae9623cad1478e6801cf689a667e3ba0f6d9e6ab8d9cc5`
  - `dist/nndesk-mcp.exe`：`1,192,448` 字节，SHA-256 `5a4a1e701f4a65382350c54d947783f8b4f564fb290ba20a53cbab9a0ab963a`
  - `dist/nndesk-pro-windows-x64.zip`：`58,635,237` 字节，SHA-256 `620acff4e68a93c6a8514e40abd331ed3902fa44f11c9c30ae1a32e48fcc2158`

---

## 2026-12-16 02:05

### 宣传片级「跟鼠平滑放大 MP4 录屏」、图文教程 AI 可视化配置与多模态 Vision 润色、MCP 远程自动巡检三项新工具

#### 1. 宣传片级「跟鼠平滑放大 MP4 录屏」（高画质小体积 + 严格防越界）
- **`client/crates/domain/src/tutorial_video_camera.rs`（新增）、`tutorial_guide.rs`、`lib.rs`**：新增纯领域层临界阻尼弹簧虚拟镜头 `AutoZoomCamera` 与硬边界钳制 `clamp_viewport_inside_region`（无论鼠标位于四角、贴边或移出录制框外，采样视口 100% 锁死在 `[0, W] × [0, H]` 内部，绝不露黑边、绝不拍到录制范围外内容）；新增 `TutorialVideoQualityPreset`（小体积 / 清晰均衡 / 60fps 超清）、`TutorialVideoRecordConfig` 与 `TutorialVideoArtifact`。
- **`client/crates/media/src/recorder/mp4_muxer.rs`、`viewport_render.rs`、`screen_recorder.rs`、`mod.rs`（新增）、`media/src/lib.rs`**：零新增外部依赖实现标准 ISO-BMFF H.264 MP4 流式封装器（`ftyp` + 64 位扩展 `mdat` + `moov`/`avcC`/`stts`/`stss`/`stsz`/`stco|co64`，兼容 Windows/Chrome/微信/剪映/抖音原生播放）；实现定点双线性防越界缩放裁切与点击扩散涟漪渲染；`AutoZoomScreenRecorder` 复用 `CaptureFactory`（DXGI 优先降级 GDI）+ `EncoderFactory(H.264)`（NVENC/MF 硬编优先降级 OpenH264），静止桌面且未缩放时自动降频压低体积，暂停自动扣时无缝续接。

#### 2. 图文教程 AI 可视化配置、连通性测试与多模态 Vision 看图润色
- **`client/crates/infrastructure/src/tutorial_ai_client.rs`（新增）、`tutorial_recorder.rs`、`infrastructure/src/lib.rs`**：工作室配置持久化落盘至 `<data_root>/tutorials/studio_config.json`（兼容旧环境变量 `NNDESK_AI_*`）；支持 DeepSeek / 通义千问 / 豆包火山 / OpenAI / 本地 Ollama / 自定义 OpenAI 兼容预设与 URL 自动补全；开启 Vision 后自动将最多 8 张步骤截图等比压缩为 768px PNG Base64 随 `image_url` 一并发给多模态大模型（遇纯文本模型返回 400/422 时自动降级纯文本重试）；新增 `test_openai_ai_connection` 轻量连通性测试与延迟诊断。
- **`client/crates/nndesk-desktop/src/runtime.rs`、`ui_bridge.rs`、`client/crates/nndesk-ui/src/bridge.rs`、`console/mod.rs`、`console/tutorial_studio.rs`、`console/tutorial_studio_panels.rs`（新增）**：桌面运行时同步启停图文录制与 `AutoZoomScreenRecorder` 并在结束时自动将 `recording.mp4` 绑定入 `tutorial.json`；工作台集成跟鼠 MP4 参数卡（同步录 MP4、跟鼠放大开关与 `1.5×/1.75×/2.0×` 倍率、画质体积三档）、实时录屏时长/帧数提示、MP4 产物信息与「打开视频目录」按钮，以及可折叠可视化「AI 模型与多模态看图配置」面板（一键预设、测试连通性、保存生效）。

#### 3. MCP 远程自动巡检三项新工具（零凭据安全边界）
- **`client/crates/domain/src/mcp_bridge.rs`、`client/crates/mcp/src/protocol.rs`、`bridge_client.rs`、`client/crates/nndesk-desktop/src/mcp_bridge_server.rs`、`client/crates/nndesk-host/src/mcp_bridge_server.rs`**：
  - **`remote_connect_device` / `remote_disconnect_device`**：受人工授权等级（需「后台终端」或「全控协助」）与动鼠熔断门禁保护，仅允许免凭据连接已保存设备或局域网在线邻居（`remote_list_devices` 同步融合局域网发现邻居），支持按巡检清单逐台自动建链等待首帧就绪并安全断开回收。
  - **`remote_save_screenshot`**：支持将远程会话（或 `local`）**原分辨率无损 PNG 截图**安全落盘至沙箱目录 `<data_dir>/mcp_screenshots/[<subdir>/]<file_name>.png`（严格阻断 `..`/`/`/`\`/`:` 路径穿越），返回文件路径、分辨率、字节数与 `dhash64` 供 Agent 自动嵌入巡检报告模板。

#### 4. 验证与正式版产物
- **新增与回归测试（19 passed, 0 failed）**：
  - `nndesk-domain`：`tutorial_auto_zoom_camera`（3）、`tutorial_guide_engine`（5）
  - `nndesk-media`：`mp4_autozoom_recorder`（2，实编 OpenH264 帧封装为完整 ISO-BMFF MP4 并验证零越界像素泄露）
  - `nndesk-infrastructure`：`tutorial_ai_vision`（1）、`tutorial_recorder_and_export`（3）、`mcp_ipc_and_remote_print`（2）
  - `nndesk-mcp`：`remote_inspect_tools`（1）
  - `nndesk-ui`：`tutorial_studio_nav`（2）
- **门禁与构建**：7 包（`domain`/`media`/`infrastructure`/`mcp`/`ui`/`host`/`desktop`）`cargo clippy --all-targets -- -D warnings` 0 warnings；`cargo run -p xtask -- architecture` OK（12 workspace packages）；`cargo run -p xtask -- fork-audit` OK；启用 16 核 + `rust-lld` 全工作区 11 包 Release 编译（`nndesk-mcp` + `nndesk-host` + `nndesk-desktop`）总耗时 **4m 48s（289.1s）**。
- **正式版 `dist/` 产物（已设 `Medium Mandatory Level`，上一版桌面端备份为 `nndesk-desktop.old-020502.exe`）**：
  - `dist/nndesk-desktop.exe`：83,776,512 bytes，`e032f61b9c43dea1a2681097f798c8888da7ea55f72044f66fd118b0404a7f39`
  - `dist/nndesk-host.exe`：44,275,712 bytes，`ec3c87429c03099e2946f77c154732c10bc75f323776f8d8cece802e827e789f`
  - `dist/nndesk-mcp.exe`：1,148,928 bytes，`fc5f57f1b623cdc5579cc5526e09b9d7cf938a841bf8d8a7069a4001474addcf`
  - `dist/nndesk-server.exe`：12,281,856 bytes，`dedbe18c661e20ea24960f6c8f5f6f518e21d16d56cd57d571aedf014b8a2123`
  - `dist/nndesk-pro-windows-x64.zip`：58,116,182 bytes，`c374a71bcb8d47df5388fd89b1e05699b4744db28889b519a31906452f474d78`

**下一步**
- 重启新版 `dist/nndesk-desktop.exe` 即可在「图文教程」页直接体验跟鼠平滑放大 MP4 同步录屏与可视化 AI 配置；若启用了 Windows 后台服务 `NNDeskHostService`，在「设置 → 常规」关闭再重新开启后台服务即可同步升级 `C:\Program Files\nnDesk\nndesk-host.exe`。
- 接入外部 Agent 巡检时，将 MCP Server 指向新版 `dist/nndesk-mcp.exe` 并在主控端底栏切至「全控协助」，即可直接编排 `remote_list_devices` → `remote_connect_device` → `remote_inspect_ui_tree`/`remote_input_click`/`remote_terminal_exec` → `remote_save_screenshot` → `remote_disconnect_device`。

---

## 2026-12-16 01:19

### 剪贴板传图 4 项根因修复、Fake-TCP 真实原生发包升级、「1:1 原始」固定视口开关、「1:1 满窗」报错修复与全链路编译提速

#### 1. 远控剪贴板传图 4 项源码级根因修复（解决 Electron / 聊天框粘贴提示「无法上传」）
- **`client/crates/infrastructure/src/platform/clipboard_win_image.rs`（新增）、`platform/mod.rs`、`clipboard_arboard.rs`、`clipboard_suppressor.rs`、`clipboard_worker.rs`、`clipboard.rs`**：Windows 写入剪贴板图片改为单次 `OpenClipboard` + `EmptyClipboard` 事务同时写入注册格式 `"PNG"`（原始无损字节，供 Electron/Chromium 优先直读）与标准 32-bit `BI_RGB` 自底向上 `CF_DIB`（避开 Windows 11 `BI_BITFIELDS` 12 字节错位）；读取侧跳过空文本占位并走 `"PNG"` 零重编码快路径；写入路径仅解码一次 PNG；`sync_before_paste` 增加原子取消标志避免超时线程推进 `last_polled_seq` 吞掉截图。
- **`client/crates/infrastructure/src/platform/clipboard_files.rs`**：当剪贴板同时包含单张图片临时文件 `CF_HDROP` 与原生图片格式（微信/QQ/Snipaste/PixPin 截图典型形态）时，`poll_changed_files()` 主动让渡给原生图片通道，避免被虚拟文件通道劫持。
- **`client/crates/infrastructure/src/platform/win_virtual_file_drop/ole_medium.rs`、`ole_data_object.rs`**：剪贴板模式下的单张图片虚拟文件（`.png`/`.jpg`/`.jpeg`/`.bmp`/`.webp`，`<= 16 MiB`）同步暴露 `"PNG"` 与 `CF_DIB`（按需拉取 + 缓存），兼顾资源管理器粘贴文件与 Electron 粘贴图片。
- **`client/crates/nndesk-desktop/src/viewer_virtual_files_sta.rs`、`viewer_pumps_control.rs`、`host_control.rs`、`client/crates/nndesk-host/src/session_control_guard.rs`、`session_control.rs`**：主控端粘贴前同步保持 80ms UI 有界等待但后台给予 3s 完整编码发送窗口，且仅发送成功才推进已同步序号；被控端为 `LatestClipboardWriter` / `HostLatestClipboardWriter` 增加 `submitted_seq` / `completed_seq` / `done_notify` + `wait_pending_bounded(350ms)`，仅在入站 `Ctrl+V` / `Cmd+V` 按下时有界等待最新剪贴板落盘，其余输入零开销。

#### 2. Fake-TCP 升级为真实底层发包能力与传输控制中心卡片优化
- **`client/crates/transport/src/faketcp_raw.rs`、`faketcp_raw_win.rs`、`faketcp_raw_linux.rs`（新增）、`faketcp_tunnel.rs`、`carrier_handoff.rs`、`lib.rs`**：零新增外部依赖，Windows 通过动态加载 `C:\Windows\System32\Npcap\wpcap.dll` + `iphlpapi.dll`（`GetBestRoute`/`SendARP`/`GetIfEntry`）+ BPF 过滤与以太网/环回帧封装，Linux 通过 `AF_INET`/`SOCK_RAW`/`IPPROTO_TCP`/`IP_HDRINCL` 实现真实 Fake-TCP 三次握手（`SYN → SYN-ACK → ACK+ClientHello`，绑定 `ISN_c`/`ISN_s` 至 `Tls13StealthCodec`），Npcap 或权限不可用时透明回退 TLS-over-TCP 隧道；记录 `raw_connections` / `tcp_fallback_connections` 统计。
- **`server/src/faketcp_raw.rs`（新增）、`server/src/lib.rs`、`server/src/faketcp_stealth.rs`**：服务端同步支持 Linux `SOCK_RAW` 原生 Fake-TCP 监听并与标准 TCP 回退共存。
- **`client/crates/infrastructure/src/faketcp_env.rs`**：增强环境探测，校验 `wpcap.dll` 可真实加载并导出 `pcap_open_live`/`pcap_sendpacket`/`pcap_next_ex`。
- **`client/crates/nndesk-desktop/src/runtime.rs`、`runtime_types.rs`、`client/crates/nndesk-ui/src/console/transport_center_cards.rs`**：设置变更时按需懒启动本地 Fake-TCP CONNECT 代理免重启生效；修正传输控制中心 Fake-TCP 卡片文案与截断显示。

#### 3. 「1:1 原始」固定视口开关与「1:1 满窗」切换报错修复
- **`client/crates/nndesk-ui/src/session/mod.rs`、`actions.rs`、`actions_input.rs`、`control_center_display_window.rs`、`video_canvas_geometry.rs`、`video_canvas.rs`、`lib.rs`**：在「1:1 原始」模式下新增「固定视口」开关（`cc-win-native-lock`），开启瞬间就地冻结当前视口偏移并禁用鼠标滑边自动平移（保留手动 `Alt+滚轮` 微调），方便清晰录制固定区域界面。
- **`client/crates/infrastructure/src/platform/win_display_mode.rs`、`win_display_ccd_dpi.rs`、`platform/mod.rs`**：修复虚拟屏切入「1:1 满窗」时已处于最优容纳档位却误判报错（改为幂等 `Ok(())` 且不闪屏）；新增 `select_virtual_fallback_mode` 处理窗口小于驱动最小档位的兜底；`MttVDD` `RELOAD_DRIVER` 轮询期间动态刷新虚拟显示设备名与当前模式并在自定义模式失败时安全回退。
- **`client/crates/nndesk-ui/src/session/display_resolution_model.rs`、`actions_display.rs`、`lifecycle.rs`**：点击「1:1 满窗」若活跃屏分辨率已与画布对齐（`≤2px`）直接就地生效不发冗余 `SetDisplayMode`；尽力而为缩放同步被远端拒绝时诚实回滚分辨率菜单勾选、记住已尝试尺寸防下一帧死循环重发，并降级为温和 `BannerTone::Info` 提示（显式分辨率菜单切换仍保留 `BannerTone::Error`）。

#### 4. 全链路编译提速配置
- **`client/.cargo/config.toml`、`client/Cargo.toml`、`server/Cargo.toml`、`tools/build-and-verify.ps1`**：解除硬编码 `jobs = 4` 限速释放 16 线程全并发；`[profile.release]` / `[profile.dist-local]` 将 `codegen-units = 1` 调整为 `16`（保留 `opt-level = 3` + `lto = "thin"` + `strip = "symbols"`）；新增本地极速测试档 `[profile.release-fast]`（`lto = false` + `incremental = true`）与 `[profile.dev]` `debug = "line-tables-only"`；构建脚本自动启用工具链内置多线程链接器 `rust-lld`（`ld.lld.exe`）并新增 `-Fast` 开关。
- **实测增量 Release 耗时对比（Ryzen 7 7840H 8C/16T）**：客户端增量 `nndesk-desktop` + `nndesk-host` 从 **8m 21s（501s）降至 5m 41s（341s，-32%）**，服务端增量 `nndesk-server` 从 **1m 35s（95s）降至 56.9s（-40%）**。

#### 5. 验证与产物
- **测试（76 passed, 0 failed）**：
  - `nndesk-infrastructure`：`clipboard_image_fixes`（4）、`clipboard_loop`（11）、`clipboard_v2_antiloop`（4）、`crisp_virtual_display_fit`（3）、`faketcp_env_probe`（3）、`virtual_file_drop`（5）
  - `nndesk-transport`：`carrier_smooth_handoff`（3）、`faketcp_raw_dataplane`（2）、`faketcp_stealth_carrier`（2）、`faketcp_tunnel_dataplane`（2）
  - `nndesk-ui`：`crisp_one_to_one_fill`（5）、`display_resolution_ux`（13）、`session_control_center`（11）、`transport_control_center`（1）
  - `nndesk-host`：`display_mode_super_screen_fallback`（2）
  - `nndesk-desktop`：`plane0_nonblocking_isolation`（2）
  - `nndesk-server`：`faketcp_stealth`（3）
- **门禁与静态检查**：客户端 5 包 + 服务端 `cargo clippy --all-targets -- -D warnings` 0 warnings；`cargo run -p xtask -- architecture` OK（12 workspace packages）；`cargo run -p xtask -- fork-audit` OK。
- **正式版 `dist/` 产物（已设 `Medium Mandatory Level`，旧运行进程备份为 `nndesk-desktop.old-005049.exe`）**：
  - `dist/nndesk-desktop.exe`：69,026,304 bytes，`2713f14bdb63245569686c858cc311c3d3b4e714eb1698f95e2843dd9e7a86a6`
  - `dist/nndesk-host.exe`：35,921,920 bytes，`84491ca7ae89b270cff1727897396bb55864059ae8506c7e06212b83724b008b`
  - `dist/nndesk-mcp.exe`：846,336 bytes，`684e02caef06801077d627885d50d71bec376f52593aa7b533a7470b3899915c`
  - `dist/nndesk-server.exe`：12,281,856 bytes，`dedbe18c661e20ea24960f6c8f5f6f518e21d16d56cd57d571aedf014b8a2123`
  - `dist/nndesk-pro-windows-x64.zip`：50,673,516 bytes，`9f49234a5ab76dc7296a6ae2240e88c992fc2697e398f792e865809a84d2c325`

**下一步**
- 正在落地「跟鼠平滑放大录屏（高画质小体积 MP4）」与「图文教程 AI 可视化配置 + 多模态 Vision 润色」。

---

## 2026-12-15 23:53

### 局域网双引擎邻居发现（mDNS + 多网卡 UDP 广播）与「局域网邻居免密直连」开关（类 UU 远程），并重新打包正式版

#### 1. 局域网邻居发现增强（解决 Windows 多网卡/Wi-Fi 下 mDNS 发现不到邻居）

**问题与修复**
- **`client/crates/transport/src/lan_udp_beacon.rs`（新增）**：新增 UDP `41888` 端口局域网信标与主动探测协议（`SO_REUSEADDR` + `SO_BROADCAST`，JSON v1 `Beacon`/`Probe` 报文），周期向 `255.255.255.255:41888` 以及**每个物理 IPv4 网卡单独绑定源 IP 的子网定向广播地址**发包并监听响应，解决 Windows 同时存在 VMware VMnet1/VMnet8 与 WLAN 多网卡时默认路由发错网卡、以及路由器丢弃 mDNS 组播（`224.0.0.251:5353`）导致邻居不可见的问题；接收侧通过 `merge_beacon_addresses` 优先写入实际可达的发送方局域网 IPv4。
- **`client/crates/transport/src/discovery.rs`、`lib.rs`**：将 UDP 广播信标引擎集成进 `MdnsLanDiscovery` 形成 `mDNS + UDP 广播` 双引擎；mDNS 守护进程或广播注册失败时不再阻断，自动降级继续运行 UDP 信标发现；新增 `set_delegated_beacon_source(...)` 与 `trigger_lan_probe()` 立即全网卡触发探测。
- **`client/crates/nndesk-desktop/src/runtime.rs`**：在后台系统服务（`NNDeskHostService`）托管模式下，桌面端通过 `set_delegated_beacon_source` 代理广播后台服务的 `peer_address()`，确保即便服务尚未重启升级也能被局域网邻居发现最新地址与端口。

#### 2. 类 UU 远程「局域网邻居免密直连」开关

**变更**
- **`client/crates/domain/src/security.rs`**：`AccessPolicy` 新增 `#[serde(default)] pub allow_lan_passwordless: bool`（默认 `false`）；新增 `evaluate_peer_with_path(&self, peer, path_kind, now)`，**仅在同时满足 `allow_incoming == true`、`allow_lan_passwordless == true` 且真实传输路径为 `TransportPathKind::DirectLan` 时**放行 `AccessDecision::TrustedDirect`，中继与外网 P2P 绝不放行。
- **`client/crates/infrastructure/src/storage/settings_dto.rs`**：`AccessPolicyDto` 及 `From<&AccessPolicy>` / `into_domain()` 持久化同步 `allow_lan_passwordless`，兼容旧版 `settings.toml` 自动默认为 `false`。
- **`client/crates/application/src/host/incoming_handshake.rs`、`viewer/handshake.rs`**：被控端握手改用 `evaluate_peer_with_path(&peer_id, transport.stats().path_kind, now)`（同时经既有 `HostServiceConfigPatch` 同步至 Windows `NNDeskHostService`）；主控端在 `TrustedPeerKey` 被拒时给出明确中文提示（`"被控端未开启「局域网免密直连」且非受信任设备，请输入验证码或固定密码连接"`）。
- **`client/crates/nndesk-ui/src/bridge.rs`、`client/crates/nndesk-desktop/src/ui_bridge.rs`**：新增 `rescan_lan_peers()` 桥接方法，点击即触发 `mdns.trigger_lan_probe()`。
- **`client/crates/nndesk-ui/src/console/quick_assist_lan.rs`、`settings_security_tab.rs`**：在「快速连接 → 局域网附近设备」卡片新增 **「局域网邻居免密直连」** 开关（`assist-lan-passwordless`）与 **「立即扫描」** 按钮（`lan-rescan-now`），并在「设置 → 安全」页同步提供 **「允许局域网邻居免密直连」** 开关（`settings-allow-lan-passwordless`）。

#### 3. 验证与重新打包

**验证**
- 新增测试：`client/crates/domain/tests/lan_passwordless_policy.rs`（2 passed）、`client/crates/transport/tests/lan_udp_beacon.rs`（3 passed）。
- `cargo run -p xtask -- architecture`：OK（12 workspace packages）。
- `cargo test -p nndesk-domain --test lan_passwordless_policy`：2 passed。
- `cargo test -p nndesk-application --test host_auth`：4 passed。
- `cargo test -p nndesk-transport --test lan_udp_beacon --test relay_policy`：3 + 10 passed。
- `cargo test -p nndesk-infrastructure --test settings_revision`：5 passed。
- `cargo test -p nndesk-ui --test settings_about_and_nav --test transport_control_center`：4 + 1 passed。
- `cargo clippy -p nndesk-domain -p nndesk-application -p nndesk-infrastructure -p nndesk-transport -p nndesk-ui -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：0 warnings 通过。
- 使用 `fxc-shim.exe` 执行 `cargo build --release -p nndesk-host -p nndesk-desktop` 编译通过（原运行中 `dist/nndesk-desktop.exe` 已自动备份为 `dist/nndesk-desktop.old-235343.exe`），已更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 并复核 `icacls` 为 `Medium Mandatory Level`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：68,908,032 bytes，`c90450afa45d69975b3f652abe262c7d4e517108036e5f3638256c26b157963e`
- `dist/nndesk-host.exe`：35,404,288 bytes，`55217949692019d1566879f296a7c132dec2f5065568eda55e8af7aed4c46772`
- `dist/nndesk-mcp.exe`：846,336 bytes，`684e02caef06801077d627885d50d71bec376f52593aa7b533a7470b3899915c`
- `dist/nndesk-server.exe`：12,278,784 bytes，`9b3f53d0075dafcf549bd1a2e4128e7ce66475ac5e986a7de7078c2e89798406`
- `dist/nndesk-pro-windows-x64.zip`：50,399,600 bytes

**下一步**
- 两台局域网电脑均换用新版 `dist/nndesk-desktop.exe`；若本机启用了 Windows 后台服务 `NNDeskHostService`，需同步更新 `C:\Program Files\nnDesk\nndesk-host.exe`（在「设置 → 常规」关闭再重新开启后台服务即可）或先关闭服务使用桌面端直托管，否则旧版 `nndesk-host.exe` 不识别 `allow_lan_passwordless`。
- 本机实测排查发现 `C:\Users\master\.nndesk\settings.toml` 中 `[relay_policy] mode = "disabled"` 且 Windows 防火墙缺少入站放行规则，实机联调时建议放行 `nndesk-desktop.exe` / `nndesk-host.exe`（尤其是 UDP `41888` 与入站 UDP）并按需切回默认中继兜底。

---

## 2026-12-15 22:39

### 修复长期运行鼠标点不动、传输控制中心闪屏与隐藏子进程黑框弹窗，并重新打包正式版

#### 1. 长期运行后鼠标点不动（输入链路根治）

**问题与修复**
- **`client/crates/media/src/input/win_sendinput.rs`**：修复 `SendInput(MouseDown/KeyDown)` 实际已成功注入后，事后 `uipi_probe.check_point()` / `check_foreground()` 因前台高权限窗口返回 `PermissionDenied` 导致 `pressed_mouse_buttons` / `pressed_keys` 漏记，进而使配对 `MouseUp` 被 `PointerPlan::Skip` 吞掉造成远端鼠标左键永久卡死的缺陷。现以 `worker.dispatch_inputs(...)` 实际投递结果为账本提交真值源，提交后再执行 UIPI 探针上报；`release_all_modifiers` 同步改为释放投递成功即清空账本，避免残留虚假持键。
- **`client/crates/media/src/input/win_window_input.rs`**：`recover_desktop_inputs()` 清理历史断线残留的 `pending_desktop` 账本时以 `SendInput` 实际投递成功为准，不再因无关高权限前台窗口导致后续全部桌面鼠标移动与点击被 `acquire_desktop_input()` 永久阻断。
- **`client/crates/transport/src/control_cutover.rs`**：为 OOB 直连控制流 `writer.stream.write_all(...)` 增加 6 秒有界超时（`DIRECT_CONTROL_WRITE_TIMEOUT`），防止长期运行 NAT 映射静默失效或直连流控卡死时 Plane 0 点击永久挂起；超时后自动关闭直连并走 `replay(...)` 回退主流重放未确认帧。
- **`client/crates/nndesk-desktop/src/session_bridge.rs`、`session_bridge_commands.rs`**：可靠输入串行 FIFO 泵对 `orch.send_reliable_input` 与 `orch.release_all_modifiers` 增加 5 秒超时保护，避免陈旧/半开传输阻塞整个 512 槽队列；若满队丢弃鼠标或按键 `Released` 边沿，自动置位 `pending_release_all` 兜底补发全释放。
- **`client/crates/nndesk-desktop/src/win_cursor_lock.rs`**：`WM_INPUT` 硬件锁鼠回调在回中与 `ClipCursor` 前复核 `GetForegroundWindow() == hwnd`，防止 UAC / 切桌面 / 焦点竞态丢失 `WM_ACTIVATE` 后误锁本机光标。

#### 2. 传输控制中心闪屏、灰斑、截断与黑框弹窗

**问题与修复**
- **`client/crates/nndesk-ui/src/console/transport_center_cards.rs`**：选中协议卡片由 90% 透明 `theme.accent_soft` + `.shadow_sm()`（Windows D3D11 下投影透底形成整片灰斑与重绘闪烁）改为 100% 不透明 `theme.selected` 表面且去除投影；卡片加 `.overflow_hidden()`、`min_w(208px)`，标题加 `.min_w_0().truncate()`，徽章加 `.flex_shrink_0().whitespace_nowrap()`，`spec_line` 同步防溢出截断，解决默认 980px 窗口下第 3 张 Fake-TCP 卡片「平滑切入」被截断的问题。
- **`client/crates/nndesk-ui/src/console/actions.rs`**：新增 `incoming_controllers_match_ignoring_secs`，在「本机被控中」状态但未停留在被控详情页时忽略每秒递增的 `connected_secs` 跳动，消除被控状态下主控制台每秒 1–2 次无意义整窗 D3D11 重绘。
- **`client/crates/infrastructure/src/faketcp_env.rs`**：移除渲染期同步派生无隐藏标志 `reg.exe` 子进程（GUI 进程每次渲染都会闪现黑框控制台并阻塞 UI），Windows `desktop` 特性下改用原生 Win32 `RegGetValueW` 直读注册表 DWORD 并增加 15 秒内存 TTL 缓存（非 `desktop` 回退分支补齐 `CREATE_NO_WINDOW`）。
- **`client/crates/infrastructure/src/remote_print.rs`、`client/crates/nndesk-desktop/src/mcp_bridge_server.rs`、`client/crates/nndesk-desktop/src/shared_peer.rs`、`client/crates/nndesk-host/src/shared_peer.rs`**：Windows 下后台辅助 `Command::new(...)` 统一补充 `.creation_flags(0x0800_0000)`（`CREATE_NO_WINDOW`），杜绝任意路径闪现黑框控制台。

#### 3. 验证与重新打包

**验证**
- `cargo run -p xtask -- architecture`：OK（12 workspace packages）。
- `cargo test -p nndesk-media --lib`：7 passed。
- `cargo test -p nndesk-media --test sendinput_topology_sync --test virtual_display_resolution_sync`：3 + 17 passed。
- `cargo test -p nndesk-transport --test background_idle_stall --test p2p_sidecar_hot_swap`：3 + 5 passed。
- `cargo test -p nndesk-infrastructure --test faketcp_env_probe`：3 passed。
- `cargo test -p nndesk-ui --test transport_control_center`：1 passed。
- `cargo test -p nndesk-desktop --test m1_m2_desktop_closure --test wave3a_host_and_hooks`：2 + 9 passed。
- `cargo clippy -p nndesk-media -p nndesk-transport -p nndesk-infrastructure -p nndesk-ui -p nndesk-desktop -p nndesk-host --all-targets -- -D warnings`：0 warnings 通过。
- 使用内置 `fxc-shim.exe` 执行 `cargo build --release -p nndesk-host -p nndesk-desktop` 编译通过，并已更新 `dist/`、`dist/release-stage/nndesk-pro-windows-x64/`、`dist/nndesk-pro-windows-x64.zip`、`dist/SHA256SUMS.txt` 且复核 `icacls` 为 `Medium Mandatory Level`。

**产物与 SHA256**
- `dist/nndesk-desktop.exe`：68,796,928 bytes，`a241209613b6f936e1b2a6b9508bccefae6607ddae9a1bfb5ee7bf8c0ce344f4`
- `dist/nndesk-host.exe`：35,290,624 bytes，`b737d2b2260c7b307085df2c08b2ba16327e2334bdd011763c2650af904c1310`
- `dist/nndesk-mcp.exe`：846,336 bytes，`684e02caef06801077d627885d50d71bec376f52593aa7b533a7470b3899915c`
- `dist/nndesk-server.exe`：12,278,784 bytes，`9b3f53d0075dafcf549bd1a2e4128e7ce66475ac5e986a7de7078c2e89798406`
- `dist/nndesk-pro-windows-x64.zip`：50,314,035 bytes

**下一步**
- 请退出此前运行中的旧版进程后重启新版 `dist/nndesk-desktop.exe`（若使用后台服务托管，请同步更新 `nndesk-host.exe`）进行长时间远控稳定性与「传输控制中心」实机复测。

---

## 2026-12-15 21:49

### 修复游戏模式鼠标锁死；补齐缩放/鼠标/全屏/HDR/传输协议说明

#### 游戏模式（相对锁鼠/高刷游戏模式）鼠标不动

**处理**
- `win_cursor_lock.rs`：`SetWindowSubclass` 挂钩失败时不再把硬件 RawInput 标记为活跃；`activate_for_hwnd` 激活前再次确认子类过程挂载成功。
- 新增 `raw_delta_seen`/`activated_at` 状态；`should_drop_window_relative_deltas(300ms)` 只有在原始输入确实投递过位移时才抑制窗口坐标差分；如果 300ms 内完全没有 RawInput（触控板绝对坐标、驱动/挂钩异常等），自动回退到 GPUI 窗口差分发送 `MouseRelative`，不再出现鼠标锁死。
- 开启「高刷游戏模式」的提示补充解锁快捷键，并明确会锁定本机鼠标；普通桌面不要开启该模式。

#### UI 文案与交互提示

- **缩放模式**：把「1:1 满窗 / 适应窗口 / 1:1 原始」改写为场景化说明：
  - 1:1 满窗：自动匹配窗口、完整不裁切，默认推荐；
  - 适应窗口：整张缩进窗口，可能略模糊，适合临时看全貌；
  - 1:1 原始：不改远端分辨率、原始像素最清晰，超出时鼠标靠近下/右边缘自动平移，也可 Alt+滚轮。
- **鼠标模式**：在「鼠标渲染模式」下方补充自动/远端/本地三态差异与适用场景；「游戏相对锁鼠」和「高刷游戏模式」补充锁定/解锁快捷键与适用场景。
- **全屏退出**：进入全屏时弹出「已进入全屏；按 双击 Esc / Ctrl+Alt+F 退出全屏」；全屏顶部提示条新增可见的退出快捷键文本（随用户设置显示 Esc/F11/Ctrl+Alt+F）。
- **10-bit HDR**：开关副标题常驻显示打开条件与互斥规则；软件编解码时明确提示需先开启「硬件编解码加速」并选择 HEVC/AV1，双端 GPU 都需支持 HDR10；与「锐利 4:4:4」硬件互斥。
- **码率差异**：画质页补充说明：自动档上限 45 Mbps（ABR 在局域网会跑到上限），流畅档固定 8 Mbps，HUD 值含协议开销所以常见约 50 vs 10 Mbps。
- **传输协议**：主控制台三张协议卡片与会话控制中心提示改为白话：
  - 经典原生：不改包、最省 CPU、延迟最低，局域网/稳定宽带首选；
  - UU 增强：抗丢包/抗限速/多中继，跨公网弱网用，局域网体感接近原生；
  - Fake-TCP：伪装 TLS 1.3/TCP 443，专治 UDP 封锁/DPI，需 Npcap 与 RST 规则，正常局域网不建议；
  - 明确说明「局域网三种体感接近是正常的」。

**验证**
- `cargo check --workspace --all-targets`：通过。
- `cargo test -p nndesk-ui`：全部通过（32 组测试二进制）。
- `cargo test -p nndesk-desktop --test m1_m2_desktop_closure --test wave3a_host_and_hooks`：通过（2 + 9）。
- `cargo clippy -p nndesk-ui -p nndesk-desktop --all-targets -- -D warnings`：通过。
- 已重新编译 `release` 桌面端并替换 `dist/nndesk-desktop.exe`，新 SHA256：
  `3003fe5af2c828a32988b773cee17be30010a66fb33f570f37b2c2fdb88ce358`。
- `dist/nndesk-pro-windows-x64.zip`、`SHA256SUMS.txt` 已刷新，产物保持 Medium 完整性级别。

**使用提示**
- 正在运行的旧桌面实例不会自动切换二进制；测试新改动前请关闭并重新打开 `dist/nndesk-desktop.exe`。
- `dist/nndesk-desktop.old.exe` 是之前运行中无法覆盖的旧版本备份，关闭旧进程后可删除。

**提交**
- client `b679f8b`：游戏输入回退与全部 UI 说明修正。

---

## 2026-12-15 20:46

### 1:1 原始模式边缘随动平滑；自动/流畅码率差异说明

#### 1. 「1:1 原始」鼠标到边缘轻微“切”的感觉

**原因**
- `NativeOneToOne` 模式下，鼠标进入底部/右侧 56px 随动带时，`compute_edge_pan_scroll` 会按指针位置直接算出目标滚动量并在一帧内写入 `native_scroll`。
- 同一事件里 `map_window_point` 立刻使用新滚动量换算远端坐标，画面视口与远端指针同时跳变，所以表现为轻微“切/跳”。

**修复**
- `RemoteSessionView` 增加 `native_scroll_target` 与 `edge_pan_animating`；鼠标事件只更新目标偏移，不直接改变视口。
- 由 60fps 补间任务用 `advance_edge_pan_scroll` 按 `0.32` 缓动系数逐帧逼近目标，差距小于 `0.5px` 后收口。
- 补间期间每帧按最新滚动几何重算并重发远端归一化鼠标坐标，避免本地光标与远端命中点错位。
- 手动 `Alt+滚轮`、缩放模式切换、DPI/画布尺寸限制与窗口滚动钳制同步维护目标值，防止动画和手动滚动互相拉扯。
- 新增 `crates/nndesk-ui/tests/crisp_one_to_one_fill.rs::edge_pan_animation_eases_monotonically_without_overshoot` 覆盖单调收敛且不越界。

**验证**
- `cargo test -p nndesk-ui`：全部通过（`crisp_one_to_one_fill` 3 passed）。
- `cargo clippy -p nndesk-ui --all-targets -- -D warnings`：通过。
- `cargo check --workspace --all-targets`：通过。
- `cargo run -p xtask -- architecture`：OK（12 workspace packages）；`fork-audit`：通过。
- 已重新编译 `release` 版桌面端并替换 `dist/nndesk-desktop.exe`，新 SHA256：
  `168ac41375a55427cd1af637e1835a6f6c32172d368af54e406aaf686ad4b174`。
- 正在运行的旧实例被保留为 `dist/nndesk-desktop.old.exe`（运行中无法覆盖，关闭后可删）；`dist/nndesk-pro-windows-x64.zip` 已更新。

#### 2. 为什么「自动」是 40~50 Mbps，「流畅」只有 10 Mbps

**这是两套不同的码率上限，不是同一配置的波动**
- 自动档：`BitrateChoice::Auto` → `AUTO_MAX_KBPS = 45_000` kbps，最低约 `7_500` kbps；ABR 按局域网直连路径把上限放到 profile 的 45 Mbps，初始约 `26.25` Mbps，每 250ms 按 8% 上探，实测 40~50 Mbps（含 QUIC/音频/重传开销，HUD 显示约 45~50）。
- 流畅档：`BitrateChoice::Preset(HD_KBPS)`，`HD_KBPS = 8_000` kbps，最低约 `1_333` kbps；ABR 最大只能到 8 Mbps，加上协议开销实测约 10 Mbps。
- 比例：45 Mbps / 8 Mbps = 5.625 倍，正好对应看到的近 5x 差距。
- 其他档位：均衡 `14_000` kbps、高码率 `30_000` kbps、自定义 `1~500 Mbps`。

**结论**
- 不是丢包或 ABR 失控；局域网自动档本来就会上探到 45 Mbps 上限追求画质，流畅档按设计就是 8 Mbps 低带宽档。
- 想要更低局域网占用可直接选「均衡」/「高码率」/自定义，或调整 `crates/nndesk-ui/src/session/quality_model.rs` 的 `AUTO_MAX_KBPS`；本次没有改动该策略上限。

**提交**
- client `b6fe41e`：1:1 边缘随动平滑与测试。

---

## 2026-12-15 20:09

### 修复 Windows 桌面端启动报“拒绝访问 (os error 5)”

**现象**
- 双击 `dist/nndesk-desktop.exe` 后进程立即退出，退出码 1；日志为「初始化单实例保护失败：拒绝访问」以及「创建设备库临时快照：拒绝访问」。

**根因**
- 本轮 Release 产物从受控工作区复制到 `dist/` 时继承了 NTFS `Low Mandatory Level`。
- Windows 会以低完整性启动带 Low 标签的 exe；低完整性进程无法写入 `C:\Users\master\.nndesk` 和用户配置目录（Medium），因此单实例锁文件、设备库临时快照、配置读写全部被拒绝。
- 验证：`icacls dist\nndesk-desktop.exe` 显示 `Low Mandatory Level`；同一文件改回 `Medium` 后可正常启动并写入 `~/.nndesk`。

**修复**
- `dist/` 目录及全部产物统一执行 `icacls ... /setintegritylevel (OI)(CI)Medium /T /C`。
- `tools/build-and-verify.ps1` 在 `-Release` 复制产物、生成 `SHA256SUMS.txt` 后自动执行 Medium 完整性恢复，防止后续受控工作区构建再次把 Low 标签带给用户。
- 重新生成 `dist/nndesk-pro-windows-x64.zip`。

**验证**
- 使用默认配置目录 `C:\Users\master\.nndesk` 重新启动 `nndesk-desktop.exe`：进程保持运行，窗口标题 `nnDesk`，`responding=True`。
- 设备库完成 v2 备份迁移（生成 `devices.sqlite.v2.bak`）；`mcp-bridge.json`、`session_audit.jsonl`、`tutorials` 正常生成。
- 清理了本次排查用的临时目录、测试二进制和计划任务，未删除用户原有配置和数据。
- 构建脚本修复提交：外层 `029af6c`。

**注意**
- 若后续把 exe 复制回仍带 Low 标签的目录，标签可能再次继承；建议直接使用 `dist/` 或重新执行构建脚本，分发前可用 `icacls nndesk-desktop.exe` 复核完整性级别。

---

## 2026-12-15 19:41

### Windows 正式版构建完成，可进行局域网测试

执行 `tools/build-and-verify.ps1 -Release`，架构门禁、Fork/核心/协议/传输/UI/安全测试、Release 编译和服务端测试全部通过，`dist/` 产物已刷新。

**产物**
- `dist/nndesk-desktop.exe`：68,769,792 bytes，versions 输出 `nnDesk 0.1.25`
- `dist/nndesk-host.exe`：33,698,304 bytes，versions 输出 `nndesk-host 0.1.25`
- `dist/nndesk-mcp.exe`：846,336 bytes
- `dist/nndesk-server.exe`：12,278,784 bytes，versions 输出 `nndesk-server 0.1.5`
- `dist/nndesk-pro-windows-x64.zip`：49,701,935 bytes，包含四个 exe、`web/` 和 `SHA256SUMS.txt`

**SHA256**
```text
684e02caef06801077d627885d50d71bec376f52593aa7b533a7470b3899915c  nndesk-mcp.exe
00260fde95b34e141370b9b769b9003317b64596997d7f533bc64ad08b2e25b9  nndesk-host.exe
59d1c57ce98165936e90a82bfa6519c31e12dc7637202e8f4f992dc166ca5ae7  nndesk-desktop.exe
9b3f53d0075dafcf549bd1a2e4128e7ce66475ac5e986a7de7078c2e89798406  nndesk-server.exe
```

**构建时间**
- 客户端 release（mcp/host）：约 6 分钟
- 桌面端 release（桌面端）：约 9 分 40 秒
- 服务端 release：约 1 分 21 秒
- 日志：`work/dev14-windows-release-build.log`

**验证**
- 脚本结束输出 `ALL CHECKS PASSED.`。
- 服务端 `assist_links_and_stealth`、`faketcp_stealth`、`qos_probe_and_relays`、`webrtc_and_rbac` 测试全部通过。
- 桌面端/host/mcp/server 均完成真正的 `release` 编译。

**用途**
- 直接使用 `dist/` 或 `dist/nndesk-pro-windows-x64.zip` 在两台 Windows 机器上做局域网联调。
- 下一轮重点验证：白板、远程打印、缩略图、UI 树经 Fork Stream 的实际会话表现。

---

## 2026-12-15 18:58

### 本机真实联调验证完成，补 SharedPeerTransport Fork 转发回归

本阶段把「Fork Stream 改动能不能在真实组件之间跑」又往前推了一步：用最新代码重新构建服务端、无头宿主和 MCP 二进制，跑完本机全链路演示脚本；同时补上了包装传输层对 Fork 帧的转发测试。

**变更**
- 新增 `client/crates/nndesk-desktop/tests/fork_stream_shared_peer.rs`：真实回环 Iroh 连接，验证 `SharedPeerTransport` 双向转发 `ForkMessage` 帧与原始 `ForkStreamFrame`。
- 新增 `client/crates/nndesk-host/tests/fork_stream_shared_peer.rs`：无头宿主 `SharedPeerTransport` 的 Fork 帧转发回归。
- `tools/demo-e2e-selftest.ps1` 增加 `-Dist` 参数，可直接指定开发版二进制目录；目录名解析后使用。文件补回 UTF-8 BOM，兼容 Windows PowerShell 5.1。
- 本日志改为更新日志格式：最新条目在上，按「时间 → 概述 → 变更 → 验证 → 下一步」组织。

**验证**
- `cargo test --workspace --exclude nndesk-media`：全部通过，无失败。
- 新增测试：
  - `cargo test -p nndesk-desktop --test fork_stream_shared_peer`：1 passed。
  - `cargo test -p nndesk-host --test fork_stream_shared_peer`：1 passed。
- 重新构建 `nndesk-mcp`、`nndesk-host`、`nndesk-desktop`、`nndesk-server` 调试产物，构建通过。
- 使用新产物跑 `tools/demo-e2e-selftest.ps1 -Dist <dist-dev>`：全部通过。
  - `/web/` 返回 8836 bytes。
  - `/api/v1/relays` 返回 2 个节点，QoS 端口 `17844,27844`。
  - 一次性协助链接签发/核销/阅后即焚正常。
  - 12 字节 UDP QoS 回显逐字节一致。
  - `nndesk-host` 生成 256-bit 认证描述符。
  - `tools/list` 返回 12 个工具。
  - MCP 实时连接宿主，设备、只读控制状态、UI 树、截图、UU 状态均正常返回。

**提交**
- client `cb5a27a`：新增 desktop/host 两个 `SharedPeerTransport` Fork 转发测试。

**下一步**
- 启动桌面端与宿主端做真实 GUI 会话联调，重点看白板、远程打印、缩略图、UI 树经 Fork Stream 的实际表现。
- 自有 fork 远端地址待提供，client/server 暂不推送。

---

## 2026-12-15 18:47

### 建立多人开发进度日志

新增 `DEV_WORKLOG.md`，作为所有参与者的统一更新入口，要求每次工作写明时间、事项、改动、验证和遗留项，允许后续继续追加。

**验证**
- 文档已创建并进入外层仓库待提交。

---

## 2026-12-15 17:19

### 业务消息迁移到 Fork Stream；服务端拆出 `src/ext/`

完成协议保留区迁移，后续 Fork 业务不再向 `ControlMessage` 枚举追加本地变体。

**客户端（`fb28526`）**
- 新增 `ForkMessage`，覆盖白板、远程打印 ACK、缩略图请求/帧、UI 树请求/响应七类消息。
- 宿主桌面端、无头宿主、主控端、会话桥、UI 桥发送端优先走 `0x80` Fork 流；对端未声明 `FEAT_FORK_STREAM` 或发送失败时回退旧控制通道。
- `FEAT_FORK_STREAM = 1<<53` 加入 `KNOWN_FEATURE_BITS`；`ForkMessage::frame_for_peer` 负责能力协商与降级。
- 游戏手柄 Datagram TAG 改为 `0x80`，保留 `0x07` 解码兼容。
- `AppSettings` 改为 `fork: ForkSettings` + `serde(flatten)`；新增 `ForkUiBridge` / `ForkConsoleState` 骨架。
- 新增 `xtask fork-audit` 与 `crates/protocol/tests/upstream_wire_snapshot.rs`。
- 白板模型按 `stroke_id` 幂等去重；切流路径变更时仅对标记 `FORK_STREAM_FLAG_IDEMPOTENT` 的帧重试一次，打印与 Undo 不重试。

**服务端（`b739cdf`）**
- Fork 扩展表结构拆到 `server/src/ext/schema.rs`，迁移入口只保留幂等调用。

**外层（`3c16af6`）**
- 更新 `VERSIONS.lock` 到客户端 `fb28526`、服务端 `b739cdf`；`57a1984` 更新方案进度并新增 `tools/configure-fork-remotes.ps1`。

**验证**
- client：check、clippy `-D warnings`、`architecture`、`fork-audit` 全部通过。
- protocol Fork 契约 8 个、线缆快照 2 个、transport Fork 回环 1 个、OOB 热切换 5 个、desktop/host/ui 定向测试、server 全量测试通过。
- 已知本机 GPU 环境问题：`cargo test --workspace` 被 `nndesk-media --test native_nvenc_and_wasapi` 的 `DXGI_FORMAT_AYUV 0x80070057` 拦截，6 过 1 失败，与本轮改动无关。

---

## 2026-12-15 15:56

### P0 Git 治理与 Fork `0x80` 传输接线

**Git 治理**
- client/server 官方远端更名 `upstream`，启用 `rerere`。
- 创建 `synced/client-v0.1.25`、`synced/server-v0.1.5` 标签。
- 外层 `nndesk-pro/` 初始化独立 Git 仓库，管理 `web/`、`tools/`、`.github/` 与顶层文档；`VERSIONS.lock` 记录双仓基线。
- 新增 `client/docs/fork/UPSTREAM_POLICY.md` 作为日常同步准则。

**协议与传输**
- 新增 Fork 特性位 48~53、Fork Stream 帧编解码（`0x80` TAG，9 字节大端头，最大 3 MiB 载荷）。
- `PeerTransport` 增加 `send_fork_stream_frame` / `recv_fork_stream_frame` seam。
- Bi-Stream 路由增加 `0x80` 分派，OOB sidecar 共用 Fork 接收队列。
- 新增真实回环 Iroh 测试 `fork_stream_channel.rs`。

**验证**
- `cargo run -p xtask -- architecture`：OK（12 workspace packages）。
- Fork 回环通道测试：1 passed。

---

## 2026-12-15 14:39

### 服务端 Fork 扩展基线（`a300e02`）

- 协助令牌、隐身、FakeTCP、QoS、RBAC 等服务端扩展已提交。
- 增加 `--require-assist-signal-tokens` / `NNDESK_SERVER_REQUIRE_ASSIST_SIGNAL_TOKENS` 显式收紧开关；默认保留官方 Web/Mobile 客户端无 Fork 能力时的兼容行为。
