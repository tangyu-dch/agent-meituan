#!/usr/bin/env sh
# 打包 macOS / Linux 发布包：产出 artifacts/agent-meituan-<版本>-<平台>.tar.gz
#   ./scripts/package-release-unix.sh --target aarch64-apple-darwin
#   ./scripts/package-release-unix.sh --target x86_64-unknown-linux-musl --no-build
set -eu

VERSION="${VERSION:-0.1.0}"
REPO=$(cd "$(dirname "$0")/.." && pwd)
TARGET=""
DO_BUILD=1
NO_LOGIN=0

while [ $# -gt 0 ]; do
  case "$1" in
    --target) TARGET="$2"; shift 2 ;;
    --target=*) TARGET="${1#*=}"; shift ;;
    --no-build) DO_BUILD=0; shift ;;
    --no-login) NO_LOGIN=1; shift ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
done

OS=$(uname -s)
ARCH=$(uname -m)
if [ -z "$TARGET" ]; then
  case "$OS" in
    Darwin) [ "$ARCH" = "arm64" ] && TARGET="aarch64-apple-darwin" || TARGET="x86_64-apple-darwin" ;;
    Linux)  TARGET="x86_64-unknown-linux-gnu" ;;
    *) echo "不支持的系统: $OS（请在 macOS/Linux 上执行，或用 --target 指定交叉目标）" >&2; exit 1 ;;
  esac
fi

# 平台标识（用于包名与展示）
case "$TARGET" in
  *apple-darwin) PLATFORM="macos-$( [ "${TARGET%%-*}" = "aarch64" ] && echo arm64 || echo x64 )" ;;
  *linux-musl) PLATFORM="linux-x64-musl" ;;
  *linux-gnu) PLATFORM="linux-x64" ;;
  *) PLATFORM="$TARGET" ;;
esac

# Linux 默认关闭 login（无桌面/浏览器环境），macOS 保留
if [ "$NO_LOGIN" = "0" ] && [ "${TARGET#*linux}" != "$TARGET" ]; then NO_LOGIN=1; fi
FEATURE_ARGS=""
[ "$NO_LOGIN" = "1" ] && FEATURE_ARGS="--no-default-features"

echo "==> 打包 agent-meituan $VERSION / $PLATFORM (target=$TARGET)"

BIN="$REPO/target/$TARGET/release/agent-meituan"
if [ "$DO_BUILD" = "1" ]; then
  echo "==> 编译（$FEATURE_ARGS）"
  ( cd "$REPO" && cargo build --release $FEATURE_ARGS --target "$TARGET" -p meituan-cli )
fi
[ -f "$BIN" ] || { echo "编译产物缺失：$BIN" >&2; exit 1; }

NAME="agent-meituan-$VERSION-$PLATFORM"
STAGE="$REPO/target/package/$NAME"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/resources/schemas"
cp "$BIN" "$STAGE/bin/agent-meituan"
chmod +x "$STAGE/bin/agent-meituan"
cp "$REPO"/resources/schemas/*.json "$STAGE/resources/schemas/"
# 业务规则库含客户品牌口径，不进仓库；存在才随包（本地打包带上，CI 构建不带）
if [ -f "$REPO/resources/rules.json" ]; then
  cp "$REPO/resources/rules.json" "$STAGE/resources/rules.json"
else
  echo "警告：未找到 resources/rules.json，本次包内不含业务规则库"
fi
cp "$REPO/resources/skill-clients.json" "$STAGE/resources/skill-clients.json"
[ -f "$REPO/resources/rules.local.example.json" ] && cp "$REPO/resources/rules.local.example.json" "$STAGE/resources/"
cp "$REPO/.agents/skills/meituan-ops/SKILL.md" "$STAGE/SKILL.md"
cp "$REPO/scripts/install.sh" "$STAGE/install.sh"
chmod +x "$STAGE/install.sh"
for f in LICENSE LICENSE-COMMERCIAL.md NOTICE; do
  [ -f "$REPO/$f" ] && cp "$REPO/$f" "$STAGE/$f"
done

cat > "$STAGE/README.txt" <<EOF
agent-meituan $VERSION ($PLATFORM)
内含: bin/agent-meituan + Skill(SKILL.md) + 抓取配置(resources/schemas/*.json)

一、安装
  chmod +x install.sh && ./install.sh
  默认装到 ~/.local/bin，并把 SKILL.md 注册到 ~/Doubao/skills/meituan-ops
  可选参数：--no-skill（只装 CLI）、--uninstall、--prefix=<目录>

二、安装之后
  1) 人工登录：agent-meituan login --platform kaidianbao
     Linux 无桌面环境时用 CDP 模式，或在桌面端导出 session.json 后 import
  2) 验证：agent-meituan --json auth check --warn-before 24
  3) 自检：agent-meituan selftest

三、许可
  程序主体 MIT (LICENSE)；mtgsig 加签为商业授权模块 (LICENSE-COMMERCIAL.md)；
  第三方组件见 NOTICE。未获授权时工具会直接报错拦截，不会发送未签名请求。
EOF

mkdir -p "$REPO/artifacts"
OUT="$REPO/artifacts/$NAME.tar.gz"
rm -f "$OUT"
( cd "$REPO/target/package" && tar -czf "$OUT" "$NAME" )

echo "已生成：$OUT"
if command -v sha256sum >/dev/null 2>&1; then sha256sum "$OUT"; else shasum -a 256 "$OUT"; fi
ls -lh "$OUT" | awk '{print "大小：" $5}'



