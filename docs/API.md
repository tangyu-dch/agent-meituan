# `agent-meituan` REST API 与 MCP 对接文档

本文档描述 `agent-meituan serve` 提供的 **HTTP/1.1 JSON REST API** 与 **MCP HTTP 接口**，供 Skill、CLI 后台任务客户端和 HTTP 集成使用。Tauri 只保留登录入口。

> [!IMPORTANT]
> 本服务负责托管本地已授权的 Meituan 会话、执行声明式采集任务与查询本地数据库。如需自动生成 `mtgsig` 签名，可通过启动参数 `--signer-url` / `--h5guard-js`（或请求体同名字段）启用；本工具**不会**绕过登录认证或滑块/验证码（CAPTCHA）。遇到网关风控或会话过期时，接口会返回明确错误并可通过配置触发消息通知。

---

## 1. 快速启动

```bash
# 本地监听并启用 Bearer Token 鉴权（推荐）
agent-meituan serve \
  --listen 127.0.0.1:8787 \
  --token "replace-with-strong-secret" \
  --manifest ./manifest.json \
  --download-dir ./downloads
```

### CLI 参数与环境变量

| 参数 | 环境变量 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `--listen <ADDR>` | `AGENT_MEITUAN_LISTEN` | `127.0.0.1:8787` | HTTP 服务监听地址与端口 |
| `--token <TOKEN>` | `AGENT_MEITUAN_API_TOKEN` | 无 | `/api/v1/*` 接口的 Bearer Token；未传且未显式加 `--no-auth` 时，受保护接口将拒绝访问或提示配置 |
| `--no-auth` | — | `false` | 显式关闭 `/api/v1/*` Bearer 鉴权（仅建议在受信任本机环境调试使用） |
| `--manifest <PATH>` | `AGENT_MEITUAN_MANIFEST` | 无 | 绑定本地 JSON Manifest 文件路径，启用 `/api/v1/manifest/file` 的读写 |
| `--download-dir <DIR>` | `AGENT_MEITUAN_DOWNLOAD_DIR` | `./downloads` | 报表下载目录（相对 `save_to` 解析基准）与 `/api/v1/downloads` 根目录 |
| `--signer-url <URL>` | `AGENT_MEITUAN_SIGNER_URL` | 无 | 外部签名服务地址，供 `/api/v1/sync` 生成 `mtgsig`；未安装加签模块时必填 |
| `--h5guard-js [FILE]` | `AGENT_MEITUAN_H5GUARD_JS` | 无 | 可选，使用本地加签模块生成 `mtgsig`（需已授权安装该模块） |
| `--backend` / `--db-mode` / `--dsn` / `--database` / `--table-prefix` | 对应环境配置 | `sqlite` / `isolated` | SQLite（`isolated` / `shared`）或 PostgreSQL / MySQL / ClickHouse / MongoDB 目标配置 |

启动后可访问：

- **服务发现**：`http://127.0.0.1:8787/`
- **MCP HTTP**：`POST http://127.0.0.1:8787/mcp`
- **OpenAPI 3.0.3 规范文件**：[`docs/openapi.yaml`](openapi.yaml)

---

## 2. 架构与典型对接流程

```mermaid
sequenceDiagram
    participant Desktop as 本地桌面端 (Windows/macOS)
    participant Server as 无头服务端 (agent-meituan serve)
    participant App as 业务后端 / 调度系统
    participant Upstream as Meituan 商家后台接口

    Desktop->>Desktop: agent-meituan auth login (人工完成登录)
    Desktop->>Server: POST /api/v1/profiles/{name}/import (推送 Session JSON)
    App->>Server: POST /api/v1/profiles/{name}/check (检查会话可用性)
    Server-->>App: { valid: true, expires_in_secs: ... }
    App->>Server: POST /api/v1/jobs (账号与数据集计划)
    Server-->>App: 202 Accepted { job.id }
    Server->>Upstream: 提交导出，继续采集其他数据
    loop 按配置的间隔
        Server->>Upstream: 查询已提交导出状态
    end
    Upstream-->>Server: JSON / CSV / 文件流
    Server->>Server: 单账号文件齐备后分析，同时采集后续账号
    App->>Server: GET /api/v1/jobs/{id}
    Server-->>App: 账号进度、采集结果、报告路径
```

---

## 3. 鉴权、CORS 与通用约定

### 3.1 鉴权规则

- **免鉴权端点**：`GET /`、`GET /api/v1/health`、`OPTIONS *`。
- **受保护端点**：其余所有 `/api/v1/*` 接口和 `POST /mcp` 在启用鉴权时必须在请求头携带：

```http
Authorization: Bearer <TOKEN>
```

鉴权失败返回 `401 Unauthorized`：

```json
{
  "ok": false,
  "error": "missing or invalid Bearer token"
}
```

### 3.2 通用响应与错误码

| HTTP 状态码 | 含义 | 说明 |
| :--- | :--- | :--- |
| `200 OK` | 成功 | 返回 `{"ok": true, ...}` |
| `400 Bad Request` | 参数或配置错误 | 请求 JSON 格式错误、非法 profile 名、文件路径越界、Manifest 解析失败等 |
| `401 Unauthorized` | 鉴权失败或上游会话过期 | Token 无效时返回 `error`；`/api/v1/sync` 遇到上游登录态失效时返回 `{"ok": false, "session_expired": true, "exit_code": 2, ...}` |
| `404 Not Found` | 资源不存在 | 未知路由、profile 不存在或下载文件不存在 |

响应包含 CORS 头（`Access-Control-Allow-Origin: *`、`Access-Control-Allow-Headers: Authorization, Content-Type`、`Access-Control-Allow-Methods: GET, POST, PUT, OPTIONS`），便于独立前端直接对接。

---

## 4. API 端点明细

### 4.1 健康检查

#### `GET /api/v1/health`（免鉴权）

返回服务版本、当前默认 profile、数据库后端模式与下载目录状态。

**响应示例**：

```json
{
  "ok": true,
  "service": "agent-meituan",
  "version": "0.1.0",
  "profile": "default",
  "backend": "sqlite",
  "db_mode": "isolated",
  "download_dir": "./downloads",
  "auth_required": true
}
```

---

### 4.2 会话管理（Profiles）

#### `GET /api/v1/profiles`

列出本地所有已保存的账号 Profile 及其本地校验状态。

**响应示例**：

```json
{
  "ok": true,
  "profiles": [
    {
      "profile": "shop_a",
      "active": true,
      "cookie_count": 14,
      "local_valid": true,
      "reason": null,
      "expires_in_secs": 82410
    }
  ]
}
```

#### `POST /api/v1/profiles/{name}/check`

检查指定 Profile 是否可用。支持纯本地 Cookie 校验或传入 `verify_url` 做真实接口探活。

**请求体**（所有字段均可选，可传 `{}`）：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `verify_url` | `string` | 用于在线探活的接口 URL |
| `offline` | `boolean` | 为 `true` 时仅做本地 Cookie 过期与字段完整性校验 |
| `warn_before_hours` | `integer` | 即将过期告警阈值（小时） |

**响应示例**：

```json
{
  "ok": true,
  "profile": "shop_a",
  "exists": true,
  "valid": true,
  "expiring_soon": false,
  "expires_in_secs": 82410,
  "report": {
    "profile": "shop_a",
    "valid": true
  }
}
```

#### `POST /api/v1/profiles/{name}/import`

向服务端导入完整的 `SessionData` JSON（通常来自桌面端 `agent-meituan auth export` 或浏览器会话导出）。

**请求体**：`SessionData` JSON 对象（包含 `cookies` 数组等字段）。

**响应示例**：

```json
{
  "ok": true,
  "profile": "shop_a",
  "cookie_count": 14
}
```

---

### 4.3 Manifest 与可视化解析预览

#### `GET /api/v1/manifest/builtin`

获取内置标准化配置模板（默认读取并合并根目录 `resources/schemas/` 下的各类型 JSON 文件，找不到外部目录时回退编译内嵌默认配置），包含全局变量 `vars`、字段提取模型 `schemas` 与内置目标 `targets`。

#### `GET /api/v1/manifest/file`

读取通过 `--manifest <PATH>` 绑定的本地 JSON Manifest 文件原始内容。未启动 `--manifest` 时返回 `400`。

#### `PUT /api/v1/manifest/file`

将请求体中的 JSON 校验并写回 `--manifest <PATH>` 指定文件。

**请求体**：合法的 Manifest JSON 对象（至少包含 `schemas` 或 `targets`）。

**响应示例**：

```json
{
  "ok": true,
  "path": "./manifest.json"
}
```

#### `POST /api/v1/manifest/preview-parse`

无副作用地预览解析与 SQL 建表 DDL：用任意 `schema` 定义与样本响应（JSON 或 CSV 文本）实时调试 `list_path`、`extract_number`、`scale`、`format` 等配置。

**请求体**：

| 字段 | 类型 | 必填 | 说明 |
| :--- | :--- | :--- | :--- |
| `schema_name` | `string` | 是 | 表名 / Schema 名称 |
| `schema` | `object` | 是 | `DynamicSchemaDef` JSON（见第 5 节） |
| `raw_payload` | `string` | 是 | 原始 JSON 字符串或 CSV 文本 |
| `list_path` | `string` | 否 | 列表字段路径，支持通配符如 `data.*.pois.*` |
| `format` | `string` | 否 | `"auto"`（默认） / `"json"` / `"csv"` |
| `vars` | `object` | 否 | 模板占位符变量映射 |
| `profile` | `string` | 否 | 预览使用的 profile |
| `backend` | `string` | 否 | 生成 DDL 的目标方言：`sqlite` / `postgres` / `mysql` |

**响应示例**：

```json
{
  "ok": true,
  "count": 2,
  "rows": [
    { "store_id": "1001", "store_name": "测试门店", "amount_yuan": 12.34 }
  ],
  "ddl": "CREATE TABLE IF NOT EXISTS ..."
}
```

---

### 4.4 执行同步、抓取与文件导出

#### 后台任务：`POST /api/v1/jobs`

多账号和预生成导出推荐使用后台队列。请求立即返回 HTTP 202 和 `job.id`，不需要保持提交连接。普通采集按账号顺序执行；每个账号提前提交导出并定时查询，等待时继续普通采集和后续账号；账号所有目标完成后立即独立分析。全局网络并发上限 4。

```json
{
  "profiles": ["账号A", "账号B"],
  "sync": {
    "channel": "kaidianbao",
    "datasets": ["store", "voucher", "profit", "income"],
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

`sync` 复用下面同步参数，队列仅接受 CSV 输出和只读目标；必须指定内置数据集或提供显式 Manifest。业务日期模板在提交时冻结，数据按任务、账号、目标隔离保存，不覆盖普通每日 CSV。`date` 是可选报告筛选条件，不替代请求业务日期。

| 接口 | 用途 |
| --- | --- |
| `GET /api/v1/jobs` | 查询本服务保存的任务 |
| `GET /api/v1/jobs/{id}` | 查看账号、目标状态、轮询次数、下一次查询时间、结果文件和报表路径 |
| `POST /api/v1/jobs/{id}/cancel` | 停止本地任务；上游生成可能仍继续 |
| `POST /api/v1/jobs/{id}/resume` | 跳过成功目标，继续查询保存的导出任务；不会重复提交已保存 taskId 的导出 |

服务退出后任务停止，重启后显示 `interrupted`，需要显式恢复。提交结果未知会阻止自动重发，需先核实上游任务；缺 taskId 不再使用任意历史文件。状态 `waiting_export` 不等于无数据，`failed` 不等于完整采集。当前自动报告默认是单账号文件概览；提供 `store_scope` 名单后按品牌和经营范围筛选并列出审计；XLSX 仅下载，需另行读取分析。

CLI 对应 `jobs submit --plan plan.json`、`jobs list`、`jobs status ID`、`jobs cancel ID`、`jobs resume ID`，使用 `--server` / `AGENT_MEITUAN_API_URL` 和 `--token` / `AGENT_MEITUAN_API_TOKEN` 连接独立常驻的 `serve`。

#### `POST /api/v1/sync`

执行一次或批量数据采集、异步轮询导出，并**默认输出 CSV 文件到 `--download-dir`**（当服务或请求显式传入 `output: "db"`、`backend` 或 `dsn` 时则写入目标数据库）。支持直接引用内置目标、读取 `--manifest` 文件，或在请求体内直接传入临时 `manifest` JSON。

**请求体**（均可选，按场景组合）：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `profile` | `string` | 指定账号 Profile，默认使用当前登录激活的账号名称 |
| `dataset` | `string` | 指定单个内置或自定义 target 名称 |
| `datasets` | `string[]` | 指定多个 target 名称批量执行 |
| `channel` | `string` | 按业务渠道过滤：`kaidianbao`（经营宝）或 `waimai`（外卖） |
| `manifest` | `object` | 内联传入完整 Manifest JSON（传入时相对 `save_to` 基于 `--download-dir` 解析） |
| `url` | `string` | 覆盖单目标请求的 `url` |
| `mtgsig` | `string` | 可选，外部传入的签名值（透传） |
| `mtgsig_placement` | `string` | `"header"` 或 `"query"` |
| `signer_url` | `string` | 可选，覆盖服务端默认 `--signer-url` 的外部签名服务地址 |
| `h5guard_js` | `string` | 可选，指定本地 `h5guard_raw.js` 路径或 `"auto"` |
| `vars` | `object` | 字符串键值对，覆盖 Manifest 中 `{{key}}` 模板变量 |
| `table` | `string` | 指定目标表名（同时也用于默认 CSV 文件名前缀） |
| `list_path` | `string` | 覆盖列表路径 |
| `save_file` | `string` | 指定原始响应下载保存文件名 |
| `download_only` | `boolean` | 仅下载文件而不解析 |
| `output` | `string` | `"csv"`（默认）或 `"db"`；未传时若配置了 `backend`/`dsn` 则写入数据库 |
| `backend` | `string` | 可选，指定数据库后端：`sqlite` / `postgres` / `mysql` / `clickhouse` / `mongodb` |
| `dsn` | `string` | 可选，指定数据库连接串或 SQLite 文件路径 |
| `first_page` | `boolean` | 仅抓取第 1 页（快速验证模式，等价 `max_pages: 1`） |
| `max_pages` | `integer` | 覆盖分页最大页数（传 `0` 表示持续翻页直至全部拉完） |
| `page_size` | `integer` | 覆盖每页条数 |
| `allow_expired` | `boolean` | 允许使用本地已过期的 Cookie 继续请求（调试用） |
| `retries` | `integer` | 网络请求重试次数 |

**成功响应（`200 OK`，默认 CSV 模式）**：

```json
{
  "ok": true,
  "output": "csv",
  "csv_dir": "./downloads",
  "profile": "default",
  "results": [
    {
      "table": "stores",
      "rows": 15,
      "file_name": "stores_2026-12-08.csv",
      "file": "./downloads/stores_2026-12-08.csv",
      "bytes": 1824
    }
  ]
}
```

**成功响应（`200 OK`，显式 `output: "db"` 或指定 `--backend` / `--dsn` 时）**：

```json
{
  "ok": true,
  "backend": "sqlite",
  "db_mode": "shared",
  "profile": "shop_a",
  "results": [
    {
      "table_name": "stores",
      "upserted": 15
    }
  ],
  "downloads": [
    {
      "target": "settle_export",
      "saved_file": "./downloads/settle_20261208.csv",
      "bytes": 4096
    }
  ]
}
```

**上游会话过期响应（`401 Unauthorized`）**：

```json
{
  "ok": false,
  "session_expired": true,
  "exit_code": 2,
  "profile": "shop_a"
}
```

---

### 4.5 数据库状态、DDL 与查询

#### `GET /api/v1/db/status`

查看当前配置数据库后端的所有表及行数/元信息。

#### `POST /api/v1/db/schema`

预览当前 Manifest（或传入的 `manifest` JSON）在指定数据库后端下将执行的建表/迁移 SQL 语句。

**请求体**：`{"backend"?: "sqlite"|"postgres"|"mysql", "manifest"?: object}`

#### `POST /api/v1/db/query`

执行只读 SQL 查询，或按 `dataset` 快速查看表数据。

**请求体**：

| 字段 | 类型 | 说明 |
| :--- | :--- | :--- |
| `profile` | `string` | 指定 isolated 模式下的 profile 数据库 |
| `sql` | `string` | 自定义只读 SQL 查询 |
| `dataset` | `string` | 未传 `sql` 时按表/数据集名称查询 |
| `limit` | `integer` | 返回行数上限 |

**响应示例**：

```json
{
  "ok": true,
  "backend": "sqlite",
  "count": 1,
  "rows": [
    { "store_id": "1001", "store_name": "测试门店" }
  ]
}
```

---

### 4.6 下载文件列表与提取

#### `GET /api/v1/downloads`

列出 `--download-dir` 下的所有导出文件（文件名与字节大小）。

#### `GET /api/v1/downloads/{name}`

下载指定文件。服务端会对 `{name}` 执行严格的单段安全文件名校验，拒绝 `..`、`/`、`\` 等路径穿越字符，返回 `400` 或 `404`。成功返回 `application/octet-stream` 并带 `Content-Disposition: attachment; filename="..."`。

---

### 4.7 消息通知测试

#### `POST /api/v1/notify/test`

测试企业微信（WeCom）、钉钉（DingTalk）、飞书（Feishu）或通用 Webhook 告警配置是否畅通。

**请求体**：

| 字段 | 类型 | 必填 | 说明 |
| :--- | :--- | :--- | :--- |
| `channel` | `string` | 否 | `"wecom"` / `"dingtalk"` / `"feishu"` / `"webhook"`（缺省自动识别或按 webhook 发送） |
| `webhook_url` | `string` | 是 | 机器人或自定义接收 Webhook URL |
| `secret` | `string` | 否 | 钉钉 / 飞书签名密钥 |
| `mentioned_mobiles` | `string[]` | 否 | 需要 @ 的手机号列表 |
| `summary` | `string` | 否 | 自定义测试文案 |

**响应示例**：

```json
{
  "ok": true,
  "report": {
    "channel": "wecom",
    "status": "sent"
  }
}
```

---

## 5. Manifest JSON 配置结构速查

完整 Manifest JSON 包含以下顶级块：

```json
{
  "vars": {
    "poi_id": "10086",
    "start_date": "{{days_ago:7}}"
  },
  "schemas": {
    "stores": {
      "table": "stores",
      "key_fields": ["store_id"],
      "columns": [
        { "name": "store_id", "source": "poiId", "type": "text", "nullable": false },
        { "name": "store_name", "source": "poiName", "type": "text" },
        { "name": "amount_yuan", "source": "amountStr", "type": "float", "extract_number": true, "scale": 0.01 }
      ]
    }
  },
  "targets": [
    {
      "dataset": "stores",
      "schema": "stores",
      "table": "stores",
      "fetch_mode": "api",
      "method": "GET",
      "url": "https://example.com/api/stores?poi={{poi_id}}",
      "list_path": "data.*.pois.*"
    },
    {
      "dataset": "async_export_demo",
      "fetch_mode": "export",
      "download_only": true,
      "save_to": "downloads/bill_{{today_compact}}.csv",
      "export": {
        "trigger_url": "https://example.com/api/export/create",
        "trigger_method": "POST",
        "trigger_data": "{\"startDate\":\"{{start_date}}\"}",
        "trigger_filename_path": "data.fileName",
        "poll_url": "https://example.com/api/export/list",
        "poll_method": "GET",
        "poll_list_path": "data.list",
        "match_filename_contains": "账单",
        "match_filename_glob": "*.csv",
        "time_path": "createTime",
        "match_after_trigger": true,
        "match_pick": "latest",
        "download_url_path": "downloadUrl"
      }
    }
  ],
  "notifications": [
    {
      "channel": "wecom",
      "webhook_url": "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=YOUR_KEY",
      "events": ["failure", "session_expired"]
    }
  ]
}
```

### 常用模板占位符

- 日期与时间戳：`{{today}}`、`{{today_compact}}`、`{{yesterday}}`、`{{yesterday_compact}}`、`{{days_ago:7}}`、`{{days_ago_compact:7}}`、`{{month_start}}`、`{{now_ts}}`、`{{now_ms}}`、`{{now_iso}}`
- 会话、环境变量与分页：`{{var_name}}`、`{{cookie:cookie_name}}`、`{{env:ENV_NAME}}`、`{{trace_id}}`、`{{profile}}`、`{{page}}`、`{{page_size}}`、`{{offset}}`、`{{cursor}}`、`{{row_index}}`、`{{var_name|fallback}}`

---

## 6. 对接代码示例（cURL & Python）

### cURL 示例

```bash
TOKEN="replace-with-strong-secret"
BASE="http://127.0.0.1:8787"

# 1. 健康检查（免鉴权）
curl -s "$BASE/api/v1/health"

# 2. 检查账号状态
curl -s -X POST "$BASE/api/v1/profiles/default/check" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"offline": true}'

# 3. 触发单次同步（传入自定义变量）
curl -s -X POST "$BASE/api/v1/sync" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "profile": "default",
    "dataset": "stores",
    "vars": { "start_date": "2026-12-01" }
  }'

# 4. 查询已落库数据
curl -s -X POST "$BASE/api/v1/db/query" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"dataset": "stores", "limit": 20}'

# 5. 下载导出文件
curl -s -L -H "Authorization: Bearer $TOKEN" \
  -o ./bill.csv \
  "$BASE/api/v1/downloads/bill_20261208.csv"
```

### Python 对接示例

```python
import requests

BASE = "http://127.0.0.1:8787"
HEADERS = {
    "Authorization": "Bearer replace-with-strong-secret",
    "Content-Type": "application/json",
}

check = requests.post(
    f"{BASE}/api/v1/profiles/default/check",
    headers=HEADERS,
    json={"offline": True},
    timeout=15,
).json()

if not check.get("valid"):
    raise RuntimeError(f"Profile invalid: {check}")

sync_resp = requests.post(
    f"{BASE}/api/v1/sync",
    headers=HEADERS,
    json={"profile": "default", "dataset": "stores"},
    timeout=120,
)
if sync_resp.status_code == 401 and sync_resp.json().get("session_expired"):
    raise RuntimeError("Upstream Meituan session expired; re-login required.")

sync_resp.raise_for_status()
print(sync_resp.json())
```
## MCP HTTP 接入

`agent-meituan serve --token <SECRET>` 同时提供 `POST /mcp`。它使用与 `agent-meituan mcp` 相同的工具定义和执行逻辑，接受 JSON-RPC 2.0 请求，并要求 `Authorization: Bearer <SECRET>`。通知请求（没有 `id`）返回 HTTP 202。

```bash
curl -X POST http://127.0.0.1:8787/mcp \
  -H 'Authorization: Bearer <SECRET>' \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

用于豆包等远程连接器时，需要自行部署公网 HTTPS 反向代理，并在连接器中配置 HTTPS `/mcp` 地址及 Bearer Token。不要将无鉴权的服务暴露到公网。

### 后台任务范围和历史清理

`POST /api/v1/jobs` 可带 `store_scope` 数组，例如：

```json
{"profile":"账号A","poi_id":"001","store_name":"卡萨米亚（某某店）","brand_name":"卡萨米亚","include_report":true}
```

上例为数组中的一项；提供名单时每个所选账号都须有记录。`include_report` 默认 true；提供 `brand_name` 后还要求完整门店名包含品牌。报告列出纳入/排除门店与无法筛选的表；无名单时不宣称已做品牌筛选。最多同时分析 2 个账号，单文件默认上限 64 MiB，可用 `AGENT_MEITUAN_MAX_ANALYSIS_BYTES` 配置。XLSX/XLS 仍需外部读取。

`POST /api/v1/jobs/prune` 请求：`{"older_than_days":30,"confirm":false}`，保留期范围 1–3650 天。默认只预览，返回 `dry_run`、`candidates`（id/updated_at）和 `removed`；`confirm:true` 才删除。只清理过期 completed/cancelled 任务，保护运行、失败和中断任务。CLI 对应 `jobs prune --older-than-days 30 [--yes]`。普通 `cache clean` 保护整个 `.jobs`，不会删除恢复数据。

下载接口以文件流输出；不存在的文件返回 404，不将整个文件读进内存。
