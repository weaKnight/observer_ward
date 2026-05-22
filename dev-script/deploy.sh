#!/usr/bin/env bash
#
# observer_ward 指纹 API 服务一键部署脚本
#
# 覆盖四部分：① 二进制 ② 指纹（内置 + 自定义 AI 指纹）③ 凭证（API token）
# ④ 自启动服务（systemd）。脚本幂等，可重复执行。
#
# 自定义 AI 指纹直接维护在仓库 fingerprints/ 目录（observer_ward Template 格式）。
# 同步前会自动从内置指纹 JSON 中剔除与自定义同名的 id，使这些产品由带 `ai`
# 标签的自定义指纹提供，而非停留在内置且缺标签。
#
# 用法:
#   sudo ./dev-script/deploy.sh                    # 构建并完整部署
#   sudo DO_BUILD=0 ./dev-script/deploy.sh         # 跳过构建，用已有 release 二进制
#   sudo FP_SRC=/path/to/fingerprints ./deploy.sh  # 指定自定义指纹目录（默认仓库 fingerprints/）
#   sudo NO_BUILTIN_FP=1 ./deploy.sh               # 匹配引擎只用 AI 指纹，跳过内置指纹库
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
FP_SRC="${FP_SRC:-${REPO_DIR}/fingerprints}"  # 仓库内自定义指纹目录（Template YAML）
DO_BUILD="${DO_BUILD:-1}"          # 1=cargo build --release，0=用已有二进制
DO_UPDATE_FP="${DO_UPDATE_FP:-1}"  # 1=内置指纹缺失时联网更新，0=跳过
BUILTIN_FP_SRC="${BUILTIN_FP_SRC:-}"  # 内置指纹离线副本路径（离线部署用），留空则不启用
NO_BUILTIN_FP="${NO_BUILTIN_FP:-0}"  # 1=匹配引擎只装载 AI 自定义指纹，跳过内置指纹库

UNIT_FILE="/etc/systemd/system/${SERVICE_NAME}.service"
# 默认用仓库内构建产物；远程部署等无仓库场景可用 BUILT_BIN 直接指定已有二进制。
BUILT_BIN="${BUILT_BIN:-${REPO_DIR}/target/release/observer_ward}"
PORT="${BIND_ADDR##*:}"

# ── 日志辅助 ────────────────────────────────────────────────────────────────
log()  { printf '\033[32m[+]\033[0m %s\n' "$*"; }
warn() { printf '\033[33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[31m[x]\033[0m %s\n' "$*" >&2; exit 1; }

# 同步自定义指纹前，从内置指纹 JSON 中剔除与仓库自定义指纹同名的 id。
# 自定义指纹带 `ai` 标签、以 custom 形式统一管理；若其 id 与内置指纹重名，
# 引擎会因「内置只读」遮蔽自定义版本，使该产品停留在内置且缺 `ai` 标签。
# 幂等：无可剔除项时不产生备份；缺 python3 时降级跳过（不致命）。
prune_builtin_custom_collisions() {
  local builtin="${CONFIG_DIR}/web_fingerprint_v4.json"
  if [ ! -f "$builtin" ]; then
    log "内置指纹 JSON 不存在，无需剔除同名 id"
    return 0
  fi
  if ! command -v python3 >/dev/null; then
    warn "未找到 python3，跳过内置同名 id 剔除"
    return 0
  fi
  python3 - "$builtin" "$FP_SRC" <<'PYEOF'
import sys, os, re, json, shutil, time, glob

builtin_path, fp_dir = sys.argv[1], sys.argv[2]

# 从仓库自定义指纹（Template YAML）的顶层 `id:` 字段收集 id（取冒号前的基名）。
def collect_ids(d):
    ids = set()
    for f in glob.glob(os.path.join(d, '*.yaml')) + glob.glob(os.path.join(d, '*.yml')):
        try:
            with open(f, encoding='utf-8') as fh:
                for line in fh:
                    m = re.match(r'id:\s*(.+?)\s*$', line)
                    if m:
                        v = m.group(1)
                        if len(v) >= 2 and v[0] == v[-1] and v[0] in '"\'':
                            v = v[1:-1]
                        ids.add(v.split(':')[0])
                        break
        except OSError:
            pass
    return ids

ids = collect_ids(fp_dir)
if not ids:
    print('[prune] 未从仓库自定义指纹解析到任何 id，跳过剔除')
    sys.exit(0)

with open(builtin_path, encoding='utf-8') as f:
    data = json.load(f)
before = len(data)
kept = [t for t in data if t.get('id', '').split(':')[0] not in ids]
removed = before - len(kept)

if removed == 0:
    print(f'[prune] 内置指纹无与自定义同名的 id（共 {before} 条），跳过')
    sys.exit(0)

bak = builtin_path + '.bak-' + time.strftime('%Y%m%d-%H%M%S')
shutil.copy2(builtin_path, bak)
with open(builtin_path, 'w', encoding='utf-8') as f:
    json.dump(kept, f, ensure_ascii=False, separators=(',', ':'))
print(f'[prune] 已剔除 {removed} 条与自定义同名的内置指纹'
      f'（{before} -> {len(kept)}）；备份: {bak}')
PYEOF
}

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

# ── 6. 自定义 AI 指纹（同步仓库 fingerprints/）───────────────────────────────
if [ -d "$FP_SRC" ] && ls "$FP_SRC"/*.yaml >/dev/null 2>&1; then
  log "剔除内置指纹中与自定义同名的 id ..."
  prune_builtin_custom_collisions \
    || warn "内置同名 id 剔除失败，继续同步（同名指纹可能被内置遮蔽）"
  log "同步自定义指纹 ${FP_SRC}/ -> ${CONFIG_DIR}/custom_fingerprints/ ..."
  cp -f "$FP_SRC"/*.yaml "${CONFIG_DIR}/custom_fingerprints/"
  log "已同步 $(ls "$FP_SRC"/*.yaml | wc -l) 个自定义指纹"
else
  warn "未找到自定义指纹目录 ${FP_SRC}（或其中无 *.yaml），跳过自定义指纹同步"
fi

# ── 7. 自启动服务（systemd 单元）──────────────────────────────────────────
# NO_BUILTIN_FP=1 时为服务追加 --no-builtin-fingerprint，匹配引擎跳过内置指纹库。
NO_BUILTIN_ARG=""
if [ "$NO_BUILTIN_FP" = "1" ]; then
  NO_BUILTIN_ARG="--no-builtin-fingerprint "
  log "匹配引擎将只装载 AI 自定义指纹（--no-builtin-fingerprint）"
fi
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
  ${NO_BUILTIN_ARG}--token "\$(cat ${TOKEN_FILE})"'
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
