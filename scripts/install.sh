#!/usr/bin/env sh
# agent-meituan 一键安装（macOS / Linux）
#   ./install.sh                 安装 CLI + Skill 到检测到的 AI 客户端
#   ./install.sh --no-skill      只装 CLI
#   ./install.sh --uninstall     卸载
#   PREFIX=~/.local ./install.sh 自定义安装前缀
set -eu

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
CLIENTS="${CLIENTS:-all}"
INSTALL_SKILL=1
UNINSTALL=0

for arg in "$@"; do
  case "$arg" in
    --no-skill) INSTALL_SKILL=0 ;;
    --clients=*) CLIENTS="${arg#*=}" ;;
    --uninstall) UNINSTALL=1 ;;
    --prefix=*) PREFIX="${arg#*=}"; BIN_DIR="$PREFIX/bin" ;;
    -h|--help)
      sed -n '2,8p' "$0"; exit 0 ;;
    *) echo "未知参数: $arg" >&2; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }
ok()  { printf '    [OK] %s\n' "$*"; }
warn(){ printf '    [WARN] %s\n' "$*" >&2; }

if [ "$UNINSTALL" = "1" ]; then
  say "==> 卸载"
  rm -f "$BIN_DIR/agent-meituan"
  [ -d "$BIN_DIR/resources/schemas" ] && rm -rf "$BIN_DIR/resources"
  [ -f "$BIN_DIR/agent-meituan" ] && "$BIN_DIR/agent-meituan" skill uninstall --client all >/dev/null 2>&1 || true
  ok "已移除 $BIN_DIR/agent-meituan、$BIN_DIR/resources 与各客户端技能目录"
  say "提示：如需清除登录态，请手动删除 ~/.config/agent-meituan（Linux）或 ~/Library/Application Support/agent-meituan（macOS）"
  exit 0
fi

SELF_DIR=$(cd "$(dirname "$0")" && pwd)
OS=$(uname -s)
ARCH=$(uname -m)

say "=================================================="
say " agent-meituan 一键安装（macOS / Linux）"
say "=================================================="
say " 系统架构：$OS / $ARCH"
say " CLI 安装到：$BIN_DIR"
say " Skill 客户端：$CLIENTS（agent-meituan skill list 查看明细）"

# 步骤 1/4：定位二进制
say ""
say "==> 步骤 1/4 准备 CLI 二进制"
BIN_SRC=""
for candidate in \
  "$SELF_DIR/bin/agent-meituan" \
  "$SELF_DIR/agent-meituan" \
  "$SELF_DIR/target/release/agent-meituan" \
  "$SELF_DIR/target/aarch64-apple-darwin/release/agent-meituan" \
  "$SELF_DIR/target/x86_64-apple-darwin/release/agent-meituan" \
  "$SELF_DIR/target/x86_64-unknown-linux-musl/release/agent-meituan"; do
  if [ -f "$candidate" ]; then BIN_SRC="$candidate"; break; fi
done

if [ -z "$BIN_SRC" ]; then
  if command -v cargo >/dev/null 2>&1; then
    warn "未找到预编译二进制，尝试本地编译（需已安装 Rust 1.88+）"
    ( cd "$SELF_DIR" && cargo build --release --no-default-features -p meituan-cli )
    BIN_SRC="$SELF_DIR/target/release/agent-meituan"
  else
    echo "错误：未找到 agent-meituan 可执行文件，且本机没有 cargo。请下载对应平台的发布包。" >&2
    exit 1
  fi
fi
ok "使用二进制：$BIN_SRC"

# 步骤 2/4：安装 CLI 与抓取配置
say ""
say "==> 步骤 2/4 安装 CLI"
mkdir -p "$BIN_DIR"
cp -f "$BIN_SRC" "$BIN_DIR/agent-meituan"
chmod +x "$BIN_DIR/agent-meituan"
ok "已安装 $BIN_DIR/agent-meituan"

SCHEMA_SRC=""
for candidate in "$SELF_DIR/resources/schemas" "$SELF_DIR/../resources/schemas"; do
  if [ -d "$candidate" ]; then SCHEMA_SRC="$candidate"; break; fi
done
if [ -n "$SCHEMA_SRC" ]; then
  mkdir -p "$BIN_DIR/resources/schemas"
  cp -f "$SCHEMA_SRC"/*.json "$BIN_DIR/resources/schemas/" 2>/dev/null || true
  ok "已复制抓取配置 JSON 到 $BIN_DIR/resources/schemas"
else
  warn "未找到 resources/schemas，抓取数据集将不可用（仅 request/analyze 可用）"
fi

RULES_SRC=""
for candidate in "$SELF_DIR/resources/rules.json" "$SELF_DIR/../resources/rules.json"; do
  if [ -f "$candidate" ]; then RULES_SRC="$candidate"; break; fi
done
if [ -n "$RULES_SRC" ]; then
  mkdir -p "$BIN_DIR/resources"
  cp -f "$RULES_SRC" "$BIN_DIR/resources/rules.json"
  RULES_DIR="$(dirname "$RULES_SRC")"
  [ -f "$RULES_DIR/rules.local.example.json" ] && cp -f "$RULES_DIR/rules.local.example.json" "$BIN_DIR/resources/rules.local.example.json" 2>/dev/null || true
  [ -f "$RULES_DIR/skill-clients.json" ] && cp -f "$RULES_DIR/skill-clients.json" "$BIN_DIR/resources/skill-clients.json" 2>/dev/null || true
  ok "已复制规则库到 $BIN_DIR/resources/rules.json"
else
  warn "未找到 resources/rules.json，rules 子命令不可用"
fi

# 步骤 3/4：安装 Skill（目标目录由 resources/skill-clients.json 决定）
say ""
say "==> 步骤 3/4 安装 Skill"
if [ "$INSTALL_SKILL" = "1" ]; then
  if ! "$BIN_DIR/agent-meituan" skill install --client "$CLIENTS"; then
    warn "skill 命令执行失败，改用回退方式：安装到 ~/Doubao/skills/meituan-ops"
    SKILL_SRC=""
    for candidate in "$SELF_DIR/SKILL.md" "$SELF_DIR/.agents/skills/meituan-ops/SKILL.md"; do
      if [ -f "$candidate" ]; then SKILL_SRC="$candidate"; break; fi
    done
    if [ -n "$SKILL_SRC" ]; then
      mkdir -p "$HOME/Doubao/skills/meituan-ops/resources"
      cp -f "$SKILL_SRC" "$HOME/Doubao/skills/meituan-ops/SKILL.md"
      [ -n "$SCHEMA_SRC" ] && cp -Rf "$SCHEMA_SRC" "$HOME/Doubao/skills/meituan-ops/resources" 2>/dev/null || true
      ok "已安装 $HOME/Doubao/skills/meituan-ops/SKILL.md"
    fi
  fi
else
  ok "已按 --no-skill 跳过"
fi

# 步骤 4/4：自检
say ""
say "==> 步骤 4/4 自检"
"$BIN_DIR/agent-meituan" --version || warn "二进制无法执行，请检查架构是否匹配（$OS/$ARCH）"

case ":$PATH:" in
  *":$BIN_DIR:"*) ok "PATH 已包含 $BIN_DIR" ;;
  *)
    RC=""
    case "${SHELL:-}" in
      *zsh) RC="$HOME/.zshrc" ;;
      *bash) RC="$HOME/.bashrc" ;;
      *) RC="$HOME/.profile" ;;
    esac
    if [ -n "$RC" ]; then
      printf '\n# agent-meituan\nexport PATH="%s:$PATH"\nexport AGENT_MEITUAN_CLI="%s/agent-meituan"\n' "$BIN_DIR" "$BIN_DIR" >> "$RC"
      ok "已写入 PATH 到 $RC（重开终端生效）"
    fi
    ;;
esac

"$BIN_DIR/agent-meituan" auth list 2>/dev/null | head -n 5 || true

say ""
say "安装完成。"
say "--------------------------------------------------"
say " CLI          $BIN_DIR/agent-meituan"
say " 抓取配置      $BIN_DIR/resources/schemas"
say " Skill        $CLIENTS（agent-meituan skill list 查看明细）"
say "--------------------------------------------------"
say " 下一步："
say "   1) 首次使用需人工登录：agent-meituan login --platform kaidianbao"
say "      （Linux 无桌面环境时改用：agent-meituan login --platform kaidianbao --cdp，或从桌面端导出 session.json 再导入）"
say "   2) 验证链路：agent-meituan --json auth check --warn-before 24"
say "   3) 自检全部数据集：agent-meituan selftest"


