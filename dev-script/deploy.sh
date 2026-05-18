#!/usr/bin/env bash
#
# observer_ward 指纹 API 服务一键部署脚本
#
# 覆盖四部分：① 二进制 ② 指纹（内置 + AI 指纹）③ 凭证（API token）
# ④ 自启动服务（systemd）。脚本幂等，可重复执行。
#
# 用法:
#   sudo ./dev-script/deploy.sh                 # 构建并完整部署
#   sudo DO_BUILD=0 ./dev-script/deploy.sh      # 跳过构建，用已有 release 二进制
#   sudo AIG_SNAPSHOT=/path/to/aig ./deploy.sh  # 指定 AIG 指纹快照目录
#
set -euo pipefail

# ── 可配置项（均支持环境变量覆盖）──────────────────────────────────────────
REPO_DIR="${REPO_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
BIN_DST="${BIN_DST:-/usr/local/bin/observer_ward}"
CONFIG_DIR="${CONFIG_DIR:-/root/.config/observer_ward}"
SERVICE_NAME="${SERVICE_NAME:-observer_ward}"
BIND_ADDR="${BIND_ADDR:-0.0.0.0:18443}"
RUN_USER="${RUN_USER:-root}"
TOKEN_FILE="${TOKEN_FILE:-${CONFIG_DIR}/.api_token}"
AIG_SNAPSHOT="${AIG_SNAPSHOT:-/watcherlab/safebench/data/fingerprints/aig-snapshot}"
DO_BUILD="${DO_BUILD:-1}"          # 1=cargo build --release，0=用已有二进制
DO_UPDATE_FP="${DO_UPDATE_FP:-1}"  # 1=内置指纹缺失时联网更新，0=跳过
BUILTIN_FP_SRC="${BUILTIN_FP_SRC:-}"  # 内置指纹离线副本路径（离线部署用），留空则不启用

UNIT_FILE="/etc/systemd/system/${SERVICE_NAME}.service"
# 默认用仓库内构建产物；远程部署等无仓库场景可用 BUILT_BIN 直接指定已有二进制。
BUILT_BIN="${BUILT_BIN:-${REPO_DIR}/target/release/observer_ward}"
PORT="${BIND_ADDR##*:}"

# ── 日志辅助 ────────────────────────────────────────────────────────────────
log()  { printf '\033[32m[+]\033[0m %s\n' "$*"; }
warn() { printf '\033[33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[31m[x]\033[0m %s\n' "$*" >&2; exit 1; }

# ── 0. 预检 ────────────────────────────────────────────────────────────────
[ "$(id -u)" -eq 0 ] || die "需要 root 权限运行（写 /usr/local/bin 与 systemd 单元）"
command -v systemctl >/dev/null || die "未找到 systemctl，本脚本仅支持 systemd 环境"
command -v curl >/dev/null      || die "未找到 curl"
if [ "$DO_BUILD" = "1" ]; then
  command -v cargo >/dev/null || die "未找到 cargo；如已有二进制可用 DO_BUILD=0 跳过构建"
fi

# ── 1. 构建二进制 ──────────────────────────────────────────────────────────
if [ "$DO_BUILD" = "1" ]; then
  log "构建 release 二进制（cargo build --release）..."
  ( cd "$REPO_DIR" && cargo build --release -p observer_ward )
fi
[ -x "$BUILT_BIN" ] || die "未找到构建产物 ${BUILT_BIN}（设 DO_BUILD=1 先构建）"

# ── 2. 部署二进制（覆盖前先备份）───────────────────────────────────────────
if [ -e "$BIN_DST" ]; then
  BAK="${BIN_DST}.bak-$(date +%Y%m%d-%H%M%S)"
  cp -p "$BIN_DST" "$BAK"
  log "已备份现有二进制 -> ${BAK}"
fi
install -m 755 "$BUILT_BIN" "$BIN_DST"
log "二进制已部署 -> ${BIN_DST}（$("$BIN_DST" --version 2>/dev/null || echo version-n/a)）"

# ── 3. 配置目录 ────────────────────────────────────────────────────────────
install -d -m 755 "$CONFIG_DIR" "${CONFIG_DIR}/custom_fingerprints"
log "配置目录就绪 -> ${CONFIG_DIR}"

# ── 4. 内置指纹（FingerprintHub）───────────────────────────────────────────
if [ -f "${CONFIG_DIR}/web_fingerprint_v4.json" ]; then
  log "内置指纹已存在，跳过"
elif [ -n "$BUILTIN_FP_SRC" ] && [ -f "$BUILTIN_FP_SRC" ]; then
  install -m 644 "$BUILTIN_FP_SRC" "${CONFIG_DIR}/web_fingerprint_v4.json"
  log "内置指纹已从离线副本载入 -> ${CONFIG_DIR}/web_fingerprint_v4.json"
elif [ "$DO_UPDATE_FP" = "1" ]; then
  log "内置指纹缺失，联网更新（--update-fingerprint）..."
  "$BIN_DST" --update-fingerprint --config-dir "$CONFIG_DIR" \
    || warn "内置指纹更新失败（可能离线）；自定义/AI 指纹仍可独立工作"
else
  warn "内置指纹缺失且无离线副本，已跳过"
fi

# ── 5. 凭证（API token）────────────────────────────────────────────────────
if [ -s "$TOKEN_FILE" ]; then
  log "API token 已存在，保留不变 -> ${TOKEN_FILE}"
else
  ( umask 077; cat /proc/sys/kernel/random/uuid > "$TOKEN_FILE" )
  chmod 600 "$TOKEN_FILE"
  log "已生成新 API token -> ${TOKEN_FILE}"
fi
TOKEN="$(cat "$TOKEN_FILE")"

# ── 6. AI 指纹导入（AI-Infra-Guard 适配）──────────────────────────────────
if [ -e "$AIG_SNAPSHOT" ]; then
  log "导入 AI 指纹（--import-aig ${AIG_SNAPSHOT}）..."
  "$BIN_DST" --import-aig "$AIG_SNAPSHOT" --config-dir "$CONFIG_DIR" \
    || warn "AI 指纹导入过程有报错，请查看上方日志"
else
  warn "未找到 AIG 快照目录 ${AIG_SNAPSHOT}，跳过 AI 指纹导入"
fi

# ── 7. 自启动服务（systemd 单元）──────────────────────────────────────────
log "写入 systemd 单元 -> ${UNIT_FILE}"
cat > "$UNIT_FILE" <<EOF
[Unit]
Description=observer_ward fingerprint management & nuclei scan API
Documentation=https://github.com/weaKnight/observer_ward
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=${RUN_USER}
# token 从独立文件读取，避免明文写入 unit 文件
ExecStart=/bin/sh -c '${BIN_DST} \\
  --api-server ${BIND_ADDR} \\
  --config-dir ${CONFIG_DIR} \\
  --token "\$(cat ${TOKEN_FILE})"'
WorkingDirectory=${CONFIG_DIR}
Restart=on-failure
RestartSec=5
# 日志交由 journald 收集：journalctl -u ${SERVICE_NAME} -f
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=multi-user.target
EOF

systemctl daemon-reload
systemctl enable "$SERVICE_NAME" >/dev/null 2>&1 || true
systemctl restart "$SERVICE_NAME"
log "服务已 enable + restart：${SERVICE_NAME}"

# ── 8. 健康验证 ────────────────────────────────────────────────────────────
code=""
for _ in $(seq 1 15); do
  code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 3 \
    "http://127.0.0.1:${PORT}/v1/fingerprints" -H "Authorization: Bearer ${TOKEN}" || true)"
  [ "$code" = "200" ] && break
  sleep 1
done
[ "$code" = "200" ] || die "服务健康检查失败（HTTP ${code:-无响应}）；查看 journalctl -u ${SERVICE_NAME}"

ai_total="$(curl -s "http://127.0.0.1:${PORT}/v1/fingerprints?tag=ai&size=500" \
  -H "Authorization: Bearer ${TOKEN}" | grep -o '"total":[0-9]*' | head -1 | cut -d: -f2)"

echo
log "部署完成 ✅"
echo "  服务名      : ${SERVICE_NAME}（systemctl status ${SERVICE_NAME}）"
echo "  监听地址    : ${BIND_ADDR}"
echo "  配置目录    : ${CONFIG_DIR}"
echo "  API token   : ${TOKEN_FILE}"
echo "  AI 指纹数   : ${ai_total:-未知}"
echo "  调用示例    : curl -H \"Authorization: Bearer \$(cat ${TOKEN_FILE})\" \\"
echo "                http://127.0.0.1:${PORT}/v1/fingerprints?tag=ai"
