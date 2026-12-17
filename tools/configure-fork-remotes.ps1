<#
.SYNOPSIS
  为 client/server 配置独立的 fork 远端（origin），保留官方只读远端 upstream。
.DESCRIPTION
  在获得自有 fork 仓库地址后执行一次即可；默认只改配置，不推送。
@author kongweiguang
#>
param(
    [Parameter(Mandatory = $true)][string]$ClientForkUrl,
    [Parameter(Mandatory = $true)][string]$ServerForkUrl,
    [switch]$PushMainAndTags
)

$ErrorActionPreference = "Stop"
$env:Path = "D:\dev\git\cmd;" + $env:Path
$root = Split-Path -Parent $PSScriptRoot
$repos = @(
    @{ Name = "client"; Path = (Join-Path $root "client"); ForkUrl = $ClientForkUrl },
    @{ Name = "server"; Path = (Join-Path $root "server"); ForkUrl = $ServerForkUrl }
)

foreach ($repo in $repos) {
    Push-Location $repo.Path
    try {
        if (-not (git remote get-url upstream 2>$null)) {
            throw "$($repo.Name): 缺少 upstream 只读远端，先按方案第 3 节完成 P0 Git 治理"
        }
        if (git remote get-url origin 2>$null) {
            git remote set-url origin $repo.ForkUrl
        } else {
            git remote add origin $repo.ForkUrl
        }
        Write-Output "$($repo.Name) origin -> $($repo.ForkUrl)"
        if ($PushMainAndTags) {
            git push -u origin main
            git push origin --tags
        }
    } finally {
        Pop-Location
    }
}
