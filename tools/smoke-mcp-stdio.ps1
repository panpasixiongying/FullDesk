# 实时验证 FullDesk-mcp.exe JSON-RPC 2.0 stdio 协议冒烟脚本
$ErrorActionPreference = "Stop"
$Exe = "D:\dev\env\cache\rust-build\release\FullDesk-mcp.exe"
if (-not (Test-Path $Exe)) {
    throw "未找到 $Exe，请先运行 .\tools\build-and-verify.ps1 -Release"
}

$requests = @(
    '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
    '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}',
    '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"remote_uu_engine_status","arguments":{}}}',
    '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"remote_get_control_state","arguments":{}}}'
)

$output = ($requests -join "`n") | & $Exe
foreach ($line in $output) {
    Write-Output $line
}
