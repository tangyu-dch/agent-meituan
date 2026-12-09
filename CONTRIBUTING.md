# 参与贡献

感谢关注 agent-meituan。本文件说明开发环境、提交规范与审阅流程。

## 先读这两条

1. **不要提交私有加签模块。** `crates/meituan-signer/` 已在 `.gitignore` 中，属商业授权组件。提交前请确认 `git status` 里没有该目录；误提交会被要求从历史中清除。
2. **不要提交任何登录态或个人数据。** `session.json`、`downloads/`、`h5guard_raw.js`、数据库文件、门店真实 ID 与顾客评价原文，一律不要进仓库。示例数据请脱敏或使用虚构值。

## 开发环境

| 依赖 | 版本 | 说明 |
| :--- | :--- | :--- |
| Rust | 1.88+（Edition 2024） | `rustup default stable` 即可 |
| Node.js | 20+ | 仅桌面端（`apps/desktop`）需要 |
| WebView2 Runtime | 系统自带 | Windows 登录窗口复用，不随包分发 |

```bash
git clone https://github.com/tangyu-dch/agent-meituan.git
cd agent-meituan
cargo build --release -p meituan-cli    # 首次约 2 分钟
```

没有私有加签模块时，构建依然成功，只是本地加签能力关闭（`meituan-signature` 会自动探测并降级），相关采集会在发请求前明确报错。**修改客户端逻辑不需要该模块**，用 Mock HTTP 测试即可。

## 常用命令

```bash
cargo build --release -p meituan-cli                          # 编译
cargo test --workspace                                        # 全部测试（含 Mock HTTP / CDP / SQLite 端到端）
cargo clippy --workspace --all-targets -- -D warnings         # 静态检查（必须零告警）
cargo fmt --all                                               # 格式化
cargo test -p meituan-cli --no-default-features --target-dir target/headless --test e2e_cli_flow  # 无头精简版
```

改完抓取配置（`resources/schemas/*.json`）后，请本地跑一遍：

```bash
agent-meituan selftest --datasets store,ros,voucher
```

注意：schema JSON **不能带 UTF-8 BOM**，否则会报 `invalid resource JSON`。

## 代码约定

- **错误信息要能指导操作**：说明"发生了什么 + 为什么 + 下一步怎么做"，不要只抛 `error` 或裸 `unwrap`。
- **不允许静默降级**：数据不全、签名缺失、分页截断这类问题必须显式报错或告警。宁可失败，也不要"看起来成功"。
- **所有上游请求必须带签名**：不要新增绕过签名或直接 `reqwest::get` 的代码路径，统一走 `meituan-client`。
- 日志与错误里不得输出 Cookie、`mtgsig`、手机号等敏感值（现有实现会替换为 `[REDACTED]`，请沿用）。
- 新增数据集：在 `resources/schemas/` 加 JSON，并在 SKILL.md 的数据集表里补一行说明。

## 提交规范

采用 Conventional Commits，中文或英文均可：

```
feat(sync): 支持 feedback 按星级过滤
fix(client): 403 时重新签名并退避重试
docs(readme): 补充豆包安装步骤
refactor(storage): 抽出 CSV 去重逻辑
test(e2e): 覆盖多店批量断点续传
```

- 一个提交只做一件事；格式化与重构单独提交。
- 涉及行为变更的提交，请同时更新 `README.md` 或 `SKILL.md`。

## 提 PR 流程

1. Fork 并从 `main`（或 `master`）切分支：`feat/xxx`、`fix/xxx`。
2. 本地跑通 `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings`。
3. PR 描述里写清：**改了什么、为什么改、怎么验证的**（贴关键输出更有说服力）。
4. 涉及抓取配置的变更，请贴 `selftest` 结果。
5. 审阅通过后由维护者合并。

## 不接受的改动

- 绕过登录、验证码、滑块或平台风控的实现。
- 抓取非本人授权账号数据的功能。
- 引入 GPL / AGPL 等与本项目 MIT 许可不兼容的依赖。
- 把商业加签模块、其算法推导过程或产物提交进仓库。
- 大规模重排格式、无功能变化的"顺手重构"混在功能提交里。

## 许可证

提交代码即表示你同意以 [MIT](LICENSE) 许可发布你的贡献。涉及加签模块的改动不在开源范围内，请勿提交。