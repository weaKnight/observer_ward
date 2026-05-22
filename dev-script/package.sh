#!/usr/bin/env bash
#
# 打包 observer_ward 指纹 API 服务【离线部署包】
#
# 产物 tar.gz 内含：所选架构的静态/可移植二进制、内置指纹（FingerprintHub）、
# 自定义 AI 指纹（仓库 fingerprints/ 真源，Template YAML）、deploy.sh、
# 自动选架构的 install-offline.sh。目标机无需联网、无需 Rust 工具链即可部署。
#
# 用法:
#   ./dev-script/package.sh                       # 交叉编译并打包（默认 ARCHS）
#   ARCHS=x86_64 ./dev-script/package.sh          # 只打单架构
#   DO_BUILD=0 ./dev-script/package.sh            # 跳过编译，用已有 target/ 产物
#   BIN_X86=/path BIN_ARM=/path ./package.sh      # 直接指定外部二进制（如 CI 产物）
#   FP_SRC=/path BUILTIN_FP=/path ./package.sh    # 指定自定义指纹目录 / 内置指纹 JSON
#
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# 自定义 AI 指纹真源：仓库 fingerprints/（AIG 转换链路已移除，见 c68dd9c）。
FP_SRC="${FP_SRC:-${REPO_DIR}/fingerprints}"
BUILTIN_FP="${BUILTIN_FP:-/root/.config/observer_ward/web_fingerprint_v4.json}"
OUT_DIR="${OUT_DIR:-${REPO_DIR}/dist}"
DO_BUILD="${DO_BUILD:-1}"
VERSION="${VERSION:-$(date +%Y%m%d)}"
# 要打包的架构（空格分隔）；默认双架构，可用 ARCHS=x86_64 只打单架构。
ARCHS="${ARCHS:-x86_64 aarch64}"
# 直接指定二进制路径（如 GitHub Actions 产物）；给了就跳过本地编译。
BIN_X86="${BIN_X86:-}"
BIN_ARM="${BIN_ARM:-}"
# 架构 -> 目标三元组（aarch64 与 CI private-release.yml 一致用 gnu）。
declare -A TARGET=(
  [x86_64]="x86_64-unknown-linux-musl"
  [aarch64]="aarch64-unknown-linux-gnu"
)

log()  { printf '\033[32m[+]\033[0m %s\n' "$*"; }
warn() { printf '\033[33m[!]\033[0m %s\n' "$*"; }
die()  { printf '\033[31m[x]\033[0m %s\n' "$*" >&2; exit 1; }

cd "$REPO_DIR"

# ── 1. 取得各架构二进制 ─────────────────────────────────────────────────────
declare -A BIN
for arch in $ARCHS; do
  [ -n "${TARGET[$arch]:-}" ] || die "未知架构 ${arch}（支持: ${!TARGET[*]}）"
done
if [ -n "$BIN_X86" ] || [ -n "$BIN_ARM" ]; then
  [ -n "${BIN_X86}" ] && BIN[x86_64]="$BIN_X86"
  [ -n "${BIN_ARM}" ] && BIN[aarch64]="$BIN_ARM"
  log "使用外部二进制：${BIN_X86:-} ${BIN_ARM:-}"
else
  if [ "$DO_BUILD" = "1" ]; then
    command -v cross >/dev/null || die "需要 cross：cargo install cross --locked"
    for arch in $ARCHS; do
      log "交叉编译 ${arch} (${TARGET[$arch]}) ..."
      cross build --release --target "${TARGET[$arch]}" -p observer_ward
    done
  fi
  for arch in $ARCHS; do
    BIN[$arch]="${REPO_DIR}/target/${TARGET[$arch]}/release/observer_ward"
  done
fi
for arch in $ARCHS; do
  [ -x "${BIN[$arch]:-}" ] || die "缺少 ${arch} 二进制：${BIN[$arch]:-未指定}（设 DO_BUILD=1 或用 BIN_X86/BIN_ARM）"
done

# ── 2. 组装离线包目录 ──────────────────────────────────────────────────────
PKG_NAME="observer_ward-offline-${VERSION}"
STAGE="${OUT_DIR}/${PKG_NAME}"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/fingerprints/custom"

for arch in $ARCHS; do
  install -m 755 "${BIN[$arch]}" "$STAGE/bin/observer_ward-${arch}"
done
install -m 755 "${REPO_DIR}/dev-script/deploy.sh" "$STAGE/deploy.sh"
log "二进制已打入：${ARCHS}"

if [ -f "$BUILTIN_FP" ]; then
  install -m 644 "$BUILTIN_FP" "$STAGE/fingerprints/web_fingerprint_v4.json"
  log "内置指纹已打入"
else
  warn "未找到内置指纹 ${BUILTIN_FP}，离线包将不含内置指纹（部署后仅 AI 指纹）"
fi

[ -d "$FP_SRC" ] && ls "$FP_SRC"/*.yaml >/dev/null 2>&1 \
  || die "未找到自定义 AI 指纹目录 ${FP_SRC}（或其中无 *.yaml）"
cp -f "$FP_SRC"/*.yaml "$STAGE/fingerprints/custom/"
log "自定义 AI 指纹已打入（$(ls "$STAGE/fingerprints/custom"/*.yaml | wc -l) 条，来自仓库 fingerprints/）"

# ── 3. 生成 install-offline.sh（包内自带，自动选架构）──────────────────────
cat > "$STAGE/install-offline.sh" <<'OFFLINE'
#!/usr/bin/env bash
# observer_ward 离线安装入口：自动识别架构后调用 deploy.sh（不联网、不重建）。
# 可透传 deploy.sh 的环境变量，例如：
#   BIND_ADDR=0.0.0.0:9000 CONFIG_DIR=/opt/ow NO_BUILTIN_FP=1 ./install-offline.sh
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
case "$(uname -m)" in
  x86_64|amd64)  ARCH=x86_64 ;;
  aarch64|arm64) ARCH=aarch64 ;;
  *) echo "[x] 不支持的架构: $(uname -m)" >&2; exit 1 ;;
esac
BIN="${HERE}/bin/observer_ward-${ARCH}"
[ -x "$BIN" ] || { echo "[x] 离线包未包含 ${ARCH} 二进制: ${BIN}" >&2; exit 1; }
echo "[+] 架构 $(uname -m) -> 使用 ${BIN}"
exec env \
  DO_BUILD=0 \
  DO_UPDATE_FP=0 \
  BUILT_BIN="${BIN}" \
  BUILTIN_FP_SRC="${HERE}/fingerprints/web_fingerprint_v4.json" \
  FP_SRC="${HERE}/fingerprints/custom" \
  bash "${HERE}/deploy.sh" "$@"
OFFLINE
chmod 755 "$STAGE/install-offline.sh"

# ── 4. 生成清单 MANIFEST.txt ───────────────────────────────────────────────
{
  echo "observer_ward 离线部署包"
  echo "版本/构建日期 : ${VERSION}"
  echo "打包时间      : $(date '+%F %T %z')"
  echo "架构          : ${ARCHS}"
  echo
  echo "二进制 sha256 :"
  ( cd "$STAGE/bin" && sha256sum observer_ward-* )
  echo
  echo "内容:"
  for arch in $ARCHS; do
    echo "  bin/observer_ward-${arch}  (${TARGET[$arch]})"
  done
  echo "  fingerprints/web_fingerprint_v4.json  内置指纹（FingerprintHub）"
  echo "  fingerprints/custom/*.yaml            自定义 AI 指纹（仓库 fingerprints/ 真源，Template YAML）"
  echo "  deploy.sh                             部署脚本"
  echo "  install-offline.sh                    离线安装入口（自动选架构，不联网/不重建）"
  echo
  echo "部署: 解包后在目标机执行  sudo ./install-offline.sh"
} > "$STAGE/MANIFEST.txt"

# ── 5. 打 tar.gz ───────────────────────────────────────────────────────────
TARBALL="${OUT_DIR}/${PKG_NAME}.tar.gz"
tar -C "$OUT_DIR" -czf "$TARBALL" "$PKG_NAME"
( cd "$OUT_DIR" && sha256sum "${PKG_NAME}.tar.gz" > "${PKG_NAME}.tar.gz.sha256" )

log "离线包已生成 ✅"
echo "  包文件 : ${TARBALL}"
echo "  校验   : ${TARBALL}.sha256"
echo "  大小   : $(du -h "$TARBALL" | cut -f1)"
echo "  架构   : ${ARCHS}"
