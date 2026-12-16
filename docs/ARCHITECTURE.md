# 架构说明

agent-meituan 以 CLI、可复用 Rust crates 和 AI Skill 作为唯一业务入口，不包含桌面应用。

## 目录结构

```text
apps/
  cli/                  agent-meituan CLI、REST 服务、MCP stdio/HTTP
crates/
  meituan-session/      多账号会话模型、Profile 与存储
  meituan-login/        系统 Edge/Chrome 人工登录与本地 CDP 会话采集
  meituan-client/       HTTP 请求、会话检查、远程服务接入
  meituan-signature/    可选加签能力封装
  meituan-storage/      CSV 与多数据库存储、只读查询
.agents/skills/         Skill 业务工作流与 AI 客户端调度规范
resources/schemas/      数据集请求模板、变量与字段映射
```

## 业务流程

```mermaid
flowchart LR
  User[操作人员] --> Skill[AI 客户端 Skill]
  Skill --> CLI[agent-meituan CLI]
  Skill --> MCP[本地 MCP / REST]
  CLI --> Login[系统 Edge/Chrome 人工登录]
  Login --> Session[本地 Profile 会话]
  CLI --> Client[数据集请求与文件下载]
  MCP --> Client
  Client --> Store[CSV / SQLite / PostgreSQL / MySQL / ClickHouse / MongoDB]
  Skill --> Analyze[文件分析与报表]
  Store --> Analyze
```

- Skill 将用户目标拆成会话检查、参数发现、采集、文件核验、分析和报表步骤，并调用本机 CLI/MCP。
- 登录只通过可见系统 Edge/Chrome 窗口进行。用户本人完成账号验证、短信验证码、人机校验和选店；CLI 从本机浏览器 CDP 会话保存登录状态。
- 数据采集和分析优先使用已实现的 Rust CLI/API。批量、多账号和异步导出走 jobs 队列，支持进度查询与恢复。
- 写操作必须经过预览与逐项人工确认。登录或验证失败时暂停流程，不尝试自动通过验证码或重放身份信息。
- CLI 的 REST/MCP 服务可独立运行，不由桌面应用启动或管理。

## 开发

```bash
cargo build --release -p meituan-cli
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Windows 登录依赖本机 Edge 或 Chrome；Linux 无头构建可用 `--no-default-features` 裁剪登录能力。
