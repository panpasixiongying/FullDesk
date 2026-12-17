#!/usr/bin/env bash
# FullDesk Server 一键安装与原子升级脚本（借鉴 Sub2API 零运维体验）
# 用法：
#   首次安装：curl -sSL https://raw.githubusercontent.com/panpasixiongying/FullDesk/main/deploy/install.sh | sudo bash
#   一键升级：curl -sSL https://raw.githubusercontent.com/panpasixiongying/FullDesk/main/deploy/install.sh | sudo bash -s -- upgrade
#   指定版本：curl -sSL https://raw.githubusercontent.com/panpasixiongying/FullDesk/main/deploy/install.sh | sudo bash -s -- upgrade v1.0.0

set -euo pipefail

REPO="${FULLDESK_REPO:-panpasixiongying/FullDesk}"
INSTALL_DIR="${FULLDESK_INSTALL_DIR:-/opt/fulldesk-server}"
BIN_PATH="$INSTALL_DIR/bin/FullDesk-server"
CONFIG_PATH="$INSTALL_DIR/config.toml"
SERVICE_NAME="fulldesk-server"
HEALTH_URL="${FULLDESK_HEALTH_URL:-http://127.0.0.1:21116/api/v1/health}"

ACTION="${1:-install}"
TARGET_TAG="${2:-latest}"

log()  { printf '\033[1;36m[FullDesk]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[FullDesk WARN]\033[0m %s\n' "$*" >&2; }
die()  { printf '\033[1;31m[FullDesk ERROR]\033[0m %s\n' "$*" >&2; exit 1; }

require_root() {
  if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    die "请使用 root 或 sudo 运行本脚本"
  fi
}

detect_arch() {
  case "$(uname -m)" in
    x86_64|amd64) echo "x64" ;;
    aarch64|arm64) echo "arm64" ;;
    *) die "暂不支持的 CPU 架构：$(uname -m)" ;;
  esac
}

resolve_release_tag() {
  if [[ "$TARGET_TAG" != "latest" ]]; then
    echo "$TARGET_TAG"
    return
  fi
  local api_url="https://api.github.com/repos/${REPO}/releases/latest"
  local tag
  tag="$(curl -fsSL -H 'Accept: application/vnd.github+json' "$api_url" \
    | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
  [[ -n "$tag" ]] || die "无法从 ${api_url} 获取最新 Release 标签，请检查网络或手动指定版本标签"
  echo "$tag"
}

verify_sha256_if_present() {
  local archive="$1"
  local sums_file="$2"
  local filename
  filename="$(basename "$archive")"
  if [[ ! -f "$sums_file" ]]; then
    warn "未提供 SHA256SUMS.txt，跳过摘要比对"
    return 0
  fi
  local expected
  expected="$(grep -E "[[:space:]]${filename}$" "$sums_file" | awk '{print $1}' | head -n 1 || true)"
  if [[ -z "$expected" ]]; then
    warn "SHA256SUMS.txt 中未包含 ${filename}，跳过校验"
    return 0
  fi
  local actual
  actual="$(sha256sum "$archive" | awk '{print $1}')"
  if [[ "${actual,,}" != "${expected,,}" ]]; then
    die "SHA-256 校验失败！期望 ${expected}，实际 ${actual}"
  fi
  log "SHA-256 校验通过：${actual}"
}

health_check() {
  for _ in $(seq 1 15); do
    if curl -fsS --max-time 2 "$HEALTH_URL" >/dev/null 2>&1; then
      return 0
    fi
    sleep 1
  done
  return 1
}

write_default_config_if_missing() {
  if [[ -f "$CONFIG_PATH" ]]; then
    return
  fi
  local pub_ip
  pub_ip="$(curl -fsS --max-time 4 https://ifconfig.me 2>/dev/null || hostname -I | awk '{print $1}')"
  cat > "$CONFIG_PATH" <<EOF
# FullDesk Server 生产配置（由 install.sh 自动生成）
bind = "0.0.0.0:21116"
data_dir = "${INSTALL_DIR}/data"
web_dir = "${INSTALL_DIR}/web"

relay_bind = "0.0.0.0:3340"
relay_quic_bind = "0.0.0.0:7842"
public_relay_url = "http://${pub_ip}:3340"
public_relay_quic_host = "${pub_ip}"
public_relay_quic_port = 7842
disable_embedded_relay = false
disable_relay_quic = false

stun_bind = "0.0.0.0:3478"
stun_alt_bind = "0.0.0.0:3479"
public_stun_host = "${pub_ip}"
public_stun_ports = [3478, 3479]
disable_embedded_stun = false

qos_probe_binds = ["0.0.0.0:21121", "0.0.0.0:21122"]

# 公测/生产建议改为 "invite" 并配合 Caddy/Nginx 配置 HTTPS 域名
registration_mode = "open"
max_api_rpm_per_ip = 180
heartbeat_ttl_secs = 90
session_ttl_secs = 2592000
EOF
  log "已生成默认配置文件：${CONFIG_PATH}"
}

write_systemd_unit() {
  cat > "/etc/systemd/system/${SERVICE_NAME}.service" <<EOF
[Unit]
Description=FullDesk Self-Hosted Account, Relay, STUN & WebRTC Gateway
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory=${INSTALL_DIR}
ExecStart=${BIN_PATH} --config ${CONFIG_PATH}
Restart=always
RestartSec=3
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable "${SERVICE_NAME}.service" >/dev/null
}

main() {
  require_root
  local arch tag tmp_dir archive_name download_base archive_path sums_path
  arch="$(detect_arch)"
  tag="$(resolve_release_tag)"
  log "目标仓库：${REPO} | 操作：${ACTION} | 版本：${tag} | 架构：linux-${arch}"

  tmp_dir="$(mktemp -d -t fulldesk-install-XXXXXX)"
  trap 'rm -rf "$tmp_dir"' EXIT

  archive_name="FullDesk-linux-${arch}.tar.gz"
  download_base="https://github.com/${REPO}/releases/download/${tag}"
  archive_path="${tmp_dir}/${archive_name}"
  sums_path="${tmp_dir}/SHA256SUMS.txt"

  log "正在下载 ${download_base}/${archive_name} ..."
  curl -fL --retry 3 --retry-delay 2 "${download_base}/${archive_name}" -o "$archive_path"
  curl -fsSL "${download_base}/SHA256SUMS.txt" -o "$sums_path" 2>/dev/null || true
  verify_sha256_if_present "$archive_path" "$sums_path"

  tar -xzf "$archive_path" -C "$tmp_dir"
  local extracted_bin
  extracted_bin="$(find "$tmp_dir" -maxdepth 3 -type f \( -name 'FullDesk-server' -o -name 'nndesk-server' \) | head -n 1)"
  [[ -n "$extracted_bin" ]] || die "归档包内未找到 FullDesk-server 可执行文件"

  mkdir -p "${INSTALL_DIR}/bin" "${INSTALL_DIR}/data" "${INSTALL_DIR}/web"
  write_default_config_if_missing
  write_systemd_unit

  # 同盘原子替换 + 失败自动回滚保护
  local had_prev=0
  if [[ -f "$BIN_PATH" ]]; then
    cp -f "$BIN_PATH" "${BIN_PATH}.bak"
    had_prev=1
  fi

  install -m 0755 "$extracted_bin" "${BIN_PATH}.new"
  mv -f "${BIN_PATH}.new" "$BIN_PATH"

  if [[ -d "${tmp_dir}/web" ]]; then
    cp -rf "${tmp_dir}/web/." "${INSTALL_DIR}/web/"
  fi

  log "正在重启 ${SERVICE_NAME}.service ..."
  systemctl restart "${SERVICE_NAME}.service"

  if health_check; then
    rm -f "${BIN_PATH}.bak"
    log "升级/部署成功！健康检查通过：${HEALTH_URL}"
    curl -fsS "$HEALTH_URL" || true
    echo ""
  else
    warn "新版本健康检查超时，正在自动回滚至上一可用版本！"
    if [[ "$had_prev" -eq 1 && -f "${BIN_PATH}.bak" ]]; then
      mv -f "${BIN_PATH}.bak" "$BIN_PATH"
      systemctl restart "${SERVICE_NAME}.service" || true
      warn "已回滚并重启旧版本，请使用 journalctl -u ${SERVICE_NAME} -n 50 排查原因"
    fi
    exit 1
  fi
}

main "$@"
