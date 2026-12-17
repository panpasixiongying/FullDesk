<#
.SYNOPSIS
    nnDesk-Pro Windows 一键安全升级、SHA256 校验、自动备份与失败自动回滚脚本。
.DESCRIPTION
    默认将 dist\nndesk-desktop.exe 与 dist\nndesk-host.exe 安全部署至 C:\Program Files\nnDesk：
    1. 强校验 dist\SHA256SUMS.txt 哈希完整性；
    2. 备份旧版 nnDesk.exe / nndesk-host.exe 至带时间戳的 _backup_<ts> 目录；
    3. 优雅停止 NNDeskHostService 与运行中进程；
    4. 原子替换目标二进制并重新拉起服务，10 秒内探活确认 Running；
    5. 若新服务启动异常，自动从备份回滚并恢复旧版服务；
    6. 支持 -DryRun 预演与 -Rollback 一键回滚至最近备份。
#>
param(
    [string]$InstallDir = "C:\Program Files\nnDesk",
    [string]$DistDir = (Join-Path $PSScriptRoot "..\dist"),
    [switch]$DryRun,
    [switch]$Rollback,
    [switch]$LaunchDesktop,
    [switch]$SkipService
)

$ErrorActionPreference = "Stop"
$ServiceName = "NNDeskHostService"

function Test-IsAdministrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Verify-DistSha256 {
    param([string]$RootDir, [string[]]$Files)
    $sumsPath = Join-Path $RootDir "SHA256SUMS.txt"
    if (-not (Test-Path $sumsPath)) {
        throw "缺少校验清单：$sumsPath，请先执行 build-and-verify.ps1 -Release 生成产物。"
    }
    $expected = @{}
    foreach ($line in Get-Content $sumsPath) {
        $trimmed = $line.Trim()
        if ($trimmed -match '^([0-9a-fA-F]{64})\s+(.+)$') {
            $expected[$Matches[2].Trim()] = $Matches[1].ToLower()
        }
    }
    foreach ($name in $Files) {
        $fullPath = Join-Path $RootDir $name
        if (-not (Test-Path $fullPath)) {
            throw "缺少待部署产物：$fullPath"
        }
        if (-not $expected.ContainsKey($name)) {
            throw "SHA256SUMS.txt 中未找到 $name 的校验值，拒绝部署。"
        }
        $actual = (Get-FileHash $fullPath -Algorithm SHA256).Hash.ToLower()
        if ($actual -ne $expected[$name]) {
            throw "产物 $name SHA256 校验不匹配！期望 $($expected[$name])，实际 $actual"
        }
        Write-Host "  [SHA256 OK] $name ($($actual.Substring(0,12))...)" -ForegroundColor Green
    }
}

function Stop-NnDeskRuntime {
    param([bool]$NoService)
    if (-not $NoService) {
        $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
        if ($svc -and $svc.Status -ne 'Stopped') {
            Write-Host "  正在停止服务 $ServiceName ..." -ForegroundColor Yellow
            Stop-Service -Name $ServiceName -Force -ErrorAction Stop
            $svc.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(10))
        }
    }
    foreach ($procName in @("nnDesk", "nndesk-desktop", "nndesk-host")) {
        $procs = Get-Process -Name $procName -ErrorAction SilentlyContinue
        if ($procs) {
            Write-Host "  正在关闭进程 $procName (Count=$($procs.Count))..." -ForegroundColor Yellow
            $procs | Stop-Process -Force -ErrorAction SilentlyContinue
        }
    }
    Start-Sleep -Milliseconds 600
}

function Start-And-VerifyService {
    param([bool]$NoService)
    if ($NoService) { return $true }
    $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
    if (-not $svc) {
        Write-Host "  未检测到已注册的 $ServiceName 服务，跳过服务拉起。" -ForegroundColor Yellow
        return $true
    }
    Start-Service -Name $ServiceName -ErrorAction Stop
    for ($i = 0; $i -lt 20; $i++) {
        Start-Sleep -Milliseconds 500
        $svc.Refresh()
        if ($svc.Status -eq 'Running') {
            Write-Host "  [SERVICE OK] $ServiceName 已恢复运行 (Running)" -ForegroundColor Green
            return $true
        }
    }
    return $false
}

function Restore-FromBackup {
    param([string]$BackupPath, [string]$TargetDir)
    Write-Host "=== 正在从备份目录回滚：$BackupPath ===" -ForegroundColor Yellow
    Stop-NnDeskRuntime -NoService $SkipService.IsPresent
    foreach ($f in @("nnDesk.exe", "nndesk-host.exe")) {
        $b = Join-Path $BackupPath $f
        if (Test-Path $b) {
            Copy-Item -Force $b (Join-Path $TargetDir $f)
            Write-Host "  [RESTORED] $f" -ForegroundColor Green
        }
    }
    $ok = Start-And-VerifyService -NoService $SkipService.IsPresent
    if (-not $ok) {
        throw "回滚后服务仍未进入 Running 状态，请检查系统事件日志。"
    }
    Write-Host "回滚完成。" -ForegroundColor Green
}

if ($Rollback) {
    $latestBackup = Get-ChildItem -Path $InstallDir -Directory -Filter "_backup_*" -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if (-not $latestBackup) {
        throw "在 $InstallDir 下未找到任何 _backup_* 备份目录。"
    }
    if ($DryRun) {
        Write-Host "[DRY-RUN] 将从 $($latestBackup.FullName) 回滚至 $InstallDir" -ForegroundColor Cyan
        exit 0
    }
    if (-not (Test-IsAdministrator)) {
        throw "执行真实回滚需要管理员权限，请以「以管理员身份运行」打开 PowerShell。"
    }
    Restore-FromBackup -BackupPath $latestBackup.FullName -TargetDir $InstallDir
    exit 0
}

Write-Host "=== [1/4] 校验 dist 正式发布产物 SHA256 ===" -ForegroundColor Cyan
Verify-DistSha256 -RootDir $DistDir -Files @("nndesk-desktop.exe", "nndesk-host.exe")

$desktopSrc = Join-Path $DistDir "nndesk-desktop.exe"
$hostSrc = Join-Path $DistDir "nndesk-host.exe"
$desktopDst = Join-Path $InstallDir "nnDesk.exe"
$hostDst = Join-Path $InstallDir "nndesk-host.exe"
$backupDir = Join-Path $InstallDir ("_backup_" + (Get-Date -Format "yyyyMMdd_HHmmss"))

if ($DryRun) {
    Write-Host "=== [DRY-RUN] 升级预演（未修改任何文件或服务） ===" -ForegroundColor Cyan
    Write-Host "  源桌面端: $desktopSrc -> $desktopDst"
    Write-Host "  源宿主端: $hostSrc -> $hostDst"
    Write-Host "  备份目录: $backupDir"
    Write-Host "  目标服务: $ServiceName (SkipService=$($SkipService.IsPresent))"
    Write-Host "DRY-RUN PASSED." -ForegroundColor Green
    exit 0
}

if (-not (Test-IsAdministrator)) {
    throw "替换 $InstallDir 与启停 $ServiceName 需要管理员权限，请右键「以管理员身份运行」PowerShell。"
}

New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null

Write-Host "=== [2/4] 备份当前安装版本至 $backupDir ===" -ForegroundColor Cyan
foreach ($f in @("nnDesk.exe", "nndesk-host.exe")) {
    $existing = Join-Path $InstallDir $f
    if (Test-Path $existing) {
        Copy-Item -Force $existing (Join-Path $backupDir $f)
        Write-Host "  [BACKUP] $f" -ForegroundColor Green
    }
}

Write-Host "=== [3/4] 停止旧进程并部署新版 ===" -ForegroundColor Cyan
try {
    Stop-NnDeskRuntime -NoService $SkipService.IsPresent
    Copy-Item -Force $desktopSrc $desktopDst
    Copy-Item -Force $hostSrc $hostDst
    Write-Host "  [DEPLOYED] nnDesk.exe & nndesk-host.exe" -ForegroundColor Green

    Write-Host "=== [4/4] 拉起并探活 $ServiceName ===" -ForegroundColor Cyan
    $healthy = Start-And-VerifyService -NoService $SkipService.IsPresent
    if (-not $healthy) {
        throw "$ServiceName 在 10 秒内未进入 Running 状态"
    }
} catch {
    Write-Warning "升级过程中发生异常：$($_.Exception.Message)，正在触发自动回滚..."
    Restore-FromBackup -BackupPath $backupDir -TargetDir $InstallDir
    throw
}

if ($LaunchDesktop) {
    Start-Process -FilePath $desktopDst -WorkingDirectory $InstallDir
}
Write-Host "`nnnDesk-Pro 升级完成！（如需撤销可运行：.\tools\upgrade-nndesk-pro.ps1 -Rollback）" -ForegroundColor Green
