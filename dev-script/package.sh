#!/usr/bin/env bash
#
# 打包 observer_ward 指纹 API 服务【离线部署包】
#
# 产物 tar.gz 内含：x86_64 + aarch64 两种架构的 musl 静态二进制、内置指纹、
# AI 指纹（AIG 快照）、deploy.sh、自动选架构的 install-offline.sh。
# 目标机无需联网、无需 Rust 工具链即可部署。
#
# 用法:
#   ./dev-script/package.sh                       # 交叉编译并打包
#   DO_BUILD=0 ./dev-script/package.sh            # 跳过编译，用已有 target/ 产物
#   AIG_SNAPSHOT=/path BUILTIN_FP=/path ./package.sh
#
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
AIG_SNAPSHOT="${AIG_SNAPSHOT:-/watcherlab/safebench/data/fingerprints/aig-snapshot}"
BUILTIN_FP="${BUILTIN_FP:-/root/.config/observer_ward/web_fingerprint_v4.json}"
OUT_DIR="${OUT_DIR:-${REPO_DIR}/dist}"
DO_BUILD="${DO_BUILD:-1}"
VERSION="${VERSION:-$(date +%Y%m%d)}"
# 直接指定二进制路径（如 GitHub Actions 产物）；两者都给则跳过本地编译。
BIN_X86="${BIN_X86:-}"
BIN_ARM="${BIN_ARM:-}"
# 本地编译用的目标三元组（aarch64 与 CI private-release.yml 保持一致用 gnu）。
T_X86="x86_64-unknown-linux-musl"
T_ARM="aarch64-unknown-linux-gnu"

log()  { printf '\033[32m[+]\033[0m %s\n' "$*"; }
warn() { printf '\033[33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[31m[x]\033[0m %s\n' "$*" >&2; exit 1; }

cd "$REPO_DIR"

# ── 1. 取得两种架构二进制 ──────────────────────────────────────────────────
declare -A BIN
if [ -n "$BIN_X86" ] && [ -n "$BIN_ARM" ]; then
  # 外部提供（推荐：GitHub Actions private-release.yml 的产物）
  log "使用外部二进制：x86_64=${BIN_X86} aarch64=${BIN_ARM}"
  BIN[x86_64]="$BIN_X86"
  BIN[aarch64]="$BIN_ARM"
else
  # 本地交叉编译回退路径（需 cross + docker）
  if [ "$DO_BUILD" = "1" ]; then
    command -v cross >/dev/null || die "需要 cross：cargo install cross --locked"
    for t in "$T_X86" "$T_ARM"; do
      log "交叉编译 ${t} ..."
      cross build --release --target "$t" -p observer_ward
    done
  fi
  BIN[x86_64]="${REPO_DIR}/target/${T_X86}/release/observer_ward"
  BIN[aarch64]="${REPO_DIR}/target/${T_ARM}/release/observer_ward"
fi
[ -x "${BIN[x86_64]}" ]  || die "缺少 x86_64 二进制：${BIN[x86_64]}"
[ -x "${BIN[aarch64]}" ] || die "缺少 aarch64 二进制：${BIN[aarch64]}"

# ── 2. 组装离线包目录 ──────────────────────────────────────────────────────
PKG_NAME="observer_ward-offline-${VERSION}"
STAGE="${OUT_DIR}/${PKG_NAME}"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/fingerprints"

install -m 755 "${BIN[x86_64]}"  "$STAGE/bin/observer_ward-x86_64"
install -m 755 "${BIN[aarch64]}" "$STAGE/bin/observer_ward-aarch64"
install -m 755 "${REPO_DIR}/dev-script/deploy.sh" "$STAGE/deploy.sh"
log "二进制：x86_64 + aarch64 已打入"

if [ -f "$BUILTIN_FP" ]; then
  install -m 644 "$BUILTIN_FP" "$STAGE/fingerprints/web_fingerprint_v4.json"
  log "内置指纹已打入"
else
  warn "未找到内置指纹 ${BUILTIN_FP}，离线包将不含内置指纹（部署后仅 AI 指纹）"
fi

[ -d "$AIG_SNAPSHOT" ] || die "未找到 AIG 快照目录 ${AIG_SNAPSHOT}"
cp -r "$AIG_SNAPSHOT" "$STAGE/fingerprints/aig-snapshot"
[ -f "$STAGE/fingerprints/aig-snapshot/NOTICE.md" ] \
  && cp "$STAGE/fingerprints/aig-snapshot/NOTICE.md" "$STAGE/NOTICE.md"
log "AI 指纹快照已打入（$(find "$STAGE/fingerprints/aig-snapshot" -name '*.yaml' | wc -l) 条）"

# ── 3. 生成 install-offline.sh（包内自带，自动选架构）──────────────────────
cat > "$STAGE/install-offline.sh" <<'OFFLINE'
#!/usr/bin/env bash
# observer_ward 离线安装入口：自动识别架构后调用 deploy.sh。
# 可透传 deploy.sh 的环境变量，例如：
#   BIND_ADDR=0.0.0.0:9000 CONFIG_DIR=/opt/ow ./install-offline.sh
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
case "$(uname -m)" in
  x86_64|amd64)  ARCH=x86_64 ;;
  aarch64|arm64) ARCH=aarch64 ;;
  *) echo "[x] 不支持的架构: $(uname -m)" >&2; exit 1 ;;
esac
BIN="${HERE}/bin/observer_ward-${ARCH}"
[ -x "$BIN" ] || { echo "[x] 离线包缺少 ${ARCH} 二进制: ${BIN}" >&2; exit 1; }
echo "[+] 架构 $(uname -m) -> 使用 ${BIN}"
exec env \
  DO_BUILD=0 \
  DO_UPDATE_FP=0 \
  BUILT_BIN="${BIN}" \
  BUILTIN_FP_SRC="${HERE}/fingerprints/web_fingerprint_v4.json" \
  AIG_SNAPSHOT="${HERE}/fingerprints/aig-snapshot" \
  bash "${HERE}/deploy.sh" "$@"
OFFLINE
chmod 755 "$STAGE/install-offline.sh"

# ── 4. 生成清单 MANIFEST.txt ───────────────────────────────────────────────
{
  echo "observer_ward 离线部署包"
  echo "版本/构建日期 : ${VERSION}"
  echo "打包时间      : $(date '+%F %T %z')"
  echo
  echo "二进制 sha256 :"
  ( cd "$STAGE/bin" && sha256sum observer_ward-* )
  echo
  echo "内容:"
  echo "  bin/observer_ward-x86_64       x86_64 静态二进制 (musl)"
  echo "  bin/observer_ward-aarch64      aarch64 静态二进制 (gnu)"
  echo "  fingerprints/web_fingerprint_v4.json  内置指纹（FingerprintHub）"
  echo "  fingerprints/aig-snapshot/     AI 指纹快照（AI-Infra-Guard，Apache-2.0）"
  echo "  deploy.sh                      部署脚本"
  echo "  install-offline.sh             离线安装入口（自动选架构）"
} > "$STAGE/MANIFEST.txt"

# ── 5. 打 tar.gz ───────────────────────────────────────────────────────────
TARBALL="${OUT_DIR}/${PKG_NAME}.tar.gz"
tar -C "$OUT_DIR" -czf "$TARBALL" "$PKG_NAME"
( cd "$OUT_DIR" && sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.tar.gz.sha256" )

log "离线包已生成 ✅"
echo "  包文件 : ${TARBALL}"
echo "  校验   : ${TARBALL}.sha256"
echo "  大小   : $(du -h "$TARBALL" | cut -f1)"
