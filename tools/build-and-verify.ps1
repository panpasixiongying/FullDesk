# 一键构建与全量验收脚本（nndesk-pro：nnDesk v0.1.20 + UU 企业级可开关算法引擎 + Safe AI MCP Gateway）
param(
    [switch]$Release,
    [switch]$Fast,
    [switch]$SkipServer
)

$ErrorActionPreference = "Stop"
function Invoke-Checked {
    param([scriptblock]$Cmd)
    & $Cmd
    if ($LASTEXITCODE -ne 0) {
        throw "Command exited with non-zero code $LASTEXITCODE"
    }
}
$gccBin = if (Test-Path "D:\tools\w64devkit\bin\gcc.exe") { "D:\tools\w64devkit\bin" } else { "D:\dev\env\mingw64\bin" }
$env:Path = "$gccBin;D:\dev\env\cargo\bin;D:\dev\git\cmd;" + $env:Path
$env:CARGO_HOME = "D:\dev\env\cargo"
$env:RUSTUP_HOME = "D:\dev\env\rustup"
$env:RUSTUP_TOOLCHAIN = "1.98.1-x86_64-pc-windows-gnu"

# 自动启用工具链内置多线程链接器 rust-lld（ld.lld.exe）替代单线程 GNU ld.exe
$rustcSysroot = (& rustc --print sysroot 2>$null).Trim()
$gccLdDir = if ($rustcSysroot) { Join-Path $rustcSysroot "lib\rustlib\x86_64-pc-windows-gnu\bin\gcc-ld" } else { "" }
if ($gccLdDir -and (Test-Path (Join-Path $gccLdDir "ld.lld.exe"))) {
    $gccLdArg = $gccLdDir -replace '\\', '/'
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = "-C link-arg=-B$gccLdArg -C link-arg=-fuse-ld=lld -C link-arg=-Wl,--exclude-all-symbols"
    Write-Host "已启用多线程链接器 rust-lld ($gccLdArg/ld.lld.exe)" -ForegroundColor Green
}

$buildProfileArgs = if ($Fast) { @('--profile', 'release-fast') } else { @('--release') }
$buildProfileDir = if ($Fast) { 'release-fast' } else { 'release' }

$ClientDir = Join-Path $PSScriptRoot "..\client"
$ServerDir = Join-Path $PSScriptRoot "..\server"

Write-Host "=== [1/4] 客户端 DDD 架构门禁 (xtask architecture) ===" -ForegroundColor Cyan
Push-Location $ClientDir
Invoke-Checked { cargo run -p xtask -- architecture }

Write-Host "=== [2/4] 核心算法、A/B 开关、Safe MCP IPC、媒体规则、屏幕墙/白板与安全加固测试 ===" -ForegroundColor Cyan
Invoke-Checked { cargo test -p nndesk-domain -p nndesk-uu-engine -p nndesk-mcp -p nndesk-protocol -p nndesk-application }
Invoke-Checked { cargo test -p nndesk-transport --features webrtc-host --test uu_engine_abr_ab --test abr --test uu_dataplane_and_relay --test faketcp_stealth_carrier --test faketcp_tunnel_dataplane --test carrier_smooth_handoff --test webrtc_assist_answerer }
Invoke-Checked { cargo test -p nndesk-infrastructure --test file_guard_uu_hardening --test settings_revision --test mcp_ipc_and_remote_print --test phase3_whiteboard_uia_gamepad --test session_audit_and_gamepad --test faketcp_env_probe --test crisp_virtual_display_fit --test cross_platform_parity --test tutorial_recorder_and_export }
Invoke-Checked { cargo test -p nndesk-media --test uu_capability_rules --test sendinput_topology_sync }
Invoke-Checked { cargo test -p nndesk-ui --test uu_engine_ui_and_hud --test settings_about_and_nav --test phase2_screen_wall_and_whiteboard --test transport_control_center --test crisp_one_to_one_fill --test fullscreen_exit_shortcut --test enterprise_panels_and_audit --test viewport_geometry --test session_control_center --test tutorial_studio_nav }

if ($Release) {
    Write-Host "=== [3/4] 构建 $buildProfileDir 产物 (nndesk-mcp / nndesk-host / nndesk-desktop) ===" -ForegroundColor Cyan
    Invoke-Checked { cargo build @buildProfileArgs -p nndesk-mcp -p nndesk-host }
    $hasFxc = (Get-Command fxc.exe -ErrorAction SilentlyContinue) -or (Test-Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\fxc.exe")
    if ($hasFxc) {
        Invoke-Checked { cargo build @buildProfileArgs -p nndesk-desktop }
    } else {
        $shimSrc = Join-Path $PSScriptRoot "fxc-shim.c"
        $shimExe = Join-Path "D:\dev\env\cache\rust-build" "fxc-shim.exe"
        if (Test-Path $shimSrc) {
            New-Item -ItemType Directory -Force -Path (Split-Path $shimExe -Parent) | Out-Null
            if (-not (Test-Path $shimExe) -or ((Get-Item $shimSrc).LastWriteTime -gt (Get-Item $shimExe).LastWriteTime)) {
                Write-Host "未检测到 Windows SDK fxc.exe：自动编译内置 d3dcompiler_47.dll 着色器编译器 ($shimExe)..." -ForegroundColor Yellow
                Invoke-Checked { gcc -O2 -s -o $shimExe $shimSrc }
            }
            $env:GPUI_FXC_PATH = $shimExe
            Write-Host "使用内置 d3dcompiler_47.dll 着色器编译器执行 $buildProfileDir 构建（嵌入全部 DXBC 着色器、零外部路径依赖）" -ForegroundColor Green
            Invoke-Checked { cargo build @buildProfileArgs -p nndesk-desktop }
        } else {
            Write-Warning "未检测到 Windows SDK fxc.exe 且缺少 fxc-shim.c：回退 --profile dist-local。"
            Invoke-Checked { cargo build --profile dist-local -p nndesk-desktop }
        }
    }
}
Pop-Location

if (-not $SkipServer) {
    Write-Host "=== [4/4] 服务端多中继与 UU L1 多端口 QoS 探测测试 ===" -ForegroundColor Cyan
    Push-Location $ServerDir
    Invoke-Checked { cargo clippy --all-targets -- -D warnings }
    Invoke-Checked { cargo test --test qos_probe_and_relays --test assist_links_and_stealth --test webrtc_and_rbac --test faketcp_stealth }
    if ($Release) {
        Invoke-Checked { cargo build @buildProfileArgs }
    }
    Pop-Location
}

if ($Release) {
    $DistDir = Join-Path $PSScriptRoot "..\dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $desktopProfile = if ($hasFxc -or $env:GPUI_FXC_PATH) { $buildProfileDir } else { 'dist-local' }
    $artifacts = [ordered]@{
        'FullDesk-mcp.exe'           = @{ Profile = $buildProfileDir; Src = 'FullDesk-mcp.exe' }
        'FullDesk-host.exe'          = @{ Profile = $buildProfileDir; Src = 'FullDesk-host.exe' }
        'FullDesk-log-collector.exe' = @{ Profile = $buildProfileDir; Src = 'FullDesk-log-collector.exe' }
        'FullDesk.exe'               = @{ Profile = $desktopProfile;  Src = 'FullDesk.exe' }
    }
    if (-not $SkipServer) {
        $artifacts['FullDesk-server.exe'] = @{ Profile = $buildProfileDir; Src = 'FullDesk-server.exe' }
    }
    $buildDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'D:\dev\env\cache\rust-build' }
    foreach ($distName in $artifacts.Keys) {
        $spec = $artifacts[$distName]
        $srcPath = Join-Path (Join-Path $buildDir $spec.Profile) $spec.Src
        Copy-Item -LiteralPath $srcPath -Destination (Join-Path $DistDir $distName) -Force
    }
    $artifacts.Keys | ForEach-Object { Get-Item -LiteralPath (Join-Path $DistDir $_) } | ForEach-Object {
        $h = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
        "$h  $($_.Name)"
    } | Out-File -Encoding ascii (Join-Path $DistDir "SHA256SUMS.txt")

    # 受控构建工作区可能让产物继承 Low Mandatory Level；低完整性进程无法写入用户数据目录，
    # 分发前统一将 dist 目录及产物切回 Medium，避免用户双击后报“拒绝访问 (os error 5)”。
    if (Get-Command icacls.exe -ErrorAction SilentlyContinue) {
        & icacls.exe $DistDir /setintegritylevel '(OI)(CI)Medium' /T /C | Out-Null
    }
}

Write-Host "`nALL CHECKS PASSED." -ForegroundColor Green
