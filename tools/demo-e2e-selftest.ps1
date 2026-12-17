# 本机真实演示环境一键端到端实测脚本（nndesk-server + /web/ + nndesk-host + nndesk-mcp 全链路联调）
param(
    [string]$Dist = ""
)

$ErrorActionPreference = "Stop"

$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
if ([string]::IsNullOrWhiteSpace($Dist)) {
    $Dist = Join-Path $Root "dist"
}
$Dist = (Resolve-Path $Dist).Path
$WebDir = Join-Path $Root "web"
$SrvData = Join-Path $Dist "_demo_server_data"
$HostData = Join-Path $Dist "_demo_host_data"

Remove-Item -Recurse -Force $SrvData, $HostData -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $SrvData, $HostData | Out-Null

$srvProc = $null
$hostProc = $null

try {
    Write-Host "=== [1/4] 启动真实 nndesk-server.exe（含 /web/ 触控端 + 多中继 + 12B UDP QoS 回显）===" -ForegroundColor Cyan
    $srvPsi = New-Object System.Diagnostics.ProcessStartInfo
    $srvPsi.FileName = Join-Path $Dist "nndesk-server.exe"
    $srvPsi.Arguments = "--bind 127.0.0.1:21119 --data-dir `"$SrvData`" --web-dir `"$WebDir`" --disable-embedded-relay --disable-embedded-stun --public-relay-url https://relay-primary.example.com --extra-relay-url https://relay-sg.example.com --qos-probe-bind 127.0.0.1:17844,127.0.0.1:27844"
    $srvPsi.WorkingDirectory = $Dist
    $srvPsi.UseShellExecute = $false
    $srvPsi.RedirectStandardOutput = $true
    $srvPsi.RedirectStandardError = $true
    $srvProc = [System.Diagnostics.Process]::Start($srvPsi)
    Start-Sleep -Milliseconds 1200
    if ($srvProc.HasExited) {
        throw "nndesk-server 启动失败：$($srvProc.StandardOutput.ReadToEnd()) $($srvProc.StandardError.ReadToEnd())"
    }

    # 1a. 验证零安装 /web/ 触控主控端
    $webHtml = (curl.exe -s --noproxy "*" http://127.0.0.1:21119/web/) -join "`n"
    if ($webHtml -notmatch "FullDesk") { throw "/web/ 未返回预期的 FullDesk Web 主控端页面" }
    Write-Host "  [PASS] GET /web/ 返回零安装触控主控端 HTML ($($webHtml.Length) bytes)" -ForegroundColor Green

    # 1b. 验证 /api/v1/relays 多中继发现
    $relaysJson = ((curl.exe -s --noproxy "*" http://127.0.0.1:21119/api/v1/relays) -join "`n") | ConvertFrom-Json
    if ($relaysJson.nodes.Count -lt 2) { throw "/api/v1/relays 节点数不足" }
    Write-Host "  [PASS] GET /api/v1/relays 返回 $($relaysJson.nodes.Count) 个节点，主节点 QoS 端口=[$($relaysJson.nodes[0].qos_probe_ports -join ',')]" -ForegroundColor Green

    # 1c. 验证一次性限时临时协助链接签发 + 核销 + 阅后即焚
    $regBody = Join-Path $SrvData "reg.json"
    '{"username":"demo_ops","password":"DemoPassword!2026"}' | Out-File -Encoding ascii -NoNewline $regBody
    $regResp = ((curl.exe -s --noproxy "*" -X POST http://127.0.0.1:21119/api/v1/auth/register -H "Content-Type: application/json" --data-binary "@$regBody") -join "`n") | ConvertFrom-Json
    $token = $regResp.token
    if (-not $token) { throw "注册演示账号未返回 Bearer Token" }
    $assistBody = Join-Path $SrvData "assist.json"
    '{"device_name":"Demo-PC","ticket":"nndesk://demo-ticket-01","access_mode":"view_only","ttl_secs":300,"max_uses":1}' | Out-File -Encoding ascii -NoNewline $assistBody
    $assistCreated = ((curl.exe -s --noproxy "*" -X POST http://127.0.0.1:21119/api/v1/assist-links -H "Content-Type: application/json" -H "Authorization: Bearer $token" --data-binary "@$assistBody") -join "`n") | ConvertFrom-Json
    $code = $assistCreated.code
    $assistRedeemed = ((curl.exe -s --noproxy "*" "http://127.0.0.1:21119/api/v1/assist-links/$code") -join "`n") | ConvertFrom-Json
    if ($assistRedeemed.device_name -ne "Demo-PC" -or $assistRedeemed.remaining_uses -ne 0) {
        throw "临时协助链接核销结果异常"
    }
    $secondCode = curl.exe -s -o NUL -w "%{http_code}" --noproxy "*" "http://127.0.0.1:21119/api/v1/assist-links/$code"
    if ($secondCode -ne "404") { throw "一次性协助链接二次核销应返回 404，实际 $secondCode" }
    Write-Host "  [PASS] 一次性临时协助链接签发/核销/阅后即焚实测通过 (code=$code, 二次核销=404)" -ForegroundColor Green

    # 1d. 验证真实 12 字节 UDP QoS 回显器
    $udp = New-Object System.Net.Sockets.UdpClient
    $udp.Client.ReceiveTimeout = 2000
    $probe = [byte[]](0x00,0x00,0x00,0x09,0x03,0x00,0x00,0x00,0xAA,0xBB,0xCC,0xDD)
    [void]$udp.Send($probe, $probe.Length, "127.0.0.1", 17844)
    $ep = New-Object System.Net.IPEndPoint([System.Net.IPAddress]::Any, 0)
    $echo = $udp.Receive([ref]$ep)
    $udp.Close()
    if (([System.BitConverter]::ToString($echo)) -ne ([System.BitConverter]::ToString($probe))) {
        throw "UDP 12B QoS 探测回显字节不一致"
    }
    Write-Host "  [PASS] 真实 12 字节 UDP QoS 探测回显 (127.0.0.1:17844) 精确匹配" -ForegroundColor Green

    Write-Host "`n=== [2/4] 启动真实 nndesk-host.exe（无头宿主 + 本地 256-bit 认证 MCP IPC 桥）===" -ForegroundColor Cyan
    $hostPsi = New-Object System.Diagnostics.ProcessStartInfo
    $hostPsi.FileName = Join-Path $Dist "nndesk-host.exe"
    $hostPsi.Arguments = "--run-console --loopback-only --disable-hw-codec --config-root `"$HostData`""
    $hostPsi.WorkingDirectory = $Dist
    $hostPsi.UseShellExecute = $false
    $hostPsi.RedirectStandardOutput = $true
    $hostPsi.RedirectStandardError = $true
    $hostProc = [System.Diagnostics.Process]::Start($hostPsi)

    $bridgeFile = Join-Path $HostData "mcp-bridge.json"
    $waited = 0
    while (-not (Test-Path $bridgeFile) -and $waited -lt 6000) {
        Start-Sleep -Milliseconds 200
        $waited += 200
    }
    if (-not (Test-Path $bridgeFile)) {
        throw "nndesk-host 未在 6s 内生成 mcp-bridge.json"
    }
    $desc = Get-Content $bridgeFile -Raw | ConvertFrom-Json
    Write-Host "  [PASS] nndesk-host 已生成 256-bit 认证描述符 addr=$($desc.addr) role=$($desc.role) pid=$($desc.pid)" -ForegroundColor Green

    Write-Host "`n=== [3/4] 驱动真实 nndesk-mcp.exe 经认证回环 IPC 桥连接运行中的 nndesk-host ===" -ForegroundColor Cyan
    $mcpPsi = New-Object System.Diagnostics.ProcessStartInfo
    $mcpPsi.FileName = Join-Path $Dist "nndesk-mcp.exe"
    $mcpPsi.WorkingDirectory = $Dist
    $mcpPsi.UseShellExecute = $false
    $mcpPsi.RedirectStandardInput = $true
    $mcpPsi.RedirectStandardOutput = $true
    $mcpPsi.RedirectStandardError = $true
    $mcpPsi.EnvironmentVariables["NNDESK_MCP_BRIDGE_FILE"] = $bridgeFile
    $mcpProc = [System.Diagnostics.Process]::Start($mcpPsi)

    $reqs = @(
        '{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}',
        '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"remote_list_devices","arguments":{}}}',
        '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"remote_get_control_state","arguments":{}}}',
        '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"remote_inspect_ui_tree","arguments":{"device_id":"local","max_nodes":16}}}',
        '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"remote_capture_snapshot","arguments":{"device_id":"local","include_image_base64":true}}}',
        '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"remote_uu_engine_status","arguments":{}}}'
    )
    foreach ($r in $reqs) { $mcpProc.StandardInput.WriteLine($r) }
    $mcpProc.StandardInput.Close()
    $outLines = @()
    while (-not $mcpProc.StandardOutput.EndOfStream) {
        $line = $mcpProc.StandardOutput.ReadLine()
        if ($line) { $outLines += $line }
    }
    $mcpProc.WaitForExit(5000) | Out-Null

    if ($outLines.Count -ne 6) { throw "MCP 响应行数异常：$($outLines.Count)" }

    $r1 = $outLines[0] | ConvertFrom-Json
    $toolNames = $r1.result.tools | ForEach-Object { $_.name }
    if ($toolNames -notcontains "remote_inspect_ui_tree") { throw "tools/list 缺少 remote_inspect_ui_tree" }
    Write-Host "  [PASS] tools/list 返回 $($toolNames.Count) 个安全工具（含 remote_inspect_ui_tree）" -ForegroundColor Green

    $r2 = ($outLines[1] | ConvertFrom-Json).result.structuredContent
    if (-not $r2.bridge_connected -or $r2.devices.Count -lt 1) { throw "remote_list_devices 未连上实时宿主" }
    Write-Host "  [PASS] remote_list_devices: bridge_connected=True, 在线宿主=$($r2.devices[0].name) ($($r2.devices[0].os))" -ForegroundColor Green

    $r3 = ($outLines[2] | ConvertFrom-Json).result.structuredContent
    if (-not $r3.bridge_connected -or $r3.mode -ne "view") { throw "remote_get_control_state 状态异常" }
    Write-Host "  [PASS] remote_get_control_state: bridge_connected=True, 默认安全只读 mode=$($r3.mode)" -ForegroundColor Green

    $r4 = ($outLines[3] | ConvertFrom-Json).result.structuredContent
    if (-not $r4.bridge_connected) { throw "remote_inspect_ui_tree 失败" }
    Write-Host "  [PASS] remote_inspect_ui_tree: 实时前台窗口='$($r4.window_title)' 分辨率=$($r4.screen_size -join 'x') 节点数=$($r4.node_count)" -ForegroundColor Green

    $r5 = ($outLines[4] | ConvertFrom-Json).result.structuredContent
    if (-not $r5.snapshot_token -or -not $r5.png_base64) { throw "remote_capture_snapshot 未产出真实截图或令牌" }
    Write-Host "  [PASS] remote_capture_snapshot: token=$($r5.snapshot_token.Substring(0,12))... dhash64=$($r5.dhash64) 分辨率=$($r5.source_size -join 'x') PNG Base64=$($r5.png_base64.Length) chars" -ForegroundColor Green

    $r6 = ($outLines[5] | ConvertFrom-Json).result.structuredContent
    if (-not $r6.bridge_connected) { throw "remote_uu_engine_status 未连通实时桥" }
    Write-Host "  [PASS] remote_uu_engine_status: bridge_connected=True, link_mode=$($r6.telemetry.link_mode), active=$($r6.telemetry.active_count)/10" -ForegroundColor Green

    Write-Host "`n=== [4/4] ALL LIVE DEMO E2E CHECKS PASSED! ===" -ForegroundColor Green
} finally {
    if ($hostProc -and -not $hostProc.HasExited) { $hostProc.Kill(); $hostProc.WaitForExit(3000) | Out-Null }
    if ($srvProc -and -not $srvProc.HasExited) { $srvProc.Kill(); $srvProc.WaitForExit(3000) | Out-Null }
    Start-Sleep -Milliseconds 300
    Remove-Item -Recurse -Force $SrvData, $HostData -ErrorAction SilentlyContinue
}
