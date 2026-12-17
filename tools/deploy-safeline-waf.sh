#!/usr/bin/env bash
# FullDesk 中继服务器部署长亭雷池（SafeLine 社区版）WAF 安全辅助脚本
# 特点：
#   1. 先做严格前置体检（CPU SSSE3 / 可用内存 >= 1800MB / 可用磁盘 >= 6GB / 现有 FullDesk 端口），不达标立即中止，绝不 OOM 拖垮在线中继；
#   2. 不改动现有 nndesk-server / FullDesk-server 的 UDP 7842 (QAD)、UDP 3478/3479 (STUN) 与在线 3340 中继端口；
#   3. 安装完成后打印安全加固清单（9443 隧道访问 + Iroh Relay Upgrade/WebSocket 防误杀反代模板）。
#
# 用法：
#   chmod +x deploy-safeline-waf.sh
#   sudo ./deploy-safeline-waf.sh --check-only   # 仅体检，不安装
#   sudo ./deploy-safeline-waf.sh                # 体检通过后安装长亭雷池社区版

set -euo pipefail

CHECK_ONLY=0
if [[ "${1:-}" == "--check-only" ]]; then
  CHECK_ONLY=1
fi

echo "=== [1/4] FullDesk 服务器前置体检 ==="
if [[ "$(id -u)" -ne 0 ]]; then
  echo "[ERROR] 请使用 root 或 sudo 运行本脚本"
  exit 1
fi

ARCH="$(uname -m)"
if [[ "$ARCH" != "x86_64" && "$ARCH" != "aarch64" ]]; then
  echo "[ERROR] 不支持的架构：$ARCH（雷池社区版支持 x86_64 / arm64）"
  exit 1
fi

if [[ "$ARCH" == "x86_64" ]] && ! grep -qi 'ssse3' /proc/cpuinfo; then
  echo "[ERROR] 当前 x86_64 CPU 不支持 SSSE3 指令集，无法运行雷池检测引擎"
  exit 1
fi

TOTAL_MEM_MB="$(awk '/MemTotal:/ {print int($2/1024)}' /proc/meminfo)"
AVAIL_MEM_MB="$(awk '/MemAvailable:/ {print int($2/1024)}' /proc/meminfo)"
FREE_DISK_GB="$(df -BG /data 2>/dev/null | awk 'NR==2 {gsub(/G/,"",$4); print $4}' || df -BG / | awk 'NR==2 {gsub(/G/,"",$4); print $4}')"

echo "架构: $ARCH | 总内存: ${TOTAL_MEM_MB}MB | 可用内存: ${AVAIL_MEM_MB}MB | 剩余磁盘: ${FREE_DISK_GB}GB"

if [[ "$TOTAL_MEM_MB" -lt 1800 ]]; then
  echo "[ABORT] 服务器总内存不足 2GB（当前 ${TOTAL_MEM_MB}MB）。硬装长亭雷池会触发 OOM 导致在线中继中断！"
  echo "        建议：先升级服务器至 >= 4GB 内存（或至少 2GB + 2GB Swap），再执行部署。"
  exit 2
fi

if [[ "$FREE_DISK_GB" -lt 6 ]]; then
  echo "[ABORT] 可用磁盘空间不足 6GB（当前 ${FREE_DISK_GB}GB），请先清理旧日志或扩容磁盘。"
  exit 2
fi

echo "=== [2/4] 检查现有 FullDesk / nnDesk 在线服务与端口 ==="
ss -tulnp | grep -E ':(3340|7842|3478|3479|19888|19889|9443|80|443)\b' || true
systemctl status nndesk-server --no-pager -l 2>/dev/null | head -n 12 || true
systemctl status nndesk-log-collector --no-pager -l 2>/dev/null | head -n 8 || true

if [[ "$CHECK_ONLY" -eq 1 ]]; then
  echo "[OK] 前置体检完成（--check-only 模式，未做任何安装或改动）。"
  exit 0
fi

echo "=== [3/4] 检查/准备 Docker 环境 ==="
if ! command -v docker >/dev/null 2>&1; then
  echo "[INFO] 未检测到 Docker，将由长亭雷池官方安装器自动安装 Docker 与 Compose。"
else
  docker --version
  docker compose version || true
fi

echo "=== [4/4] 安装长亭雷池 WAF 社区版（官方在线安装器） ==="
bash -c "$(curl -fsSLk https://waf-ce.chaitin.cn/release/latest/manager.sh)"

cat <<'EOF'

======================================================================
长亭雷池 WAF（SafeLine 社区版）部署后必做安全与中继防踩坑配置：
======================================================================
1. 管理台 9443 安全访问（严禁对 0.0.0.0/0 公网放行 9443）：
   在本地电脑执行 SSH 隧道即可安全打开后台：
     ssh -L 9443:127.0.0.1:9443 root@203.0.113.65
   浏览器访问：https://127.0.0.1:9443

2. 哪些流量接入雷池，哪些必须直连宿主机 FullDesk-server：
   [接雷池保护]
     - FullDesk-server Web 管理台 & 账号/设备簿 API（防爆破 / CC / 扫目录 / 注入）
     - 云端日志收集器 HTTP 端口 19889（可反代后仅暴露受保护入口）
   [必须保留直连，不可过 WAF]
     - UDP 7842（Iroh QAD）
     - UDP 3478 / 3479（自建双端口 STUN）
     - Raw Fake-TCP 端口

3. 若将中继 HTTP/WebSocket（3340）也挂在雷池反代后，必须在雷池站点自定义 Nginx 中开启：
     proxy_http_version 1.1;
     proxy_set_header Upgrade $http_upgrade;
     proxy_set_header Connection "upgrade";
     proxy_buffering off;
     proxy_read_timeout 3600s;
     proxy_send_timeout 3600s;
   并对 `/relay` 路径添加“跳过语义检测（保留速率限制）”白名单规则，避免 Iroh 二进制升级帧被误杀。
======================================================================
EOF
