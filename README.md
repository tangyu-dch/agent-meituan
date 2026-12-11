# agent-meituan

<p align="center">
  <b>美团经营宝 / 美团外卖 · 多店数据管家（Rust 实现）</b><br/>
  一次人工登录，23 类经营数据批量落地，直接出分析报表
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.88%2B-000000?logo=rust" />
  <img alt="Edition" src="https://img.shields.io/badge/Edition-2024-1f6feb" />
  <img alt="License" src="https://img.shields.io/badge/License-MIT-2ea44f" />
  <img alt="Signer" src="https://img.shields.io/badge/mtgsig-Commercial-d97706" />
  <img alt="Datasets" src="https://img.shields.io/badge/Datasets-23-0ea5e9" />
  <img alt="Platform" src="https://img.shields.io/badge/Platform-Windows%20%7C%20Linux-555" />
  <img alt="Version" src="https://img.shields.io/badge/Version-0.1.0-brightgreen" />
  <img alt="Release" src="https://img.shields.io/github/v/release/tangyu-dch/agent-meituan?label=Release" />
</p>

<p align="center">
  <a href="https://github.com/tangyu-dch/agent-meituan/releases/latest"><b>⬇ 下载最新发布包（Windows x64，双击 install.cmd 即装）</b></a>
</p>

美团经营宝 / 美团外卖的**开店数据管家**：一次人工登录，就能把门店、营业、评价、团购、财务、外卖等数据批量抓下来，落成 CSV 或数据库，并直接做只读分析、出报表。给店长、运营、财务用，也可以交给豆包、WorkBuddy、千问、Codex、Claude Code 等 AI 客户端自动操作。

- **不用懂技术**：解压一个 zip、双击一次 `install.cmd`，CLI 和 Skill 一起装好，检测到的 AI 客户端全部注册。
- **不用手工抄后台**：23 类数据集一条命令抓完，翻页、去重、对账都由工具处理。
- **不会"假成功"**：抓完自动对账，上游总数与实抓行数对不上会明确告警；签名缺失直接报错，绝不静默发未签名请求。
- **多店多账号**：按账号 Profile 隔离，25 家店批量跑，中断可续传。

> 说明：项目本体开源；**mtgsig 加签**是独立商业授权模块，不随源码分发。没有授权时工具会明确报错并给出替代方案（详见 [mtgsig 加签模块](#mtgsig-加签模块商业授权组件)）。

---

## 能做什么（23 类数据集）

| 场景 | 数据集 | 典型问题 |
| :--- | :--- | :--- |
| 门店与经营 | `store`、`store_detail`、`store_status`、`ros`、`flow_core` | 我有哪些店？哪家掉线了？哪家评分最低？ |
| 交易与财务 | `project`、`project_stores`、`voucher`、`profit`、`income`、`product` | 本周卖了多少？券卖得怎么样？利润和到账对得上吗？ |
| 评价与口碑 | `feedback`、`dianping_feedback`、`feedback_summary`、`feedback_reply` | 本周差评有哪些？差评原因是什么？怎么回复？ |
| 营销活动 | `special_groupon_flow`、`message` | 特价团效果如何？有没有待处理消息？ |
| 外卖（需外卖账号登录） | `waimai_store`、`waimai_order`、`waimai_feedback`、`waimai_finance`、`waimai_report_risk` | 外卖每天营业额、单量、退款、评分明细 |

配套只读分析：`analyze files / query / summary / report`，可直接对下载的 CSV 做筛选、聚合、跨表 JOIN 和一键报表，不需要先建库。

---

## 设计原则与边界

* **人工完成风控与人机校验**：`login` 命令打开可见登录窗口，由操作人员自己输入手机号/密码、填写短信验证码、完成滑块验证与门店选择。请求自动携带 `mtgsig` 签名（签名能力由商业授权模块提供，详见下文「mtgsig 加签模块」）。
* **零浏览器内核打包**：Windows 内嵌窗口复用系统 WebView2 Runtime 并直接读取登录后的 Cookie 与 `User-Agent`；外部 Edge/Chrome 模式仍通过本地 CDP 采集。
* **Linux 无头裁剪编译**：Linux 服务器端无需桌面环境或浏览器，可通过 `--no-default-features` 完全剔除 `meituan-login` 与 WebSocket/CDP 依赖。

---

## 多模块工作区结构

详细的模块边界与数据流见 [架构说明](docs/ARCHITECTURE.md)。

```text
agent-meituan/
├── apps/
│   ├── cli/                           # agent-meituan：CLI、REST 服务与 MCP stdio/HTTP 接口
│   └── desktop/                       # Tauri + React：人工操作的桌面客户端
│       ├── src/                       # React 页面、交互与样式
│       └── src-tauri/                 # Rust 桌面桥接与 CLI sidecar 打包
├── crates/
│   ├── meituan-session/               # 会话模型与多 Profile 存储
│   ├── meituan-login/                 # 人工登录及 Cookie 采集
│   ├── meituan-client/                # HTTPS 客户端、重试与会话检查
│   ├── meituan-signature/             # 加签能力封装（具体实现为商业授权私有模块）
│   └── meituan-storage/               # 数据模型与多数据库存储
├── docs/                              # API 与部署文档
└── resources/                         # 数据集配置与 Schema
```

### 模块依赖图

```mermaid
flowchart LR
    Desktop["Tauri + React 桌面客户端"]
    API["本地 REST / MCP HTTP 服务"]
    AI["AI 客户端 / 豆包远程连接器"]
    CLI["meituan-cli (agent-meituan)"]
    Session["meituan-session (Profile / Cookie 匹配 / TTL)"]
    Login["meituan-login (WebView2 / Edge/Chrome + CDP, 可裁剪)"]
    Client["meituan-client (HTTP 请求 / 在线检测 / upload & receive)"]
    Storage["meituan-storage (SQLite/PG/MySQL/CH/MongoDB + 查询)"]

    Desktop -->|"带随机令牌的 REST"| API
    AI -->|"stdio / HTTPS MCP"| CLI
    API --> CLI
    CLI -->|"login / browser"| Login
    CLI -->|"auth status/list/switch/export/import"| Session
    CLI -->|"request / auth check/upload/receive"| Client
    CLI -->|"db / sync"| Storage
    CLI -->|"sync --url"| Client

    Login --> Session
    Client --> Session
    Storage --> Session
```

### 端到端完整工作流程图

```mermaid
flowchart TD
    subgraph Desktop["阶段一：桌面端人工登录与会话采集 (Windows / macOS)"]
        D1["agent-meituan --profile shop-a login"] --> D2["打开可见登录窗口 (Windows WebView2 / 外部浏览器)"]
        D2 --> D3["人工手动操作: 输手机号/密码 -> 短信验证码 -> 滑块验证 -> 选门店"]
        D3 --> D4{"到达业务页面且含有效 Cookie?"}
        D4 -- "否 (仍在 login/epassport)" --> D3
        D4 -- "是" --> D5["读取 Cookie 与 User-Agent -> 保存 profiles/shop-a/session.json"]
        D5 --> D6["关闭浏览器窗口"]
    end

    D6 --> T1{"选择同步到 Linux 的方式"}
    T1 -- "HTTP 推送" --> T2["桌面端 auth upload --verify -> Linux 端 auth receive (Bearer Token + 0600 落盘)"]
    T1 -- "文件 / SSH 管道" --> T3["auth export | ssh ... auth import - (0600 落盘)"]

    subgraph Linux["阶段二：无头 Linux 端检测、抓取与存储 (--no-default-features)"]
        T2 --> L1["auth check --warn-before 24 (本地 TTL + 在线态检测)"]
        T3 --> L1
        L1 -- "退出码 2 (已失效) 或 3 (临近过期)" --> D1
        L1 -- "退出码 0 (有效)" --> L2["sync / request (--url 或 --input JSON/CSV, 支持 --manifest / --datasets)"]
        L2 --> L3{"是否遇到 401/403 或重定向登录页?"}
        L3 -- "是 (退出码 2)" --> D1
        L3 -- "否" --> L4["meituan-storage 缺表自动建表 -> 幂等 Upsert 入库 (SQLite/PG/MySQL/CH/Mongo)"]
        L4 --> L5["db status / db query 只读导出 JSON 或 CSV / db schema"]
    end
```

### 跨端交互时序图

```mermaid
sequenceDiagram
    actor User as 操作人员
    participant DCLI as 桌面端 agent-meituan
    participant Browser as WebView2 或外部 Edge/Chrome
    participant MT as 美团商家后台
    participant LCLI as Linux 端 agent-meituan
    participant DB as SQLite / PG / MySQL / CH / Mongo

    User->>DCLI: 执行 login
    DCLI->>Browser: 打开可见窗口 (独立 profile)
    Browser->>MT: 打开登录页
    User->>Browser: 手动输入账号、短信验证码、拖动滑块并选店
    MT-->>Browser: 跳转至 /meishi... 并写入会话 Cookie
    DCLI->>Browser: 读取 Cookies 与 User-Agent
    DCLI->>DCLI: 写入 session.json 并关闭浏览器

    User->>LCLI: 启动 auth receive --token ... --once
    User->>DCLI: 执行 auth upload --verify
    DCLI->>MT: 预检在线会话是否有效
    DCLI->>LCLI: POST session.json (Bearer Token 校验)
    LCLI->>LCLI: 以 0600 权限保存至 profiles/<profile>/session.json

    LCLI->>MT: 定时 auth check / sync --url (携带 Cookie)
    alt 会话有效
        MT-->>LCLI: 返回业务 JSON 数据
        LCLI->>DB: 自动建表 (若缺失) 并按 record_key 幂等 Upsert
    else 会话过期或重定向登录页 (退出码 2)
        MT-->>LCLI: 401/403 或 302 login.html
        LCLI-->>User: 返回退出码 2, 提示回桌面端重新 login
    end
```

---

## 编译与安装

### 0. 一键安装（CLI + Skill 同一个包，多客户端）

原先「编译 CLI」和「导入 Skill」是两件独立的事，对非开发用户不友好。现在把两者打进**同一个 zip**，接收方解压后双击一次即装完，不需要 Rust、Node.js 或任何命令知识。

**制作分发包（发布者）**

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1
# 产出 artifacts\agent-meituan-0.1.0-windows-x64.zip，约 5 MB
```

包内结构（zip 根目录扁平，不套文件夹）：

```
SKILL.md                  技能定义（位于根目录，因此该 zip 也可在各客户端的「上传/导入技能」里直接使用）
install.cmd               双击入口
install.ps1               安装逻辑
bin\agent-meituan.exe     已编译 CLI，接收方无需工具链
README.txt                使用说明（含参数、登录、排错）
```

加 `-SkipBuild` 可跳过编译、直接使用现有产物；加 `-SkillOnly` 只生成仅含 `SKILL.md` 的 `meituan-ops-skill.zip`。

**安装（接收方）**

解压后双击 `install.cmd`，或执行：

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1
```

脚本按顺序完成 4 步，并打印每一步的结果：

1. 准备二进制：源码仓库内检测到 `cargo` 就执行 `cargo build --release -p meituan-cli`；发布包内直接使用 `bin\agent-meituan.exe`
2. 安装 CLI：复制到 `%USERPROFILE%\.local\bin`，缺失时补进用户 PATH，并写入 `AGENT_MEITUAN_CLI`
3. 安装 Skill：执行 `agent-meituan skill install --client all`，把 `SKILL.md` + 规则库 + 抓取配置装进**所有检测到的 AI 客户端**（豆包、WorkBuddy / CodeBuddy、Qwen Code、千问办公、Codex、Claude Code、通用 `~/.agents/skills`），目标目录见 `resources\skill-clients.json`
4. 自检：执行 `--version` 与 `auth list`，报告版本和账号 Profile 状态

同一个 `install.ps1` 靠是否存在 `Cargo.toml` 自动区分「源码仓库模式」与「发布包模式」，因此仓库内和 zip 内都不需要改脚本。脚本可重复执行（覆盖升级）。常用参数：

| 参数 | 作用 |
| :--- | :--- |
| `-SkipBuild` | 不编译，直接安装已有产物 |
| `-InstallDir <PATH>` | 自定义 CLI 安装目录 |
| `-Clients <id,...>` | 只装到指定客户端，或 `all`（默认，所有检测到的客户端）；`agent-meituan skill list` 可查 id 与状态 |
| `-SkillDir <PATH>` | 额外的自定义技能根目录（可重复），用于注册表里没有的客户端 |
| `-NoSkill` | 只装 CLI |
| `-NoPath` | 不改动 PATH |
| `-Headless` | 编译 Linux 无头版（`--no-default-features`） |
| `-Uninstall` | 删除已安装的 CLI、Skill 目录与 `AGENT_MEITUAN_CLI` |

装完需重启正在使用的 AI 客户端（Skill 与新环境变量在进程启动时读取），首次使用仍需人工登录。若签名或会话异常，退出码 `2` 表示需回桌面端重登。

### 多平台发布（macOS / Linux）

Windows 是主要交付平台；macOS 与 Linux 走同一套源码，只是安装脚本和登录方式不同。

| 平台 | 产物 | 安装方式 | 登录方式 |
| :--- | :--- | :--- | :--- |
| Windows 10/11 x64 | `agent-meituan-<版本>-windows-x64.zip` | 解压双击 `install.cmd` | 内嵌 WebView2 窗口 |
| macOS Apple Silicon | `agent-meituan-<版本>-macos-arm64.tar.gz` | `chmod +x install.sh && ./install.sh` | 本机 Chrome / Edge（CDP） |
| macOS Intel | `agent-meituan-<版本>-macos-x64.tar.gz` | 同上 | 同上 |
| Linux x64 | `agent-meituan-<版本>-linux-x64-musl.tar.gz` | 同上 | 服务器无桌面时用 CDP，或从桌面端导出 `session.json` 后 `import` |

**推荐：交给 GitHub Actions 出包**

仓库已内置 `.github/workflows/release.yml`，矩阵覆盖上面四个平台。推一个 `v*` 标签就会自动编译、打包、算 SHA256 并挂到 Release：

```bash
git tag v0.1.0 && git push origin v0.1.0
# 只编译不发版：Actions → release → Run workflow
```

> **Runner 标签别乱写**：`macos-13` / `macos-14` 已退役，写进 `runs-on` 后任务排队 1 秒就被判 `cancelled`（日志为空，很像权限问题，其实是标签不存在）。当前用 `macos-26`（Apple Silicon）与 `macos-15-intel`（Intel）。版本号由标签自动解析（`v0.2.0` → `0.2.0`），手动触发时读 `Cargo.toml`。

**加签模块怎么进 CI（关键）**

`crates/meituan-signer` 不进仓库（商业授权），所以 CI 默认编出的是"无加签"版本。要出可用包，把私有模块打成 base64 塞进仓库 Secrets，工作流会在编译前还原它：

```powershell
# 在本机仓库根目录执行（PowerShell）
Compress-Archive -Path crates\meituan-signer -DestinationPath "$env:TEMP\signer.zip"
$b64 = [Convert]::ToBase64String([IO.File]::ReadAllBytes("$env:TEMP\signer.zip"))
Set-Clipboard $b64   # 粘贴到 GitHub → Settings → Secrets and variables → Actions → 新建 SIGNER_MODULE_B64
```

不配这个 Secret 也能跑，只是产物需要配合 `--signer-url` 指向签名服务才能取数——这与本地构建的行为一致，缺模块会直接报错拦截。

> 本仓库已注入该模块，`v0.1.0` 发布的四个平台包均由 CI 构建、都带本地加签，可直接交付。

**本机出 Linux 包（不依赖 CI）**

装了 Docker 的话，一条命令就能产出静态链接的 Linux 二进制（不依赖 glibc）：

```powershell
docker run --rm -v "${PWD}:/src" -w /src -e CARGO_TARGET_DIR=/src/target/linux-musl rust:1.90-bookworm `
  bash -lc "rustup target add x86_64-unknown-linux-musl && apt-get update -qq && apt-get install -y -qq musl-tools && cargo build --release --target x86_64-unknown-linux-musl --no-default-features -p meituan-cli"
```

**本机出 macOS 包**

必须在 Mac 上（或 CI 的 macOS runner）执行，Windows 无法交叉编译 macOS：

```bash
cargo build --release --target aarch64-apple-darwin -p meituan-cli   # Apple Silicon
cargo build --release --target x86_64-apple-darwin  -p meituan-cli   # Intel
./scripts/package-release-unix.sh --target aarch64-apple-darwin --no-build
```

想一个包同时跑两种 Mac，可以合并成通用二进制：

```bash
lipo -create target/aarch64-apple-darwin/release/agent-meituan \
             target/x86_64-apple-darwin/release/agent-meituan \
     -output agent-meituan-universal
```

**macOS / Linux 安装脚本做了什么**

`scripts/install.sh`（POSIX sh，macOS 与 Linux 通用）与 Windows 版等价：把二进制装到 `~/.local/bin`，抓取配置放到 `~/.local/bin/resources/schemas`（CLI 会自动从可执行文件同级向上找 `resources/schemas`），`SKILL.md` 装到 `~/Doubao/skills/meituan-ops`，并把 PATH 写进 `~/.zshrc` / `~/.bashrc`。支持 `--no-skill`、`--uninstall`、`--prefix=<目录>`。

**两个平台坑**

- **macOS Gatekeeper**：从网上下载的未签名二进制会被拦。首次运行若提示"无法验证开发者"，执行 `xattr -d com.apple.quarantine ./bin/agent-meituan`；要对外分发建议做 codesign + notarize。
- **Linux 服务器**：无桌面环境时不要装 `login` feature（发布包默认已是 `--no-default-features`），登录在你自己电脑上完成，再 `agent-meituan auth export` → 拷贝 → `auth import` 到服务器。

### 在各家 AI 客户端里装上这个技能（给使用者看的分步说明）

1. **拿到发布包**：`agent-meituan-<版本>-<平台>.zip|tar.gz`，解压到任意目录（路径别太深，别在压缩包里直接双击）。
2. **装 CLI**：Windows 双击 `install.cmd`；macOS / Linux 执行 `chmod +x install.sh && ./install.sh`。看到 `安装完成` 即成功。
3. **装技能**：安装脚本第 3 步会跑 `agent-meituan skill install --client all`，把 `SKILL.md` + 规则库 + 抓取配置装进**所有检测到的客户端**。装到哪儿、装了没有，用一条命令看清：

   ```powershell
   agent-meituan skill list          # 列出客户端、目标目录、是否已安装
   agent-meituan skill install --client workbuddy   # 只装某一个（id 逗号分隔）
   agent-meituan skill install --dir D:\my-skills   # 注册表外的客户端，指定目录
   ```

   | 客户端 | 用户级技能目录 |
   | :--- | :--- |
   | 豆包桌面端 | `~/Doubao/skills`、`~/.doubao/skills` |
   | WorkBuddy / CodeBuddy | `~/.codebuddy/skills` |
   | Qwen Code（通义千问 CLI） | `~/.qwen/skills` |
   | 千问办公 | `~/.qwenworkcn/skills` |
   | OpenAI Codex CLI | `~/.codex/skills`（需在 `config.toml` 的 `[skills]` 里开启） |
   | Claude Code | `~/.claude/skills` |
   | 通用 Agent Skills 标准 | `~/.agents/skills`（Codex、Qwen Code 等都会读） |

   这张表就是 `resources/skill-clients.json`，新增客户端只需加一条，不用改代码。
   WorkBuddy 桌面版、千问办公这类只有「上传技能」入口的，用 `scripts\package-release.ps1 -SkillOnly` 打出的 `meituan-ops-skill.zip` 直接上传即可（zip 根目录就是 `SKILL.md`）。
4. **重启客户端**：完全退出（托盘也退出）再打开，技能与新环境变量才会生效。
5. **先登录一次**：`agent-meituan login --platform kaidianbao`，在弹出的窗口里自己完成手机号、验证码、滑块和选店 —— 这一步只能人工做。
6. **验证**：`agent-meituan --json auth check --warn-before 24`，看到有效即可。之后在客户端里直接说需求，例如「看一下小十字店本周的差评」。

> 云端对话不能操作用户电脑上的 CLI；技能依赖本机可执行文件，请在**安装 CLI 的这台电脑**上使用桌面端客户端。

> 云端对话不能操作用户电脑上的 CLI；技能依赖本机可执行文件，请在**安装 CLI 的这台电脑**上使用豆包桌面端。

### 十分钟跑通第一个任务（CLI 常用命令）

```powershell
# 0) 看有哪些数据集、当前哪个账号
agent-meituan schema list
agent-meituan auth list

# 1) 先看自己有哪些门店，拿到 poi_id
agent-meituan sync store --output csv
#    → downloads\kaidianbao-import_stores_2026-12-09.csv

# 2) 用门店 ID 抓单店数据（poi_id 换成上一步 CSV 里的真实值）
agent-meituan sync feedback --var poi_id=1621802872 --output csv
agent-meituan sync ros --var poi_id=1621802872 --output csv

# 3) 抓整账号的经营数据
agent-meituan sync store,profit,voucher --output csv

# 4) 直接对下载的 CSV 做分析，不用建库
agent-meituan --json analyze summary --dir ./downloads
agent-meituan --json analyze query --dataset voucher --file ./downloads/xxx.csv --sql "select store_name, sum(customer_paid) from t group by 1 order by 2 desc"

# 5) 改完配置或换了账号，先跑自检
agent-meituan selftest
```

`selftest` 会把每个数据集标成 `OK / WARN / SKIP / FAIL`：`SKIP` 多为缺 `--var` 或接口已下线，`WARN` 表示上游总数与实抓行数不一致（数据可能不全，需要重跑），只有 `FAIL` 才是真故障。

### 1. 桌面端完整版（含 `login` 可见浏览器登录）

```bash
cargo build --release -p meituan-cli
```

编译产物位于 `target/release/agent-meituan`（Windows 为 `target\release\agent-meituan.exe`）。

### 2. Linux 无头极简版（推荐用于服务器部署）

关闭默认的 `login` feature，剔除浏览器与 CDP 相关依赖：

```bash
cargo build --release -p meituan-cli --no-default-features
```

如需构建无外部动态库依赖的静态二进制（Linux）：

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release -p meituan-cli --no-default-features --target x86_64-unknown-linux-musl
```

---

## 快速上手

### Windows 登录窗口

双击 **`agent-meituan-desktop.exe`**，选择**美团经营宝**或**美团外卖**及账号，打开内嵌 WebView2 登录网页。人工完成验证码、选店后会话自动保存。登录期间选择器隐藏，结束后恢复；桌面端只保留登录入口，采集和分析由 CLI / Skill 调度。

桌面登录不启动后台采集服务，也不会在退出时停止独立的任务服务。内嵌窗口没有浏览器标签栏；外部 Edge / Chrome 备用登录使用应用窗口模式，同样隐藏浏览器标签栏和地址栏。CLI 可独立运行，例如 `agent-meituan login --platform kaidianbao`、`agent-meituan serve --token <SECRET>`。

从源码启动和打包：

```powershell
cd apps/desktop
npm ci
npm run tauri:dev
# 发布安装包：npm run tauri:build
```

`npm run sidecar` 会先构建并复制 CLI，再启动 Tauri。桌面窗口和 CLI 使用相同的本机会话目录。Tauri 在 Windows 复用系统 WebView2 Runtime；安装包不附带 Chromium 浏览器内核。

### 第一步：在本地桌面端人工登录

```bash
# 如需切换到外部浏览器，可查看本机探测到的 Edge / Chrome 路径
agent-meituan browser

# 登录美团经营宝（不传 --profile 时自动识别账号/品牌名作为 --profile 并设为默认）
agent-meituan login --platform kaidianbao

# 登录美团外卖商家版
agent-meituan login --platform waimai

# 或显式指定中文/自定义账号名作为 --profile
agent-meituan --profile 品牌A login --platform kaidianbao
```

Windows 默认在程序内嵌 WebView2 窗口打开登录页，使用系统已安装的 WebView2 Runtime，不随程序打包浏览器内核。其他桌面系统沿用外部 Edge/Chrome。可传 `--system-browser` 使用原来的外部浏览器流程；指定 `--browser <PATH>` 或 `--keep-open` 时也使用外部浏览器。

发布 Windows 程序时只需分发本项目的可执行文件；目标电脑若缺少 WebView2 Runtime，按[微软的运行时分发说明](https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution)安装 Evergreen Runtime。程序初始化失败时会提示安装或更新运行时。

在弹出的窗口中手动完成登录、短信验证、滑块与选店后：
* **经营宝（`kaidianbao`）**：页面跳转至 `https://ecom.meituan.com/meishi...` 且检测到有效 Cookie 时自动保存；
* **外卖商家版（`waimai`）**：页面离开 `#/login` 登录路由到达 `https://e.waimai.meituan.com/` 且检测到有效 Cookie 时自动保存；
* 外部浏览器模式下，若在交互式终端中操作且希望提前保存当前页面的 Cookie，可按 `Enter` 键；保存后默认激活的 `--profile` 会自动设为该账号名称（不再使用 `default`）。

### 第二步：同步会话到 Linux 服务器（支持 HTTP 上传或文件拷贝）

#### 方式 A：通过 HTTP 直接上传（配合 `auth receive` 或自定义接口）

```bash
# 1) 在 Linux 服务器端启动轻量 HTTP 接收端（--once 收到一次即退出；建议配合反向代理 HTTPS 使用）
agent-meituan --profile shop-b auth receive --listen 0.0.0.0:8787 --token your-secret --once

# 2) 在桌面端登录完成后直接通过 HTTP 上传（--verify 会先在线校验有效性再上传）
agent-meituan --profile shop-b auth upload http://你的服务器IP:8787/session --token your-secret --verify
```

> `auth upload` 发送标准 `SessionData` JSON（`Content-Type: application/json`，附带 `X-Meituan-Profile` 请求头），因此也可直接对接你自己编写的后端接口或 Webhook：
> `agent-meituan auth upload https://your-api.example.com/meituan/session -H "Authorization: Bearer <TOKEN>"`

#### 方式 B：通过 `scp` / `ssh` 管道文件传输

```bash
# 1) 在桌面端导出
agent-meituan --profile shop-b auth export -o session.json

# 2) 复制到 Linux（示例）
scp session.json user@your-linux-host:/tmp/session.json

# 3) 在 Linux 端导入（将以 0600 权限保存）
agent-meituan --profile shop-b auth import /tmp/session.json
rm -f /tmp/session.json

# 或者直接通过 SSH + 标准输入管道导入，不在服务器留临时文件：
agent-meituan --profile shop-b auth export | ssh user@your-linux-host "agent-meituan --profile shop-b auth import -"
```

### 第三步：检查会话状态、发起请求与落库查询

```bash
# 切换默认 profile 后可省略 --profile
agent-meituan auth switch shop-b
agent-meituan auth list

# 客户端检测会话有效性（本地 TTL + 在线校验）
agent-meituan auth check --warn-before 24

# 发起已认证请求
agent-meituan request https://ecom.meituan.com/meishi/ -i -o page.html --retries 2 --fail

# 初始化默认 SQLite 库表、同步数据并只读查询
agent-meituan db init
agent-meituan sync store --input ./stores.csv
agent-meituan db query --dataset store --limit 20
```

---

## 本地存储目录说明

未指定 `--session-file` 时，默认存放在系统的用户配置目录下（由 `dirs::config_dir()` 决定）：
* **Linux**：`~/.config/agent-meituan/`
* **macOS**：`~/Library/Application Support/agent-meituan/`
* **Windows**：`%APPDATA%\agent-meituan\`

目录结构如下：

```text
agent-meituan/
├── active-profile                     # 当前默认激活的 profile 名称
├── profiles/
│   └── <profile>/
│       ├── session.json               # 导出的 Cookie 与 User-Agent（Unix 下权限 0600）
│       └── browser-profile/           # 桌面端该 profile 专用的浏览器用户数据目录；WebView2 使用其 webview2/ 子目录
└── data/
    ├── <profile>.db                   # per-account 模式下该账号的默认 SQLite 数据库
    └── shared.db                      # shared 模式下多账号共用的默认 SQLite 数据库
```

> 若早期单账号版本曾在根目录生成过 `session.json`，在未创建 `profiles/default/session.json` 时会自动向后兼容读取。

---

## 命令参考

### 全局参数

| 参数 | 环境变量 | 说明 |
| :--- | :--- | :--- |
| `-p, --profile <NAME>` | `AGENT_MEITUAN_PROFILE` | 指定多门店/多账号 Profile 名称（支持中文账号名，仅禁用空白、控制符与路径字符 `/ \ : * ? " < > |`；未传时默认使用当前登录激活的账号名） |
| `--session-file <PATH>` | `AGENT_MEITUAN_SESSION` | 直接指定会话文件路径（覆盖 `--profile` 与默认目录） |
| `--json` | — | 以机器可读的 JSON 格式输出结果（失败时也会输出 `{"ok":false,"error":"..."}`） |

### `login`（仅启用 `login` feature 时可用）

| 参数 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `--platform <PLATFORM>` | **必填** | 指定登录业务平台：`kaidianbao`（经营宝，别名 `kdb`/`merchant`/`经营宝`）或 `waimai`（外卖，别名 `wm`/`operator`/`外卖`） |
| `--url <URL>` | 按平台自动选择 | 覆盖浏览器入口地址（经营宝默认 `https://ecom.meituan.com/meishi/`，外卖默认 `https://e.waimai.meituan.com/new_fe/login_gw#/login`） |
| `--success-prefix <PREFIX>` | 按平台自动选择 | 覆盖登录完成判定的 URL 前缀 |
| `--browser <PATH>` | 无 | 指定 Edge / Chrome 可执行文件路径，同时切换到外部浏览器模式 |
| `--system-browser` | Windows 下为 `false` | 使用外部 Edge / Chrome 窗口；Windows 默认使用内嵌 WebView2 |
| `--timeout-secs <SECS>` | `300` | 等待人工登录完成的超时秒数 |
| `--keep-open` | `false` | 保存会话后保持外部浏览器窗口不关闭；传入时使用外部浏览器模式 |
| `--all-domains` | `false` | 保存全部域名的 Cookie（默认仅保留 `meituan.com`、`sankuai.com`、`dianping.com`） |

### `auth`

* `agent-meituan auth status [--verify] [--verify-url <URL>] [--warn-before <HOURS>] [--verbose]`
  * 查看当前会话文件状态、本地有效性、关键 Cookie 剩余有效期，并可选发送轻量 GET 请求验证登录态是否仍被服务端接受。
* `agent-meituan auth check [--offline] [--verify-url <URL>] [--warn-before <HOURS>]`
  * 客户端专用的会话有效性检测命令：默认同时检查本地 Cookie/TTL 与在线登录态（传 `--offline` 时仅做本地检测），无效/过期返回退出码 `2`。
* `agent-meituan auth list`
  * 列出所有已保存的 Profile 及其激活标记 `*`、Cookie 数量与剩余 TTL。
* `agent-meituan auth switch <NAME>`
  * 切换默认激活的 Profile。
* `agent-meituan auth export [-o <PATH>]`
  * 导出会话 JSON；省略 `-o` 或传入 `-` 时输出到标准输出。
* `agent-meituan auth upload <URL> [-X post|put] [--token <TOKEN>] [-H <Header>] [--retries <N>] [--verify] [--verify-url <URL>] [--force]`
  * 上传前默认做本地有效性检测（传 `--verify` 时先在线校验通过再上传；`--force` 可跳过本地过期检查）。`--token` 支持环境变量 `AGENT_MEITUAN_UPLOAD_TOKEN`。
* `agent-meituan auth import <INPUT>`
  * 从文件或标准输入（`-`）导入会话 JSON。
* `agent-meituan auth receive [--listen <IP:PORT>] [--token <TOKEN>] [--no-auth] [--allow-profile-header] [--once]`
  * 在 Linux 服务器端启动轻量 HTTP 接收服务，校验 Bearer Token（支持 `AGENT_MEITUAN_UPLOAD_TOKEN`）与 JSON 后自动落盘（`0600` 权限）。
* `agent-meituan auth logout [--purge-profile]`
  * 删除当前 Profile 的 `session.json`；附带 `--purge-profile` 时同时清理本地 `browser-profile/` 目录。

### `request`

```bash
agent-meituan request <URL> [OPTIONS]
```

| 参数 | 说明 |
| :--- | :--- |
| `-X, --method <METHOD>` | HTTP 方法：`get`（默认）、`post`、`put`、`delete`、`patch` |
| `-H, --header <Name: Value>` | 附加请求头，可多次传入 |
| `--h5guard-js [FILE]` | 启用本地加签（需已安装商业授权模块）。省略 `FILE` 时自动准备本地脚本缓存并复用；指定 `FILE` 时使用该文件。也可用 `AGENT_MEITUAN_H5GUARD_JS` 指定 |
| `--signer-url <URL>` | 外部签名服务地址；与 `--h5guard-js` 互斥。没有加签模块时，这是唯一可用的加签方式（也可设置 `AGENT_MEITUAN_SIGNER_URL`） |
| `--mtgsig-placement <header\|query>` | 签名位置，默认 `header`；接口要求 URL 参数时选择 `query`（返回日志中自动脱敏为 `[REDACTED]`） |
| `-d, --data <BODY>` | 文本请求体（支持 `{{placeholder}}` 模板占位符） |
| `--data-file <PATH>` | 从文件读取二进制/文本请求体 |
| `--var <KEY=VALUE>` | 覆盖 URL / 请求头 / 请求体中的 `{{key}}` 模板变量（可重复传入） |
| `-i, --include` | 输出响应头（配合 `--json` 时包含在 `headers` 字段中） |
| `-o, --output <PATH>` | 将响应体写入指定文件（不混入 stdout） |
| `--retries <N>` | 遇到网络错误或 HTTP 5xx 时的指数退避重试次数（默认 `0`） |
| `-f, --fail` | HTTP 状态码 `>= 400` 或检测到跳转到登录页时返回非零退出码 |
| `--allow-expired` | 允许在本地 Cookie 判定已过期时仍发送请求（默认会提前拦截报错） |
| `--no-redirect` | 禁止自动跟随 HTTP 重定向 |

### mtgsig 加签模块（商业授权组件）

美团网关会对未签名（或签名不正确）的请求直接返回 `403`。本项目的自动加签能力由一个**独立的商业授权模块**提供，该模块的源码不随仓库、也不随源码压缩包分发。

**没有该模块时会发生什么（重要）**

工具**不会**静默以未签名方式发送请求。缺少该模块时，所有需要加签的采集会立即终止并返回明确提示：

```
缺少 mtgsig 加签模块，已终止本次请求（不会以未签名方式发送）。
美团网关会拒绝未签名流量，静默降级只会让结果看起来成功、实际数据不全，因此这里直接报错。
可选处理方式：
  1) 购买并启用加签授权模块（该模块为商业授权组件，不随源码分发），然后按官方发布包重新安装；
  2) 已有签名服务时，加 --signer-url http://<host>:<port> 指向它；
  3) 仅调试无需签名的接口时，显式传 --signer-url 或 --var 指定后端；
  4) 直接使用官方发布包（install.cmd 一键安装，内置加签能力）。
```

这样设计是刻意的：静默降级会让任务"看起来成功、数据其实不全"，比直接报错更难排查。

**获取与启用**

* **最省事**：使用官方发布包（`artifacts\agent-meituan-<版本>-windows-x64.zip`），双击 `install.cmd` 装完即带加签能力，无需任何配置。
* **源码自建**：加签模块需单独授权。拿到授权模块后放到 `crates/meituan-signer/`（该目录已被 `.gitignore` 忽略，不会被提交），重新 `cargo build`，构建脚本会自动探测并启用本地加签；未探测到则自动编译为"无加签"版本。
* **已有签名服务**：直接用 `--signer-url` 指向它，无需本地模块。

```bash
agent-meituan sync store --signer-url http://127.0.0.1:18088
agent-meituan request 'https://ecom.meituan.com/api/example' --signer-url http://127.0.0.1:18088 --mtgsig-placement query
```

`POST /sign` 请求体示例（签名服务需实现该协议）：

```json
{"method":"POST","url":"https://ecom.meituan.com/api/example","headers":{"Content-Type":"application/json","Cookie":"eplt=...","User-Agent":"Mozilla/5.0"},"body":"{\"page\":1}"}
```

成功时返回 `{"code":200,"message":"SUCCESS","signature":"..."}`。加签失败时不会回退到任何模拟算法。

**授权说明**

加签模块按账号授权，需单独购买（含源码授权与发布包授权两种）。授权后你会获得：可用的发布包 / 私有模块目录，以及对应的更新与故障支持。联系方式：`<在此填写你的联系方式>`。授权仅限你方账号自用，不得转售或二次分发。

### `browser`

列出本机自动探测到的 Edge / Chrome 可执行文件路径。

---

### `rules`（业务规则库：口径集中管理，可扩展）

三分类判定、规格达标线、品牌例外、四层金额、评价好差评、门店范围、红线与问法路由，全部集中在一个文件 `resources/rules.json` 里。**`SKILL.md` 只是规则的入口**，不再重复口径正文，避免两处写不一致。

> 规则库属于客户业务口径（含真实品牌名），**不进公开仓库**：源码仓库里没有该文件；GitHub 发布包同样不含，只有本地打包（`scripts/package-release.ps1` / `package-release-unix.sh`）在你机器上存在 `resources/rules.json` 时才会打进包里。使用时可把规则文件放到 `<安装目录>/resources/rules.json`，或用 `AGENT_MEITUAN_RULES_FILE` 指定路径，也可只写自己的叠加层 `%APPDATA%\agent-meituan\rules.local.json`。

```powershell
agent-meituan rules list                       # 总览：分类阈值 + 品牌口径 + 问法类型
agent-meituan rules show --brand 品牌A          # 某个品牌生效的口径（自动合并默认规则）
agent-meituan rules show --json                # 完整规则库（含 metrics / red_lines）
agent-meituan rules detect                     # 从门店档案 CSV 识别当前账号登录了哪些品牌
agent-meituan rules intent "上周差评有哪些"       # 问法路由：命中哪个意图、拉哪些数据集、按什么步骤
agent-meituan rules classify --brand 品牌A --input downloads\voucher_sales.csv --column project_name
agent-meituan rules path                       # 规则库在哪、扩展文件放哪、合并规则怎么算
agent-meituan rules check                      # 改完规则自检（重名、阈值、意图缺数据集）
```

**两层规则，扩展不动代码、不动 SKILL、不用重新编译：**

| 层 | 位置 | 升级时 |
| :--- | :--- | :--- |
| 基础库 | 随包安装的 `resources/rules.json` | 整体替换 |
| 扩展库 | `%APPDATA%\agent-meituan\rules.local.json`（macOS/Linux：`~/.config/agent-meituan/rules.local.json`） | 保留，不覆盖 |

扩展文件只写要改的部分即可，模板见随包 `resources/rules.local.example.json`：

- 对象：逐字段覆盖，未写的字段继承基础库；
- 品牌数组按 `name`、问法数组按 `id` 匹配，同名只覆盖写到的字段，新名字直接追加；
- 字符串数组做并集去重（例如往 `global_cake_keywords` 加一个关键字）。

```jsonc
// rules.local.json：新增一个品牌 + 改一个阈值 + 加一条红线
{
  "classification": { "spec_thresholds": { "cup": 8 } },
  "brands": [{ "name": "新品牌", "aliases": ["新品牌面包"], "amount_total_excludes_voucher": true }],
  "red_lines": ["新增红线：团购订单不计入门店营业额"]
}
```

临时试一套规则用环境变量：`AGENT_MEITUAN_RULES_OVERLAY=<文件>`（叠加）；`AGENT_MEITUAN_RULES_FILE=<文件>`（整体替换，仅调试）。

### `cache`（缓存治理：超过 10G 或超过一年就清）

CSV 落盘用久了会堆成几十 G，`cache` 把「占了多少、谁最老、该删什么」一次算清。判定口径与 `SKILL.md` 一致：**单次统计总量 > 10 GB，或存在最后修改时间 > 365 天的文件**，就应当清理。

```powershell
agent-meituan cache status                        # 总量 / 文件数 / 最老文件年龄 / 是否该清
agent-meituan cache status --dir ./downloads --dir D:\meituan-data
agent-meituan cache clean                         # 演练：只列清单与预计释放量，不删
agent-meituan cache clean --yes                    # 真删
agent-meituan cache clean --max-age-days 180 --yes # 客户要求只留半年时
agent-meituan --json cache status                  # 结构化，便于接监控
```

清理规则：先删「超过年限」的文件；若总量仍超阈值，从最老的开始删到阈值以下。`session.json`、`rules.json`、`*.db`、`downloads\.batch_state\` 属不可再生数据，工具内置保护，永不参与清理；盘符根目录与用户主目录会被拒绝执行。

### `update`（自更新：只换程序和抓取配置，规则库与会话不动）

从 GitHub Release 取当前平台的包，校验 SHA256 后替换。**替换范围**：可执行文件、`resources/schemas/*.json`、`SKILL.md`、`skill-clients.json`、安装脚本；**永不触碰**：`rules.json`、`rules.local*.json`、`session.json`、`*.db`、`downloads/`。

```powershell
agent-meituan update --check          # 只看有没有新版，不动任何文件
agent-meituan update                  # 演练：列出将替换/保留的内容
agent-meituan update --yes            # 真正执行
agent-meituan update --yes --force    # 同版本也覆盖重装（修复受损安装）
agent-meituan update --yes --no-skill # 只换程序与配置，不刷新客户端技能
agent-meituan update --tag v0.3.2     # 回退/固定到指定版本（--version 为别名）
```

- 资产按平台自动选择：`windows-x64`(zip)、`macos-arm64`/`macos-x64`(tar.gz)、`linux-x64-musl`(tar.gz)。
- 校验：下载后比对发布页的 `SHA256SUMS`，不一致直接中止，一个文件都不会被替换；拿不到校验文件时明确提示“未做哈希校验”。
- 限流兜底：GitHub API 403/限流时自动改走发布页重定向取版本号，再按命名规则拼下载地址；设置 `GH_TOKEN` 可提高额度。
- Windows 上正在运行的程序无法直接覆盖：先改名为 `agent-meituan.exe.old` 再落新文件，下次更新时清理。
- 更新完建议跑一次 `agent-meituan doctor`。

### `doctor`（一条命令看清能不能用）

排查「装了但用不了」时先跑它，不用猜。逐项检查：构建信息、Python / pip 运行环境、本地加签能力、签名服务配置、登录会话、内置资源（schemas / rules.json / skill-clients.json）、各 AI 客户端的 Skill 安装状态。

> CSV/JSON 分析和报表由 Rust CLI 原生完成，无需 Python。XLSX/XLS 可下载和发现，但工作表需由宿主表格工具或外部转换工具解析；Python、pandas、openpyxl、matplotlib 只是可选方案。doctor 缺 Python 时仅给信息提示。

```powershell
agent-meituan doctor           # 人读格式
agent-meituan --json doctor    # 结构化输出，便于脚本判断
```

输出形如：

```
[OK  ] 构建           agent-meituan 0.3.3（windows-x86_64，release 构建）
[OK  ] Python       Python 3.13.16（命令：python）
[OK  ] pip          pip 25.0.1 from ...\Python312\Lib\site-packages\pip (python 3.12)
[OK  ] 本地加签         已内置本地 mtgsig 加签（本次构建包含私有加签模块），所有接口默认带签发送
[INFO] 签名服务         未配置远程签名服务（本地加签已可用，无需配置）
[OK  ] 登录会话         账号 kaidianbao-import：ok，cookie 19/20 有效，剩余 约 63 天 19 小时
[OK  ] 抓取配置         24 个 JSON（...\resources\schemas）
[OK  ] 规则库          v2：6 个品牌、10 类问法，未使用扩展规则
[OK  ] 客户端注册表       7 个客户端
[OK  ] 技能安装         已装到 豆包（桌面端）、OpenAI Codex CLI（共 2 个客户端）
```

退出码：`0` 正常、`3` 有警告（能用但要注意）、`2` 有阻断项（先修）。最常见的两种阻断：

- `本地加签` 判 FAIL → 这个二进制不含加签模块（多见于自己从源码编译），带签接口会直接报 `SIGNER_MODULE_MISSING`。换官方发布包，或配置 `--signer-url`。
- `登录会话` 判 FAIL → 还没登录或会话已过期，跑 `agent-meituan login --platform kaidianbao`。

---

## 数据抓取、CSV 默认导出与多数据库存储（`sync` / `db`）

在导入有效会话后，可通过 `sync` 命令抓取以下 7 类业务数据集。**`sync` 默认将解析后的结构化数据保存为 CSV 文件（写入 `--csv-dir`，默认 `./downloads/<table>_<YYYY-MM-DD>.csv`，不再默认创建 SQLite）**；当需要入库时，显式传入 `--backend <sqlite|postgres|mysql|clickhouse|mongodb>`、`--dsn <DSN>` 或 `--output db` 即可自动建表并幂等写入目标数据库：

| 数据集参数 | 默认表/集合名 | 用途 |
| :--- | :--- | :--- |
| `store` | `stores` | 门店档案 |
| `income` | `income_details` | 收入明细 |
| `voucher` | `voucher_sales` | 团购券售卖与核销 |
| `feedback` | `feedbacks` | 门店评价 |
| `ros` | `store_ros` | 门店 ROS 评分 |
| `profit` | `profit_details` | 利润构成明细 |
| `project` | `projects` | 商品项目 |

### 输出与数据库目标参数（适用于 `sync` 与 `db`）

| 参数 | 环境变量 | 默认值 / 说明 |
| :--- | :--- | :--- |
| `--output <csv\|db>` | `AGENT_MEITUAN_OUTPUT` | `sync` 输出目标：未传 `--backend`/`--dsn` 时默认 `csv`；显式指定或传入数据库参数时为 `db` |
| `--csv-dir <DIR>` | `AGENT_MEITUAN_CSV_DIR` | 默认 CSV 输出目录（默认 `./downloads`） |
| `--backend <BACKEND>` | `AGENT_MEITUAN_BACKEND` | `db` 子命令默认 `sqlite`；`sync` 传入此参数后自动切换为入库模式（支持 `sqlite`/`postgres`/`mysql`/`clickhouse`/`mongodb`） |
| `--db-mode <MODE>` | `AGENT_MEITUAN_DB_MODE` | `per-account`（默认，一账号一库）或 `shared`（多账号同库按 `account_profile` 隔离） |
| `--dsn <DSN>` | `AGENT_MEITUAN_DSN` | 连接串或 SQLite 文件路径（Postgres/MySQL 必填） |
| `--database <NAME>` | `AGENT_MEITUAN_DATABASE` | 覆盖 ClickHouse / MongoDB 或 Postgres/MySQL 的目标库名 |
| `--table-prefix <PREFIX>` | `AGENT_MEITUAN_TABLE_PREFIX` | 默认表名前缀（如 `mt_` → `mt_stores`） |
| `--table-map <dataset=table>` | `AGENT_MEITUAN_TABLE_MAP` | 自定义表映射，支持重复传入或逗号分隔 |

### `schema` 子命令（查看 / 预览 / 校验抓取配置，均支持 `--json`）

* `agent-meituan schema list [--channel kaidianbao|waimai] [--manifest <FILE>]`（别名 `ls`）：列出全部采集类型的业务渠道、取数模式、签名位置、解析表名（字段数）与中文说明。
* `agent-meituan schema show <DATASET> [--backend sqlite|postgres|mysql|clickhouse] [--var KEY=VALUE] [--render] [--raw]`（别名 `get` / `inspect` / `info`）：
  * 查看指定抓取类型的完整请求参数、所需运行时 `--var` 变量、解析字段结构与中文备注；
  * 传 `--render` 可使用当前激活账号的 Cookie 与 `--var` 参数预渲染真实 URL / 请求头 / 请求体（不发起网络请求）；
  * 传 `--backend` 可预览对应数据库包含表与列中文备注的完整建表 DDL。
* `agent-meituan schema help [DATASET] [--channel kaidianbao|waimai] [--backend sqlite|postgres|mysql|clickhouse]`（别名 `doc`，也支持直接执行 `agent-meituan sync <DATASET> --help`）：
  * 查看任意单个 JSON 采集类型的使用帮助、必填/可选 `--var` 参数说明、Cookie 依赖、可执行命令示例、解析字段列表与默认导出文件；省略 `[DATASET]` 时列出全部类型的命令速查索引。
* `agent-meituan schema validate [--manifest <FILE>]`（别名 `check`）：校验 `resources/schemas/` 与自定义 Manifest 的 JSON 结构、占位符语法、渠道与备注完整性以及多方言 DDL。

### `db` 子命令

* `agent-meituan db init [--manifest <FILE>] [目标参数]`：连接目标库并自动创建全部缺失表/集合与索引（传 `--manifest` 时一并初始化其中的自定义 `schemas` 表）。
* `agent-meituan db status [--no-auto-create] [目标参数]`：查看各表的全库总行数与当前 `profile` 行数。
* `agent-meituan db schema [--manifest <FILE>] [--builtin-json] [目标参数]`：不连库直接打印目标后端的建表 DDL（或 MongoDB 集合/索引创建命令；传 `--manifest` 时追加自定义 `schemas` 的 DDL；传 `--builtin-json` 时导出全部内置数据集的完整声明式 JSON 模板，含 `vars`、`schemas` 与请求配置 `targets`）。
* `agent-meituan db query [--sql <SQL> | --dataset <DATASET> --limit <N>] [--out-format json|csv] [--no-auto-create] [目标参数]`：执行只读查询（仅允许单条 `SELECT` / `WITH` / `EXPLAIN` / `PRAGMA` / `SHOW`；MongoDB 使用 `--dataset` + `--limit`）。

### `sync` 命令

```bash
agent-meituan sync [DATASET] [OPTIONS]
```

| 参数 | 说明 |
| :--- | :--- |
| `[DATASET]` | 目标资源配置名称（如经营宝 `store` / `store_detail` / `store_status` / `project` / `project_stores` / `feedback` / `dianping_feedback` / `feedback_summary` / `voucher` / `ros` / `profit` / `income` / `operation_report` / `message` / `flow_core` / `special_groupon_flow`，外卖 `waimai_report_risk` / `waimai_store` / `waimai_feedback` / `waimai_order` / `waimai_finance`；使用 `--manifest`、`--datasets` 或 `--channel` 时省略） |
| `--datasets <LIST>` | 逗号分隔或重复传入，一次定向同步多个内置数据集或清单中的自定义 `schemas` 名称（如 `--datasets store,waimai_orders`） |
| `--channel <CHANNEL>` | 按渠道筛选目标：`kaidianbao`（经营宝）或 `waimai`（外卖） |
| `--manifest <FILE>` | 声明式 JSON 配置文件（支持环境变量 `AGENT_MEITUAN_MANIFEST`）：统一管理 `vars`、内置/自定义 `schemas` 与请求 `targets`（URL、请求头、分页、下载与导出轮询） |
| `--var <KEY=VALUE>` | 模板变量覆盖（可重复传入；优先级高于 manifest 全局与 target 内 `vars`） |
| `--list-path <PATH>` | 指定响应 JSON 中的记录数组点分路径（如 `data.list`，支持字符串化 JSON 解包） |
| `--url <URL>` | 通过已登录会话 Cookie 拉取数据的上游接口（支持 `{{placeholder}}`） |
| `--input <PATH>` | 从本地 JSON / CSV 文件或 `-`（stdin）导入（路径也支持 `{{placeholder}}`） |
| `--format <auto\|json\|csv>` | 输入格式，默认 `auto`（根据扩展名或内容自动识别 JSON 与 CSV） |
| `--table <NAME>` | 覆盖本次同步的目标表/集合名（支持 `{{placeholder}}`） |
| `--save-file <PATH>` | 将下载的原始文件字节保存到本地（支持目录或文件名模板 `{{today}}`、`{{filename}}`） |
| `--download-only` | 仅下载保存文件，不进行文本解析与写库（适合 `.xlsx` / `.zip` 等二进制导出文件） |
| `--output <csv\|db>` | 输出模式：默认 `csv`（自动保存到 `--csv-dir`），传入 `--backend`/`--dsn` 时自动切换 `db` |
| `--csv-dir <DIR>` | 默认 CSV 输出目录（默认 `./downloads`） |
| `--first-page` | 仅拉取分页接口第 1 页（快速测试模式，等价 `--max-pages 1`） |
| `--max-pages <N>` | 覆盖分页最大页数；传 `0` 表示自动持续翻页直到全量拉取完毕 |
| `--page-size <N>` | 覆盖每页条数 |
| `--no-auto-create` | 禁止写入前自动建表 |
| `-X` / `-H` / `--h5guard-js` / `--signer-url` / `--mtgsig-placement` / `-d` / `--data-file` / `--retries` / `--allow-expired` | 与 `request` 相同的上游 HTTP 请求参数（`url` / `headers` / `data` 均支持模板渲染） |

#### JSON 声明式抓取配置（动态参数占位符、内置/自定义表结构、下载与异步导出）

**全部 21 个内置采集目标（经营宝 + 外卖）与扩展自定义表已统一为同一套声明式 JSON 配置**，按类型拆分存放在根目录资源文件夹 [`resources/schemas/`](resources/schemas/)，且每个 `.json` 文件均显式声明了 `"channel"` / `"channel_label"`（`"kaidianbao"` / `"经营宝"` 或 `"waimai"` / `"外卖"`）：
* **经营宝（`channel: "kaidianbao"`）**：`store`、`store_detail`、`store_status`、`project`、`project_stores`、`feedback`、`dianping_feedback`、`feedback_summary`、`voucher`、`ros`、`profit`、`income`、`operation_report`、`message`、`flow_core`、`special_groupon_flow`；
* **外卖（`channel: "waimai"`）**：`waimai_report_risk`、`waimai_store`、`waimai_feedback`、`waimai_order`、`waimai_finance`。

程序运行时默认优先读取根目录 `resources/schemas/`（也可用环境变量 `AGENT_MEITUAN_RESOURCES_DIR` 指定），找不到外部目录时自动回退到编译内嵌副本。可通过以下命令合并导出或直接编辑对应类型的 `.json` 文件：

```bash
# 1. 导出内置完整配置（含 vars + schemas + targets），填入真实请求地址与 fetch_mode
agent-meituan db schema --builtin-json > manifest.json

# 2. 绑定全局默认清单（之后可直接执行 sync 或 sync --datasets store,income）
export AGENT_MEITUAN_MANIFEST=./manifest.json
agent-meituan sync

# 3. 也可以不写文件，直接用内置模板 + --var 传入对应 URL（支持嵌套占位符）
agent-meituan sync store --var "store_url=https://ecom.meituan.com/api/stores?date={{today}}"
```

同时支持**接口直取（`api`）**、**直接下载文件（`download`）**与**异步触发导出任务→轮询→下载（`export`）**三种取数模式：

```mermaid
flowchart LR
    M["manifest.json (vars / schemas / targets)"] --> CTX["TemplateContext 渲染参数 ({{today}} / {{page}} / --var)"]
    CTX --> MODE{"fetch_mode"}
    MODE -- "api (默认)" --> API["接口直取 + 分页 (page / cursor)"]
    MODE -- "download" --> DL["直接下载文件 (Content-Disposition -> {{filename}})"]
    MODE -- "export" --> TR["POST 触发导出 -> 轮询 status -> 解析 downloadUrl -> 下载"]
    DL --> SAVE["save_to / --save-file 原样落盘"]
    TR --> SAVE
    SAVE -- "download_only: true" --> DONE["仅保留本地文件 (支持二进制 .xlsx/.zip)"]
    API --> EXTRACT["list_path 提取数组 / 解包字符串化 JSON"]
    SAVE -- "download_only: false" --> EXTRACT
    EXTRACT --> PARSE["内置/自定义 JSON 列映射与清洗 (extract_number / scale / split / map)"]
    PARSE --> DDL["auto_create 建表 (5 种数据库后端)"]
    DDL --> UPSERT["幂等 Upsert 入库 (record_key + account_profile)"]
```

##### 1. 支持的 `{{...}}` 占位符语义

| 占位符 | 语义与示例 |
| :--- | :--- |
| `{{today}}` / `{{yesterday}}` / `{{days_ago:N}}` / `{{month_start}}` | 本地日期 `YYYY-MM-DD`（如 `{{days_ago:7}}` 表示 7 天前） |
| `{{today_compact}}` / `{{yesterday_compact}}` / `{{days_ago_compact:N}}` | 紧凑日期 `YYYYMMDD`（如外卖下载接口与文件名前缀常用的 `20261208`） |
| `{{now_ts}}` / `{{now_ms}}` / `{{now_iso}}` / `{{trace_id}}` | UTC 秒/毫秒时间戳、RFC3339 时间字符串、`-毫秒时间戳` 链路 ID |
| `{{profile}}` | 当前账号 Profile 名称（如 `shop-a`） |
| `{{cookie:NAME}}` | 从已导入的会话中读取指定有效 Cookie 值（如 `{{cookie:token}}`、`{{cookie:bsid}}`、`{{cookie:device_uuid}}`） |
| `{{page}}` / `{{page_size}}` / `{{offset}}` / `{{cursor}}` | 分页动态变量（`offset = (page - 1) * page_size`） |
| `{{task_id}}` / `{{expected_filename}}` / `{{filename}}` / `{{row_index}}` | 导出任务 ID、预生成接口返回文件名、下载响应文件名、行索引 |
| `{{env:VAR_NAME}}` | 读取环境变量 `VAR_NAME` |
| `{{name\|fallback}}` | 若 `name` 未定义则使用默认值 `fallback`（支持内部嵌套占位符） |
| `{{custom_key}}` | 自定义变量：按 `manifest.vars` < `target.vars` < `--var key=value` 顺序覆盖 |

##### 2. `schemas` 自定义表结构与字段解析规则

每张自定义表支持以下配置：
* `table`：目标表/集合名（默认等于 schema key）。
* `key_fields`：用于生成幂等去重 `record_key`（格式 `{profile}:{key...}`）的字段名列表；留空时自动尝试常用主键字段。
* `list_path`：支持点分路径、字符串化 JSON 解包，以及嵌套数组通配拍平（如 `data.*.pois.*` 会把父层 `cityId`/`cityName` 标量自动合并到每条子项中）。
* `columns`：列定义数组，支持：
  * `name`、`type`（`string` / `text` / `int` / `float` / `bool`）、`nullable`、`default`（支持 `{{today}}` 等占位符）
  * `source` / `sources`：JSON 点分路径或备选路径数组（如 `"meta.amountText"`、`"items.0.id"`）
  * 清洗管道（按顺序执行）：`strip_prefix` → `strip_suffix` → `split_delimiter` + `split_index` → `extract_number`（从 `"¥1580分"` 中提取数字 `1580`）→ `map`（枚举值映射字典，如 `{"1": "completed"}`）→ `scale`（数值缩放，如 `0.01` 将分转元）

##### 3. `pagination` 分页、`fetch_mode` 与导出历史文件名/时间匹配规则

* `pagination`：`mode`（`page` | `cursor`）、`start_page`（默认 `1`）、`page_size`（默认 `50`）、`max_pages`（默认 `20`，`0` 表示全量直至拉完）、`initial_cursor`、`has_more_path`、`stop_when_true_path`、`total_path`、`next_cursor_path`。可用 CLI `--first-page` / `--max-pages` / `--page-size` 运行时覆盖。
* 直接下载文件（`fetch_mode: "download"`）：支持 `save_to`（如 `"downloads/{{today}}_{{filename}}"`）与 `download_only: true`（仅保存不入库）；若未传 `download_only`，将自动检测 HTML 误跳转页并识别 CSV / JSON 解析入库。
* 异步导出流程（`fetch_mode: "export"` + `export` 对象）：
  * **触发阶段**：`trigger_url` / `trigger_method`（默认 `POST`）/ `trigger_headers` / `trigger_data`；可提取 `task_id_path`（写入 `{{task_id}}`）及**预生成接口直接返回的文件名** `trigger_filename_path`（写入 `{{expected_filename}}`）。
  * **轮询列表与匹配规则**（均为 JSON 声明式配置）：
    * `poll_url` / `poll_method` / `poll_headers` / `poll_data` / `poll_list_path`（例如 `"data.list"` 或 `"data.reports"`）
    * 字段精确匹配：`match_field` + `match_value`（如 `"taskId"` == `"{{task_id}}"`），匹配成功后可用 `file_id_path`（如 `"id"`）锁定上游记录 ID。
    * 文件名规则匹配：`match_filename_exact`（若配置了 `trigger_filename_path` 默认自动精确匹配 `{{expected_filename}}`）、`match_filename_prefix`（如 `"门店_全部门店_{{days_ago_compact:7}}_{{today_compact}}_{{login_username}}_"`）、`match_filename_contains`、`match_filename_glob`（支持 `*` / `?` 通配符）及 `filename_path`（默认依次读取 `name` / `fileName` / `filename`）。
    * 时间窗口与选新规则：`time_path`（如 `"operTime"`，支持 `YYYY-MM-DD HH:MM:SS`、ISO8601、秒/毫秒时间戳）配合 `match_after_trigger: true`（按触发时间过滤掉历史旧文件，允许 `time_skew_secs` 默认 60 秒偏差）、`min_time` 及 `match_pick: "latest"`（取最新一条）。
  * **完成与下载**：`status_path`、`ready_values`、`failed_values`、`download_url_path`、`download_headers`；下载阶段支持外链签名地址（自动跳过不匹配 Cookie 的 CDN 域名校验）。

##### 完整扩展配置示例

`custom-sync.json`：

```json
{
  "vars": {
    "shop_id": "10001",
    "page_size": "50"
  },
  "schemas": {
    "waimai_orders": {
      "table": "waimai_orders",
      "key_fields": ["order_id"],
      "columns": [
        { "name": "order_id", "type": "string", "source": "orderId", "nullable": false },
        { "name": "amount_yuan", "type": "float", "source": "fee.rawFen", "extract_number": true, "scale": 0.01 },
        { "name": "status_label", "type": "string", "source": "status", "map": { "1": "completed", "2": "refunded" } },
        { "name": "sync_date", "type": "string", "default": "{{today}}" }
      ]
    }
  },
  "targets": [
    {
      "schema": "waimai_orders",
      "url": "https://ecom.meituan.com/api/orders?shopId={{shop_id}}&start={{days_ago:7}}&end={{today}}&page={{page}}&size={{page_size}}",
      "list_path": "data.list",
      "pagination": {
        "mode": "page",
        "start_page": 1,
        "page_size": 50,
        "max_pages": 10,
        "has_more_path": "data.hasMore",
        "total_path": "data.total"
      }
    }
  ]
}
```

```bash
# 1. 预览自定义 schema 的 Postgres DDL
agent-meituan db schema --backend postgres --manifest custom-sync.json

# 2. 用 --var 覆盖门店 ID，自动建表、分页抓取、清洗字段并入库
agent-meituan --profile shop-a sync --manifest custom-sync.json --var shop_id=7788

# 3. 查询扩展表数据
agent-meituan --profile shop-a db query --sql "SELECT order_id, amount_yuan, status_label, sync_date FROM waimai_orders"
```

#### `--manifest` 基础清单与 `--datasets` 聚合 JSON 示例

`sync-manifest.json` 示例：

```json
{
  "targets": [
    { "dataset": "store", "url": "https://ecom.meituan.com/api/stores", "table": "custom_stores" },
    { "dataset": "ros", "input": "ros.csv", "format": "csv" },
    { "dataset": "income", "input": "income.json" }
  ]
}
```

```bash
# 按清单只定向同步 store 与 ros
agent-meituan sync --manifest sync-manifest.json --datasets store,ros

# 或从聚合 JSON 对象按需提取多个数据集入库
agent-meituan sync --datasets income,project --input bundle.json
```

### 多账号与多数据库示例

```mermaid
flowchart LR
    A["Profile: shop-a"]
    B["Profile: shop-b"]

    subgraph M1["per-account 模式 (默认: 一账号一库)"]
        DB1["shop-a.db / agent_meituan_shop_a"]
        DB2["shop-b.db / agent_meituan_shop_b"]
    end

    subgraph M2["shared 模式 (多账号共用单库)"]
        DB3["shared.db / agent_meituan (按 account_profile 与 record_key 隔离)"]
    end

    A -- "--db-mode per-account" --> DB1
    B -- "--db-mode per-account" --> DB2
    A -- "--db-mode shared" --> DB3
    B -- "--db-mode shared" --> DB3
```

```bash
# 1. 默认 SQLite（WAL 模式 + 单事务批量写入）
agent-meituan --profile shop-a db init
agent-meituan --profile shop-a sync store --input ./stores.csv
agent-meituan --profile shop-b sync store --input ./stores.json --db-mode shared
agent-meituan --profile shop-b db status --db-mode shared
agent-meituan --profile shop-b db query --sql "SELECT poi_id, store_name FROM stores" --db-mode shared

# 2. PostgreSQL（自动执行 CREATE TABLE IF NOT EXISTS）
agent-meituan --profile shop-a sync store --input ./stores.json --backend postgres --dsn "postgres://user:pass@127.0.0.1:5432/meituan"

# 3. MySQL / MariaDB
agent-meituan --profile shop-a sync voucher --input ./vouchers.json --backend mysql --dsn "mysql://user:pass@127.0.0.1:3306/meituan"

# 4. ClickHouse（HTTP 接口 + ReplacingMergeTree 自动去重）
agent-meituan --profile shop-a sync feedback --input ./feedback.json --backend clickhouse --dsn "http://127.0.0.1:8123" --db-mode shared

# 5. MongoDB（自动创建集合与 record_key 唯一索引并幂等 Upsert）
agent-meituan --profile shop-a sync ros --input ./ros.json --backend mongodb --dsn "mongodb://127.0.0.1:27017" --db-mode per-account
```

---

## 失败告警与消息通知（企业微信 / 钉钉 / 飞书 / Webhook）

当抓取报错（HTTP 异常、HTML 风控/登录页、导出超时、解析或入库失败）、登录态失效（退出码 `2`）或 Cookie 临期预警（退出码 `3`）时，可通过**全局命令行参数/环境变量**或在 **`manifest.json` 的 `notifications` 段**自动推送通知：

### 全局通知参数（适用于所有子命令）

| 参数 | 环境变量 | 说明 |
| :--- | :--- | :--- |
| `--notify-webhook <URL>` | `AGENT_MEITUAN_NOTIFY_WEBHOOK` | Webhook 地址，可重复或逗号分隔传入多个渠道 |
| `--notify-channel <CHANNEL>` | `AGENT_MEITUAN_NOTIFY_CHANNEL` | `auto`（默认，按 URL 自动识别企微/钉钉/飞书）、`wecom`、`dingtalk`、`feishu`、`webhook` |
| `--notify-secret <SECRET>` | `AGENT_MEITUAN_NOTIFY_SECRET` | 钉钉 / 飞书机器人加签密钥（自动计算 HMAC-SHA256 签名） |
| `--notify-on <MODE>` | `AGENT_MEITUAN_NOTIFY_ON` | 触发时机：`failure`（默认，含失败 `1` 与失效 `2`）、`session`（`2`/`3`）、`success`、`all` |
| `--notify-at <LIST>` | `AGENT_MEITUAN_NOTIFY_AT` | 可选 `@` 手机号列表或 `@all`（企微/钉钉生效） |

### 在 `manifest.json` 中配置多渠道通知

```json
{
  "notifications": [
    {
      "channel": "wecom",
      "webhook_url": "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key={{env:WECOM_KEY}}",
      "events": ["failure", "session_expired"],
      "mentioned_mobiles": ["@all"]
    },
    {
      "channel": "dingtalk",
      "webhook_url": "https://oapi.dingtalk.com/robot/send?access_token={{env:DD_TOKEN}}",
      "secret": "{{env:DD_SECRET}}",
      "events": ["failure", "session_expired", "session_expiring"],
      "title_prefix": "[美团数据巡检]"
    }
  ]
}
```

```bash
# cron 巡检登录态：临期(3)或失效(2)时自动推送企业微信告警
agent-meituan --notify-webhook "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=..." \
  --notify-on session auth check --warn-before 24
```

---

## 退出码规范（适用于 Linux `cron` 与脚本监控）

| 命令 | 退出码 | 含义 |
| :--- | :--- | :--- |
| 任意命令 | `0` | 执行成功 |
| 任意命令 | `1` | 参数错误、I/O 失败、网络错误或普通 HTTP 错误（`request --fail`） |
| `auth status` | `2` | 会话不存在（启用 `--verify` 或 `--warn-before` 时）、关键 Cookie 已过期，或 `--verify` 未通过 |
| `auth check` | `2` | 会话不存在、本地校验失效或在线校验未通过 |
| `auth status` / `auth check` | `3` | 当前会话有效，但关键 Cookie 剩余有效期低于 `--warn-before` 阈值（提前预警） |
| `request --fail` | `2` | 服务端返回 `401`/`403` 或重定向至登录页（`session_expired: true`） |
| `sync` | `2` | 使用 `--url` 拉取数据时检测到会话失效或被重定向至登录页 |

Linux `cron` 巡检示例（每天检查一次，若将在 24 小时内过期或已失效则触发告警）：

```bash
agent-meituan --notify-webhook "$WECOM_WEBHOOK" --notify-on session \
  auth check --warn-before 24 --json > /tmp/mt-status.json
```

---

## 后台采集流水线与 REST API（`serve`）

`serve` 独立运行，供 Skill、CLI 客户端和 HTTP 集成使用：
- 后台多账号采集、预生成导出定时查询、单账号完成即分析（`jobs`）
- 会话检查与导入（`profiles`）
- **JSON Manifest 配置生成器** 与在线样本文本解析预览（`preview-parse`）
- 同步 / 异步导出轮询触发与下载文件管理（`sync` / `downloads`）
- 只读数据库查询与建表 DDL 预览（`db/query` / `db/schema`）
- 企业微信 / 钉钉 / 飞书 / Webhook 告警连通性测试（`notify/test`）

```bash
agent-meituan serve \
  --listen 127.0.0.1:8787 \
  --token "your-secret-token" \
  --manifest ./manifest.json \
  --download-dir ./downloads
```

详细接口字段、错误码与 Python / cURL 对接示例见：
- [REST API 对接文档 (docs/API.md)](docs/API.md)
- [OpenAPI 3.0.3 规范 (docs/openapi.yaml)](docs/openapi.yaml)

启动服务后，将以下内容保存为 `plan.json`（替换为实际账号）：

```json
{
  "profiles": ["账号A", "账号B"],
  "sync": {
    "datasets": ["store", "voucher", "profit", "income"],
    "channel": "kaidianbao",
    "vars": {
      "begin_time": "{{yesterday_start_ts}}",
      "end_time": "{{yesterday_end_ts}}",
      "report_date": "{{yesterday}}"
    }
  },
  "analyze": true,
  "poll_interval_ms": 10000,
  "export_timeout_secs": 1800
}
```

```powershell
$env:AGENT_MEITUAN_API_TOKEN = '<与 serve 相同的 Token>'
agent-meituan jobs submit --plan ./plan.json
agent-meituan jobs list
agent-meituan jobs status <返回的ID>
# 中断或超时后继续查询已有导出，不重新预生成：
agent-meituan jobs resume <返回的ID>
```

提交立即返回。导出等待不阻塞其他目标和下一个账号采集；各账号数据齐备后立即生成独立概览。文件保存在 `downloads/.jobs/<ID>/accounts/<PROFILE>/`，避免账号混算和同日覆盖。业务日期模板在提交时固定，服务重启后需显式恢复。提交结果未知或限流时明确失败，不自动取日期不匹配的历史报表。

自动概览默认不做品牌筛选；提供 `store_scope` 名单后按品牌与经营范围筛选并列出审计清单。仅 XLSX 的任务保存原文件，由 AI 的表格工具继续分析。

---

## AI Agent / MCP 原生接入（`mcp` + `SKILL.md`）

项目内置 **stdio JSON-RPC 2.0 MCP Server**（`agent-meituan mcp`）和带 Bearer 鉴权的 **Streamable HTTP MCP**（`agent-meituan serve` 的 `POST /mcp`），并提供工作区操作技能 [meituan-ops SKILL.md](.agents/skills/meituan-ops/SKILL.md)。本地 AI 客户端可通过 stdio 使用；要求远程 MCP 的工具（包括豆包应用插件）需将服务部署到公网 HTTPS 地址。

### 豆包 Skill 直接调用 CLI

豆包的 Skill 也可以通过本机命令行使用本项目，无需 MCP。推荐直接分发单个发布包（见上文「0. 一键安装」）：`scripts\package-release.ps1` 产出的 zip 里既有 CLI 二进制也有 `SKILL.md`，接收方双击 `install.cmd` 即完成两者安装，并自动注册到所有检测到的客户端。

由于 `SKILL.md` 位于 zip 根目录，同一个包也能在豆包客户端按「导入 Skill」直接上传，无需再单独打一个技能包。确实只需要技能文件时，用 `scripts\package-release.ps1 -SkillOnly` 生成 `artifacts\meituan-ops-skill.zip`（旧的 `package-doubao-skill.ps1` 已改为转发到该命令）。该路径要求豆包运行环境具有本地命令执行能力，并能找到 `agent-meituan.exe`；普通云端对话不能直接操作用户电脑上的 CLI。Skill 会依次检查登录、发现数据集、同步和只读查询。MCP 是另一种接入选择。

### 暴露的 MCP 工具

| 工具 | 只读 | 说明 |
| :--- | :--- | :--- |
| `auth_list` / `auth_check` | 是 | 查看已保存账号列表，检查本地有效期与在线登录态（失效时提示人工重登） |
| `schema_list` / `schema_help` | 是 | 自发现经营宝（`kaidianbao`）与外卖（`waimai`）共 21 类抓取配置、必填变量与字段中文说明 |
| `sync_dataset` | 否 | 抓取单个数据集，支持自动 `mtgsig` 加签并默认保存 CSV（可选 `output="db"` 入库） |
| `sync_store_batch` | 否 | 高阶批量工具：先拉门店列表过滤 `-1`，再遍历 `poi_id` 批量抓单店详情/状态等（默认写 CSV） |
| `data_files` / `data_summary` / `data_query` / `data_report` | 是 | **无需建库**直接针对 `./downloads` 下 CSV/JSON 做文件扫描、指标汇总、跨表 SQL `JOIN` 与一键报表 |
| `db_status` / `db_query` | 是 | 当显式使用数据库存储时，查看库表行数与执行只读 `SELECT` / `WITH` 分析 |

### MCP 客户端配置示例（`mcp_config.json`）

```json
{
  "mcpServers": {
    "agent-meituan": {
      "command": "agent-meituan",
      "args": [
        "mcp",
        "--signer-url",
        "http://127.0.0.1:18088"
      ]
    }
  }
}
```

> 单进程零外部服务运行：使用官方发布包（内置加签模块）即可，无需再传任何签名参数。

远程 MCP 例子：在服务器运行 `agent-meituan serve --listen 127.0.0.1:8787 --token <SECRET>`，由 HTTPS 反向代理把 `/mcp` 暴露给已授权客户端。客户端需要发送 `Authorization: Bearer <SECRET>`。豆包应用插件要求公网 HTTPS MCP，不能使用本地 `stdio` 或 `127.0.0.1`；参见[豆包的打包说明](https://open.doubao.com/apps-plugin/docs/release/package-and-submit)。

这里提供的是通用 MCP 服务；若要作为豆包**商店应用插件**发布，还需按其规范准备插件清单、权限、实体输出和界面。本地 Skill + CLI 路径不需要这些远程插件产物。

## 开源协议

本项目采用**双许可（Dual Licensing）**结构，先看这张表就够：

| 范围 | 内容 | 协议 |
| :--- | :--- | :--- |
| 开源部分 | `apps/cli`、`apps/desktop`、`crates/meituan-session`、`crates/meituan-login`、`crates/meituan-client`、`crates/meituan-signature`、`crates/meituan-storage`、`resources/`、`scripts/`、`docs/` | **MIT**（[LICENSE](LICENSE)） |
| 加签模块 | `crates/meituan-signer`（已 `.gitignore`，不随仓库/源码包分发） | **商业授权**（[LICENSE-COMMERCIAL.md](LICENSE-COMMERCIAL.md)） |
| 第三方组件 | tokio / serde / sqlx / Tauri / WebView2 / QuickJS 等 | 各自许可（[NOTICE](NOTICE)） |

**MIT 部分你可以**：商用、修改、再分发、私有部署，只要保留版权与许可声明。

**加签模块你不能**：复制、逆向、转售、公开传播，或内置进他人产品。它按授权主体计费（发布包授权 / 源码授权两种），同一主体内的多台电脑、多账号可自行使用。未授权或缺失该模块时，工具会直接报错拦截，不会发送未签名请求。

**合规与免责**

- 本工具只使用操作人员自行登录产生的会话，不绕过登录、短信验证码或滑块验证。
- 与美团（Meituan）、大众点评、豆包及其关联公司**无任何隶属、代理或背书关系**，属第三方独立工具；相关名称仅用于客观描述可对接的服务。
- 抓取到的数据归你自己的账号所有，请按《个人信息保护法》《数据安全法》等要求存储与使用；使用前请确认你对目标账号与数据拥有合法访问权限。

授权咨询：请在仓库 Issues 留言，或联系你的对接人

**参与与安全**

- 想改代码？先看 [CONTRIBUTING.md](CONTRIBUTING.md)：开发环境、命令、提交规范、不接受的改动一页说清。
- 发现漏洞？请按 [SECURITY.md](SECURITY.md) 私密披露，不要开公开 Issue。
- 仓库地址：<https://github.com/tangyu-dch/agent-meituan>

---

## 开发与测试

```bash
# 首次运行工作区测试前准备 Tauri sidecar
cd apps/desktop && npm ci && npm run sidecar && cd ../..

# 运行全部单元测试与本地 Mock CDP / Mock HTTP / SQLite 端到端测试
cargo test --workspace

# 单独验证 Linux 无头裁剪模式（指定独立 target-dir，避免覆盖桌面端完整版二进制）
cargo test -p meituan-cli --no-default-features --target-dir target/headless --test e2e_cli_flow

# 代码静态检查
cargo clippy --workspace --all-targets -- -D warnings
```



### 分析范围与资源限制

后台同时最多分析 2 个账号，与下一账号采集并行。单个 CSV/JSON 输入默认上限 64 MiB，可用环境变量 `AGENT_MEITUAN_MAX_ANALYSIS_BYTES` 指定字节数；文件解析和 SQL 仍会使用额外内存。下载 API 流式发送文件，避免为整个下载分配内存。

报表支持 `--input store_scope=./scope.csv`（同时显式列出所需业务表）。名单列为 `poi_id,store_name,brand_name,include_report`：完整门店名、品牌名、是否纳入；提供品牌时名称须包含品牌，`false`/`0` 排除。后台 JSON 计划可带同名数组，每行额外带 `profile`，必须覆盖所选账号。报告 JSON 和 Markdown 列出纳入/排除门店及无法按门店筛选而排除的表。未提供品牌字段时仅按人工名单筛选。

`cache clean` 跳过 `.jobs`，任务历史由独立命令管理（需要运行 `serve`）：

```powershell
agent-meituan jobs prune --older-than-days 30       # 预览
agent-meituan jobs prune --older-than-days 30 --yes # 删除过期的已完成/已取消任务
```

失败、中断和运行中任务不会清理。此命令手动执行，不会自动按期删除。
