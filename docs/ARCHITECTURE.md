# 项目架构

参考 [agent-wechat 的架构](https://thisnick.github.io/agent-wechat/how-it-works/architecture/)：桌面端、命令行和 AI 客户端通过同一个业务服务访问账号和数据。这个仓库按“应用入口 / 可复用库 / 数据定义”组织目录。

```text
apps/
  cli/                 agent-meituan：CLI、REST、MCP stdio、MCP HTTP
  desktop/             Tauri 桌面客户端
    src/               React GUI
    src-tauri/         Tauri Rust 命令和 CLI sidecar 生命周期
crates/
  meituan-session/     会话与 Profile 存储
  meituan-login/       WebView2 / 浏览器人工登录
  meituan-client/      上游 HTTP 请求、会话校验、通知
  meituan-signature/   加签能力封装（实现为商业授权私有模块）
  meituan-storage/     Schema、数据清洗、多数据库存储
resources/schemas/     内置数据集与字段定义
docs/                  API、架构和部署文档
```

```mermaid
flowchart LR
  Desktop[Tauri + React] -->|本地 Bearer REST| Server[agent-meituan serve]
  LocalAI[本地 AI] -->|stdio MCP| MCP[agent-meituan mcp]
  RemoteAI[远程 AI / 豆包] -->|HTTPS MCP| Server
  CLI[CLI 命令] --> Core[业务命令]
  Server --> Core
  MCP --> Core
  Core --> Session[会话库]
  Core --> Login[人工登录]
  Core --> Client[HTTP 客户端与签名]
  Core --> Storage[数据存储]
```

## 约束

- `apps/desktop` 不读取或写入 Cookie 文件。账号与采集由 `agent-meituan` 处理。登录时它启动 CLI 的人工 WebView2 登录窗口。
- Tauri 只启动绑定 `127.0.0.1` 的本地 `serve` sidecar，并为本次运行生成随机 Bearer Token。Tauri 关闭时终止 sidecar。
- 本地 AI 使用 `mcp` stdio。`serve` 的 `POST /mcp` 复用同一组工具定义；公网接入应由 HTTPS 反向代理负责 TLS 与访问控制。
- `crates/` 不依赖 Tauri、React 或 MCP 客户端。Windows 登录实现位于 `meituan-login`，无头构建可裁剪。
- `session.json` 和 `downloads/` 是用户数据，不属于源码，清理构建产物时不得删除。

## 构建

```powershell
cd apps/desktop
npm ci
npm run tauri:dev
npm run tauri:build
```

`scripts/prepare-sidecar.mjs` 在独立的 `target/desktop-sidecar` 构建 CLI，再复制为 Tauri 的外部二进制。这样构建时不会覆盖正在运行的 CLI。
