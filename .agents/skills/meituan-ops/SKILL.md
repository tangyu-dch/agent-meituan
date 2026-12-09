---
name: meituan-ops
description: >-
  agent-meituan 全流程闭环操作技能（供豆包 / AI Agent 使用）：涵盖项目能力全景、双平台（经营宝 + 外卖）
  21 类数据采集、登录态巡检与跨端迁移、自动 mtgsig 加签、多库幂等落库、只读 SQL 多维数据分析、
  统计报表生成、告警巡检与异常自愈闭环。
---

# `agent-meituan` 全流程闭环操作指南（豆包 / AI Agent SOP）

本技能让豆包或其他 AI Agent 完整掌握 **`agent-meituan` 能做什么、已经实现了什么、如何一步步跑通闭环**，并在不越过风控边界的前提下，自动完成“**验活 → 发现配置 → 加签采集 → 文件核验 → 本地 CSV 汇总与 SQL 分析 → 输出统计报表 → 巡检告警**”全链路任务。

> **安装后必读（重启生效）**：无论是首次安装 CLI、导入/更新本 Skill，还是运行 `install.cmd` / `install.ps1` 完成安装后，**都必须完全退出并重新启动豆包客户端（或当前正在使用的 AI 工具 / IDE / MCP 客户端）**，新写入的 `PATH`、`AGENT_MEITUAN_CLI` 环境变量、Skill 定义及 MCP 配置才会正式加载生效。

---

## 一、项目定位：这个项目能做啥、已经实现了什么？

`agent-meituan` 是面向**美团经营宝（`kaidianbao`）**与**美团外卖（`waimai`）**的轻量商家数据采集与分析底座，已经完整实现以下 6 大模块闭环：

1. **人机分离的安全登录态管理（多账号 & 跨端复用）**
   - 桌面端通过可见 WebView2 / 系统 Edge / Chrome 引导人工扫码、输入短信验证码、过滑块与选店（`login --platform kaidianbao|waimai`），保存隔离的本地会话（自动以账号名命名 Profile）。
   - 支持多账号列出/切换（`auth list` / `auth switch`）、本地 TTL 与在线校验（`auth check --warn-before 24`，标准退出码 `0`=正常、`2`=失效需人工重登、`3`=临期预警）。
   - 支持导出/导入与 HTTP 安全推送（`auth export/import`、`auth upload/receive`），可将 Windows 采集的登录态无缝迁移到无头 Linux 服务器（`--no-default-features` 裁剪编译）。
2. **原生防风控 `mtgsig` 自动签名**
   - 加签由商业授权模块提供（官方发布包已内置），自动按接口要求把签名放入 `header` 或 `query`；未安装该模块时会**直接报错拦截**，不会以未签名方式发送（可用 `--signer-url` 指向外部签名服务）。
3. **21 类内置数据采集与统一结构化解析**
   - 经营宝 16 类 + 美团外卖 5 类，每类均内置请求模板、翻页/异步导出轮询逻辑、外卖 `GB18030` CSV 自动转码、JSON Schema 字段映射、**表与字段中文注释**及多方言建表 DDL（可通过 `schema list` / `schema help` 随时自查）。
4. **CSV 默认落盘 + 文件直查分析（无需数据库） & 5 大数据库可选幂等入库**
   - **默认存储方式为 CSV 文件**（`./downloads/<table_name>_<today>.csv`），开箱即用零配置。
   - 新增 **`analyze`（别名 `data` / `csv` / `report`）CLI**：直接针对本地 CSV/JSON 文件进行扫描（`files`）、数值/分组统计汇总（`summary`）、多表 `JOIN`/过滤/排序（`query`，支持只读 SQL 与免 SQL 快捷参数，支持 `--all-dates` 自动合并多天历史文件）以及一键多板块报表生成（`report`），并可直接通过 `--format csv|markdown|json --out <FILE>` 导出成果文件。
   - 如需持久化入库，也可显式指定 `--output db` 写入 **SQLite / PostgreSQL / MySQL / ClickHouse / MongoDB**，并使用 `db init --all`、`db status`、`db query` 查询。
5. **4 种集成与操控形态**
   - **stdio MCP Server**（`agent-meituan mcp`）：给 Antigravity、Claude Desktop、Cursor 等直接调用。
   - **REST API + HTTP `/mcp` Server**（`agent-meituan serve` + `docs/openapi.yaml`）：给 Coze / 豆包插件、Web 前端或自定义调度器接入。
   - **结构化 CLI**（`agent-meituan --json ...`）：给豆包桌面端或任意脚本/命令行 Agent 调用。
   - **桌面客户端**（Tauri Desktop）：本地可视化运维与启动入口。
6. **定时巡检与多渠道告警通知**
   - 全局 `--notify-webhook` 或 `manifest.json` 的 `notifications` 配置支持 **企业微信、钉钉（支持 HMAC 签名）、飞书、通用 Webhook**，可在任务失败、会话失效或临近过期时自动推送告警（配合 `--notify-on` 与 `--notify-at`）。

---

## 二、工具调用优先级（MCP / REST API / CLI）

1. **优先用 MCP 工具**（若宿主已挂载 `agent-meituan mcp` 或 HTTP `/mcp`）：
   - 会话：`auth_list`、`auth_check`
   - 元数据：`schema_list`、`schema_help`
   - 采集（默认写 CSV）：`sync_dataset`、`sync_store_batch`
   - 文件分析与报表（直读 CSV，免建库）：`data_files`、`data_summary`、`data_query`、`data_report`
   - 可选数据库查库（仅当显式 `output="db"` 时）：`db_status`、`db_query`
2. **Coze / 豆包 HTTP 插件模式**（挂载 `docs/openapi.yaml` 指向 `agent-meituan serve`）：
   - `GET /api/v1/profiles` → `POST /api/v1/profiles/{name}/check` → `POST /api/v1/sync` → `POST /api/v1/db/query`（或直连 `POST /mcp` 调用 `data_*` 工具）。
3. **命令行 CLI 模式（最灵活，推荐豆包直接调度）**：
   - 尽量携带 `--json` 获取结构化结果；
   - 默认按文件采集与分析：`sync` 输出到 `./downloads/*.csv`，接着用 `agent-meituan analyze files|summary|query|report` 对本地 CSV 做灵活筛选、跨表 `JOIN`、汇总与出报表（可 `--out` 保存新文件）。

---

## 三、21 类内置抓取数据集全清单与原始 JSON 配置（不猜名字、按需选取）

> **抓取原理与原始配置读取**：所有数据集的完整抓取配置（包括目标 URL、HTTP 方法、请求头/请求体模板、`mtgsig` 签名位置、分页/异步导出轮询规则、变量字典 `vars.json` 及字段解析路径）已全部随包保存在 **`resources/schemas/*.json`**（与本 `SKILL.md` 同级目录下，如 `resources/schemas/store.json`、`resources/schemas/waimai_store.json`、`resources/schemas/vars.json`）。  
> AI 可直接读取这些 `.json` 文件理解具体如何抓取，也可通过 CLI/MCP 实时查询：
> - `agent-meituan schema show <dataset> --raw`（查看完整原始 JSON 配置）
> - `agent-meituan --json schema help <dataset>`（查看必填变量、请求预览与建表结构）
>
> **签名规则（重要）**：所有请求**默认自动携带 `mtgsig`**——即使下表标"无"，CLI 也会签名（服务端忽略多余签名，实测不影响）。下表的 `mtgsig` 列仅说明该接口的真实签名位置（header / query）。只有显式 `--signer-url` 或 schema 里钉死签名值时才不自动签；签名缺失不会再"裸发"，会直接报错。

### A. 美团经营宝（`channel: kaidianbao`，16 类）

| `dataset` | 数据表 | 模式 | `mtgsig` | 必填变量 | 数据用途 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `store` | `stores` | api/GET | header | 无 | 账号下可访问门店列表（含城市、POI ID，注意过滤 `-1`） |
| `store_detail` | `store_details` | api/GET | query | `shop_id` | 单店品牌名、分店名、美团/点评映射 ID |
| `store_status` | `store_statuses` | api/GET | 无（该接口免签，已走 `getPaternity`） | `shop_id` | 单店实时营业/下线状态（`show`）与下线原因 |
| `ros` | `store_ros` | api/POST | header（已声明） | 无 | 门店 ROS 综合评分与装修/商品/营销/服务/经营五维得分 |
| `flow_core` | `flow_core_metrics` | api/POST | query | 无 | 流量漏斗核心指标（曝光、访问、转化及对比均值） |
| `special_groupon_flow` | `special_groupon_flow_overview` | api/POST | header（已声明） | 无 | 特价团曝光、访问、转化与购买效果概览 |
| `feedback_summary` | `feedback_summaries` | api/GET | query | `poi_id` | 单店平均评分、总评价数、好评/中差评数 |
| `feedback` | `feedbacks` | api/POST | query | 可选 `poi_id` | 美团侧门店评价正文、星级与回复数 |
| `dianping_feedback` | `dianping_feedbacks` | api/POST | query | 可选 `poi_id` | 大众点评侧门店评价正文、星级与回复数 |
| `message` | `messages` | api/POST | header | 无 | 经营宝消息盒子（下线通知、资质预警、诚信分等） |
| `project` | `projects` | api/POST | query | 无 | 团购与商品项目列表（售价、划线价、上下架状态） |
| `project_stores` | `project_stores` | api/POST | query | `product_id` | 指定商品/团购项目关联适用门店及地址 |
| `voucher` | `voucher_sales` | api/POST | query | 无 | 团购券售卖与核销订单明细（售卖/结算/退款金额） |
| `profit` | `profit_details` | api/POST | query | 无 | 财务利润汇总 V2（订单、消费、实付、应得、成本、服务费、退款） |
| `income` | `income_details` | export/POST | query | 无（**注意 60 分钟限流**） | 收益明细异步导出（**`download_only: true`**，保存 `.xlsx` 原文件）。同一账号 60 分钟内只允许提交一次，命中 `code=605` 时 CLI 会**自动复用下载记录里最近一次已完成文件**（会打印 note），无需人工处理；轮询超时≠没数据 |
| `operation_report` | `operation_reports` | export/POST | query | 无（**已下线**） | **已标记 deprecated，直接调用会报错**：需按账号传 `indicators` 指标编码且文件名强匹配。请改用 `profit` + `voucher` + `ros` 组合出报表 |
| `feedback_reply` | `feedback_replies` | api/POST（**写**） | query | `feedback_id`、`content` | 商家回复美团评价。**默认 dry-run**，必须加 `--confirm` 才真正提交 |
| `product` | `products` | api/POST | query | `session_id`、`web_version`、`user_json` | 商品项目列表（`queryProductListNew`）。三个上下文值需从已登录浏览器商品页请求头/请求体里取，缺任一个都会提示需要 `--var` |

### B. 美团外卖（`channel: waimai`，5 类）

| `dataset` | 数据表 | 模式 | `mtgsig` | 数据用途 |
| :--- | :--- | :--- | :--- | :--- |
| `waimai_store` | `waimai_store_reports` | export/POST | header | 外卖门店经营明细 CSV（112 列，含营业额、流量转化、补贴、服务费、评分） |
| `waimai_order` | `waimai_order_reports` | export/POST | header | 外卖订单明细 CSV（36 列，含下单/完成时间、配送耗时、部分/全额退款、商品/活动明细） |
| `waimai_feedback` | `waimai_feedback_reports` | export/POST | header | 外卖评价明细 CSV（21 列，含总分/口味/包装评分、配送满意度与超时时长） |
| `waimai_report_risk` | `waimai_report_risks` | api/GET | 无 | 外卖报表下载前风控预检状态 |
| `waimai_finance` | `waimai_finance_reports` | export/GET | query | 外卖财务推广费流水导出（**`download_only: true`**，保存 `.xlsx` 原文件） |

---

## 四、端到端完整闭环 SOP（按序推进，不跳步）

### 第 1 步：账号与会话验活（人工边界保护）
- 先执行 `auth_list` 与 `auth_check`（建议 `warn_before=24`）。
- **遇到 `valid=false` / `exit_code=2` / `session_expired=true`**：
  - **立即停止抓数**，绝不尝试自动过验证码/滑块/拼假签名。
  - 引导用户在本地运行对应平台登录命令后继续：
    - 经营宝：`agent-meituan login --platform kaidianbao`
    - 美团外卖：`agent-meituan login --platform waimai`
- 若存在多个账号（如同时有经营宝和外卖账号），切换 `--profile <账号名>` 再抓对应渠道数据；若运行在无头 Linux 服务器，提示用户在桌面端登录后通过 `auth upload` / `auth receive` 或 `auth export` / `auth import` 同步会话。

### 第 2 步：参数自发现与建表就绪
- 需要了解字段含义、必填 `--var`、默认输出或建表语句时，先调用 `schema_help`（或 `agent-meituan schema show <dataset> --json`）。
- 首次初始化全量表结构（CLI 可跑 `agent-meituan db init --all --backend sqlite`）。

### 第 3 步：分层联动采集（默认存为 CSV 文件）
- 优先让数据落为 `./downloads/*.csv`（CLI 与 MCP 的默认模式；除非用户明确要求写数据库才加 `--output db`）：
  1. **多店状态与档案联动**：调用 `sync_store_batch`（先拉 `store`/`waimai_store` 自动过滤 `-1`，再遍历 `poi_id` 批量抓 `store_detail`、`store_status`、`feedback_summary` 等并落成 CSV）。**支持断点续传**：已完成的 `(门店,数据集)` 组合记在 `downloads/.batch_state/`，中断后重跑会自动跳过；要整批重来传 `reset=true`。
  2. **团购商品与门店关联联动**：先 `sync project`，再通过 `analyze query --dataset project` 取 `product_id` 传给 `sync_dataset(dataset="project_stores", vars={"product_id": "..."})`。
  3. **经营/评价/消息/财务/外卖**：按需同步 `ros`、`flow_core`、`special_groupon_flow`、`feedback`、`dianping_feedback`、`message`、`voucher`、`profit` 及外卖 `waimai_store`、`waimai_order`、`waimai_feedback`、`waimai_report_risk`。
  4. **二进制 Excel 下载类**：`income`、`operation_report`、`waimai_finance` 为 `download_only: true`，执行后会把 `.xlsx` 原文件保存到 `downloads` 目录，直接向用户返回文件路径。

### 第 4 步：文件清单与数据量自检
- 采集完立即调用 `data_files` 或运行：
  ```powershell
  agent-meituan --json analyze files --dir ./downloads
  ```
  确认目标 CSV 文件是否生成、行数是否大于 0、表名（如 `stores`、`store_statuses`、`store_ros`、`profit_details`）与列名是否齐备；不要直接把几万字原始 CSV 原文塞进对话上下文，先用第 5 步聚合压缩后再读。

### 数据完整性红线（防漏页、防静默截断）

> 取数最大的坑不是"报错"，而是"看起来成功、其实少了一半"。以下 8 条是硬约束，出报表前必须逐条过。

1. **`--first-page` 只能用于验活**。它的真实语义是"只取第 1 页"，历史上大部分"数据不全"都源自正式取数时误加了它。正式采集一律不加。
2. **翻页默认全自动**。schema 里 `max_pages: 0` 表示"一直翻到服务端说没有为止"（内部安全上限 400 页）。不要再用 `--max-pages 20` 这类手工限页。
3. **抓完自动对账**。上游返回 `total` 大于实际行数时，stderr 会打印 `warn: 数据可能不完整 — 上游 total=X，实际拉到 Y 行`。看到这条必须重跑（或分日期切片重拉），不能直接拿 CSV 出结论。
4. **评价类必须全量拉再本地过滤**。`feedback` / `dianping_feedback` 的 `start_time` / `end_time` 服务端会忽略，传了也返回全量；因此"要上周差评"的做法是：全量拉 → 本地按评价时间 + 星级筛。`poi_id=-1` 会直接报 `1001 poiId错误`，必须逐店真实 ID 拉。
5. **逐店循环要核对行数**。多店批量时，总行数应约等于各店行数之和；某家为 0 或明显偏少就单独重跑那一家，不要当成"这家没数据"。
6. **已知 total 语义例外：`message`**。它的 `total` 统计的是折叠进卡片的明细条数（`collapseCnt`），远大于列表行数，属正常现象；该 schema 已移除 total 对账，用 `end` 标志判断结束。
7. **落库/落 CSV 靠 `key_fields` 去重**。CLI 现在写 CSV 时已自动按主键去重并打印 `note: 去重 N 行`；如手工分析历史文件，仍需自行去重。
8. **导出类先查历史，再建任务**。`income` / `waimai_*` 是异步导出：命中"60 分钟内仅允许下载一次"就等窗口或直接取最近一次已完成文件；轮询超时≠没数据，要回头查任务记录。`operation_report` 已下线，不要再用。

**一键自检（改完 schema 或换账号后先跑这个）**

```powershell
agent-meituan selftest                    # 全部数据集，只取第 1 页，输出 OK/WARN/SKIP/FAIL + 行数 + 耗时
agent-meituan selftest --datasets store,ros,feedback --var poi_id=<真实POI>
agent-meituan selftest --full             # 全量翻页，验证数据完整性（较慢）
agent-meituan --json selftest             # 机器可读，可接告警
```

`SKIP` 表示缺 `--var` 或数据集已下线，`WARN` 表示 total 对不上（数据可能不全），`FAIL` 才是真故障。

**对账三连（每次采集后固定执行）**

```powershell
# 1) 文件与行数是否生成
agent-meituan --json analyze files --dir ./downloads
# 2) 关键数据集行数与上游 total 是否一致（看 stderr 有无 warn）
agent-meituan sync feedback --var poi_id=<真实POI> --output csv
# 3) 分析前先去重 + 校验时间范围是否覆盖目标区间
agent-meituan --json analyze query --dataset feedback --file ./downloads/xxx.csv --sql "select count(*) from t"
```

### 评价回复（唯一的写操作，必须走以下 5 步）

> 回复一旦发出**对顾客公开、无法撤回**，还会占用美团侧回复次数。所以顺序固定，不许跳步。

1. **找该回的评价**（只读）：`sync feedback --var poi_id=<POI> --var reply_type=未回复`；也可用 `--var star_type=1` 之类筛星级。注意服务端会忽略时间过滤，全量拉回后本地按 `add_time` 筛。
2. **写文案**：结合评价内容人工或 AI 起草，一条一句、不套模板群发；涉及食品安全、退款纠纷的差评**不要自动回复**，先转人工。
3. **演练（默认行为）**：
   ```powershell
   agent-meituan sync feedback_reply --var feedback_id=10585765221 --var content="感谢您的喜欢，我们会一直保持～"
   ```
   输出 `[dry-run] ...` 并打印将要发送的 URL 与正文，**不发请求**。
4. **单条确认提交**：确认文案后加 `--confirm`，逐条发：
   ```powershell
   agent-meituan sync feedback_reply --var feedback_id=10585765221 --var content="感谢您的喜欢，我们会一直保持～" --confirm
   ```
   内置节流（默认每条间隔 2.5 秒，`--write-interval-ms` 可调）。**不要写循环批量刷**，命中风控会影响账号。
5. **回查**：重跑第 1 步，该 `feedback_id` 的 `reply_count` 应从 0 变 1；同时本地会落一份 `feedback_replies_*.csv` 作为回复台账。

已知错误：`code=1003 该账号无此操作权限` 表示当前登录账号没有回复权限（需商家主账号或点评商家版授权），不是签名问题，换账号或去后台开权限。

### 核心业务口径与固定计算规则（必须严格遵守）

无论采用 `analyze query`、`db_query` 还是手工汇总，统计分析与出报表时必须严格遵循以下两条固定口径：

1. **评价好差评判定口径（固定规则）**：
   - **`score > 3.5` 判定为好评**；**`score <= 3.5` 判定为中差评**。
   - 统计评价明细表（`feedbacks`、`dianping_feedbacks`、`waimai_feedback_reports`）的好评数、中差评数与好评率时，统一使用 `CASE WHEN score > 3.5 THEN 1 ELSE 0 END`。
2. **经营宝订单退订“两条数据”归并/冲正口径（固定规则，严禁重复计入有效单与营收）**：
   - 经营宝订单或收益流水数据（如 `income_details`、订单流水导出或含退订流水的明细表）中，只要发生**退订**，同一笔订单实际上会存在**两条数据**：**“订单”一条 + “退订”一条**。
   - 计算汇总指标时**严禁直接 `COUNT(*)` 当成订单数、也严禁直接把所有行的毛金额简单累加**：
     - **先按订单号归并去重（`GROUP BY order_no`）**：识别某单是否含有退订/退款记录（如 `transaction_type LIKE '%退%'`、`merchant_refund > 0` 或存在负向冲正行）。
     - **有效成交单数**：仅统计未发生退订（或订单与退订正负冲正后净额仍为正）的唯一 `order_no`；发生退订的订单**只算 1 笔退订单，绝不计入 2 笔，也不计入有效成交**，并在报表中单独列示“退订笔数”与“退订金额”。
     - **净营收 / 商家净应得**：对正单与退订冲正两条流水求和抵消，或用正向金额减去退订金额。
     - **团购券明细（`voucher_sales`）**：`status = 4` 或 `refund_money > 0` 为已退款/退订，汇总有效单与净售卖额时必须扣减/区分（净售卖额 = `SUM(sale_price - refund_money)`，有效单排除 `status = 4`）。

### 第 5 步：基于文件的灵活分析、汇总与 SQL（`analyze` / `data_*`）
所有文件分析既支持 **MCP (`data_summary` / `data_query` / `data_report`)**，也支持 **CLI (`agent-meituan analyze ...`)**：

1. **免 SQL 快速查看文件全貌汇总（数值 sum/avg/min/max + 分布 + 分组）**：
   ```powershell
   # 对指定数据集或 CSV 自动出统计摘要（支持 Markdown / JSON / CSV / --out 导出）
   agent-meituan analyze summary --dataset profit --format markdown
   agent-meituan analyze summary --input .\downloads\stores_2026-12-08.csv --where "poi_id != '-1'" --group-by city_name --format csv --out .\downloads\city_summary.csv
   ```
2. **灵活多文件筛选 / 排序 / 跨表 SQL（自动按最新日期文件注册为 `stores`、`store_statuses`、`store_ros` 等内存表，加 `--all-dates` 可自动合并多日 CSV）**：
   ```powershell
   # 免 SQL 快捷过滤排序并另存处理后 CSV
   agent-meituan --json analyze query --dataset ros --where "ros_score < 80" --sort ros_score --limit 20
   agent-meituan analyze query --all-dates --dataset profit --where "real_payed > 0" --group-by report_date --metrics "SUM(real_payed) AS pay, SUM(due_amount) AS due" --out .\downloads\profit_rollup.csv

   # 跨 CSV 文件直接执行只读 SQL（支持 JOIN / GROUP BY / WITH，表名即各数据集表名，也可 --input alias=file.csv 自定义表名）
   agent-meituan --json analyze query --sql "SELECT s.poi_id, s.store_name, st.show FROM stores s LEFT JOIN store_statuses st ON s.poi_id = st.shop_id WHERE s.poi_id != '-1'"
   ```
3. **一键多板块预设统计报表（自动识别 `./downloads` 现有 CSV 并输出 KPI + Markdown 报表）**：
   ```powershell
   agent-meituan analyze report --kind auto --dir ./downloads --format markdown --out .\downloads\daily_report.md
   ```

> 注：`analyze query` 底层使用内存 SQLite，与 `db query` 遵循完全一致的单条只读 SQL 语法（`SELECT` / `WITH` / `EXPLAIN` / `PRAGMA`，末尾及内部不要用 `;` 拼多条语句；可用 `PRAGMA table_info(stores)` 自检列名）。下面这 7 组 SQL 模板**在 `analyze query`（CSV）与 `db query`（数据库）中通用**：

1. **门店营业状态巡检与异常下线原因**
```sql
SELECT
  COUNT(*) AS total_stores,
  SUM(CASE WHEN st.show = 1 THEN 1 ELSE 0 END) AS open_stores,
  SUM(CASE WHEN st.show = 0 THEN 1 ELSE 0 END) AS offline_stores,
  SUM(CASE WHEN st.show IS NULL THEN 1 ELSE 0 END) AS unknown_stores
FROM stores s
LEFT JOIN store_statuses st ON s.poi_id = st.shop_id
WHERE s.poi_id != '-1'
```
```sql
SELECT s.poi_id, s.store_name, s.city_name, st.show, st.platform_status_message, st.synced_at
FROM stores s
LEFT JOIN store_statuses st ON s.poi_id = st.shop_id
WHERE s.poi_id != '-1' AND (st.show = 0 OR st.show IS NULL)
ORDER BY s.city_name, s.store_name
LIMIT 100
```

2. **ROS 五维评分诊断与短板门店榜**
```sql
SELECT
  ROUND(AVG(ros_score), 2) AS avg_ros,
  ROUND(AVG(decoration_score), 2) AS avg_decoration,
  ROUND(AVG(product_score), 2) AS avg_product,
  ROUND(AVG(marketing_score), 2) AS avg_marketing,
  ROUND(AVG(service_score), 2) AS avg_service,
  ROUND(AVG(business_score), 2) AS avg_business,
  COUNT(*) AS store_count
FROM store_ros
WHERE poi_id != '-1'
```
```sql
SELECT poi_id, poi_name, city_name, poi_level, ros_score,
  decoration_score, product_score, marketing_score, service_score, business_score
FROM store_ros
WHERE poi_id != '-1'
ORDER BY ros_score ASC
LIMIT 20
```

3. **门店好评/中差评率与低星差评归因（严格按 `score > 3.5` 为好评）**
```sql
-- 明细表按固定规则计算：score > 3.5 为好评，score <= 3.5 为中差评
SELECT
  poi_id, poi_name,
  COUNT(*) AS total_reviews,
  SUM(CASE WHEN score > 3.5 THEN 1 ELSE 0 END) AS good_reviews,
  SUM(CASE WHEN score <= 3.5 THEN 1 ELSE 0 END) AS mid_bad_reviews,
  ROUND(SUM(CASE WHEN score > 3.5 THEN 1 ELSE 0 END) * 100.0 / NULLIF(COUNT(*), 0), 2) AS good_rate_pct
FROM feedbacks
GROUP BY poi_id, poi_name
ORDER BY good_rate_pct ASC, mid_bad_reviews DESC
LIMIT 30
```
```sql
SELECT
  s.poi_id, s.store_name, s.city_name,
  f.average_score, f.total_count, f.good_count, f.mid_bad_count,
  ROUND(f.mid_bad_count * 100.0 / NULLIF(f.total_count, 0), 2) AS mid_bad_pct,
  f.tips
FROM feedback_summaries f
LEFT JOIN stores s ON f.poi_id = s.poi_id
WHERE f.poi_id != '-1'
ORDER BY mid_bad_pct DESC, f.mid_bad_count DESC
LIMIT 30
```
```sql
SELECT poi_id, poi_name, score, reply_count, add_time, content
FROM feedbacks
WHERE score <= 3.5
ORDER BY add_time DESC
LIMIT 50
```

4. **经营宝财务营收、净到手率与退订处理统计（抵消退订两条流水）**
```sql
-- 若统计包含订单+退订两条流水的订单/收益明细表（按 order_no 先合并抵消退订）：
WITH order_rollup AS (
  SELECT
    order_no,
    MAX(CASE WHEN transaction_type LIKE '%退%' OR merchant_refund > 0 OR merchant_income < 0 THEN 1 ELSE 0 END) AS has_refund,
    SUM(customer_paid) AS net_customer_paid,
    SUM(merchant_income) AS net_merchant_income,
    SUM(merchant_refund) AS refund_amt
  FROM income_details
  GROUP BY order_no
)
SELECT
  COUNT(*) AS distinct_orders,
  SUM(CASE WHEN has_refund = 0 AND net_merchant_income > 0 THEN 1 ELSE 0 END) AS valid_orders,
  SUM(CASE WHEN has_refund = 1 THEN 1 ELSE 0 END) AS refunded_orders,
  ROUND(SUM(net_customer_paid), 2) AS net_customer_paid,
  ROUND(SUM(net_merchant_income), 2) AS net_merchant_income,
  ROUND(SUM(refund_amt), 2) AS total_refund_amt
FROM order_rollup
```
```sql
-- voucher_sales（扣除 status=4 / refund_money 退订退款计算净营收）：
SELECT
  COUNT(*) AS total_vouchers,
  SUM(CASE WHEN status != 4 AND refund_money = 0 THEN 1 ELSE 0 END) AS valid_vouchers,
  SUM(CASE WHEN status = 4 OR refund_money > 0 THEN 1 ELSE 0 END) AS refunded_vouchers,
  ROUND(SUM(sale_price), 2) AS gross_sale,
  ROUND(SUM(refund_money), 2) AS total_refund_money,
  ROUND(SUM(sale_price - refund_money), 2) AS net_sale
FROM voucher_sales
```
```sql
SELECT
  report_date, COUNT(*) AS item_rows, SUM(order_count) AS orders, SUM(consume_count) AS consumed,
  ROUND(SUM(real_payed), 2) AS real_payed, ROUND(SUM(due_amount), 2) AS due_amount,
  ROUND(SUM(biz_cost), 2) AS biz_cost, ROUND(SUM(service_fee), 2) AS service_fee,
  ROUND(SUM(refund_amount), 2) AS refund_amount,
  ROUND(SUM(due_amount) * 100.0 / NULLIF(SUM(real_payed), 0), 2) AS net_take_rate_pct,
  ROUND(SUM(refund_amount) * 100.0 / NULLIF(SUM(real_payed), 0), 2) AS refund_rate_pct
FROM profit_details
GROUP BY report_date
ORDER BY report_date DESC
LIMIT 30
```

5. **流量漏斗对比（经营宝常规流量 & 特价团）**
```sql
SELECT stat_date, poi_id, metric_name, metric_value, value_label, store_avg, compare_rate
FROM flow_core_metrics
ORDER BY stat_date DESC, poi_id, metric_name
LIMIT 100
```

6. **团购项目覆盖门店统计 & 重要消息预警**
```sql
SELECT p.product_id, p.project_name, p.sale_price, p.online_status, COUNT(ps.poi_id) AS store_cnt
FROM projects p
LEFT JOIN project_stores ps ON p.product_id = ps.product_id
GROUP BY p.product_id, p.project_name, p.sale_price, p.online_status
ORDER BY store_cnt DESC
LIMIT 50
```
```sql
SELECT message_id, title, important, send_time, content
FROM messages
ORDER BY important DESC, send_time DESC
LIMIT 30
```

7. **美团外卖门店多日经营汇总**
```sql
SELECT
  store_external_id, store_name, store_city,
  SUM(valid_orders) AS total_orders,
  ROUND(SUM(customer_paid), 2) AS total_customer_paid,
  ROUND(SUM(merchant_activity_expense), 2) AS total_merchant_expense,
  ROUND(SUM(platform_service_fee), 2) AS total_service_fee,
  ROUND(SUM(customer_paid) / NULLIF(SUM(valid_orders), 0), 2) AS calc_aov,
  ROUND(SUM(merchant_activity_expense) * 100.0 / NULLIF(SUM(original_product_price), 0), 2) AS subsidy_ratio_pct,
  ROUND(AVG(order_conversion_rate), 4) AS avg_conversion_rate
FROM waimai_store_reports
WHERE store_external_id != '-1'
GROUP BY store_external_id, store_name, store_city
ORDER BY total_customer_paid DESC
LIMIT 50
```

### 第 6 步：四步诊断法与标准 5 段式统计报表交付
分析时严格遵循四步排查顺序：**① 营业状态（是否下线/资质异常）→ ② 流量曝光与转化（对比 `store_avg` 与 `compare_rate`）→ ③ 运营分项与口碑（ROS 短板分项 + 低星差评词频原因）→ ④ 财务投入产出（净到手率 / 补贴占比 / 退款率）**。

最终给用户输出统计报表时固定包含以下 5 节（全部数字以查询实得结果为准，禁止编造）：
1. **报表摘要与口径说明**：账号 Profile、渠道（经营宝/外卖）、统计日期范围与最新 `synced_at`。
2. **核心 KPI 总览表**：门店总数/营业率、有效订单、实付额、应得/净到手率、退款率、ROS 均分、均分/中差评率。
3. **分维度统计明细表**：按门店 / 日期 / 城市的对齐 Markdown 表格（金额保留两位小数，比率标明 `%`）。
4. **标杆与预警红黑榜**：列出 Top 标杆与高风险门店，结合差评正文/消息盒子/分项得分给出直接原因。
5. **可执行整改建议 & 报表导出命令**：给出 2~4 条可落地的门店优化动作；若用户需要把统计结果保存成新的 CSV 或 Markdown 报表发给运营团队，直接运行：
   ```powershell
   # 方式 A：自动汇总 ./downloads 下所有 CSV 生成 Markdown 报表
   agent-meituan analyze report --kind auto --dir ./downloads --out .\downloads\daily_report.md

   # 方式 B：将任意只读 SQL 汇总结果保存成新的 CSV 文件
   agent-meituan analyze query --dir ./downloads --sql "<上述只读SELECT语句>" --format csv --out .\downloads\report_summary.csv
   ```

### 第 7 步：定时自动化与告警通知闭环（长期值守）
当用户希望“每天自动巡检/抓数据并推送飞书/企微/钉钉”时，指导配置定时任务（Windows 任务计划或 Linux `cron`）：
```bash
# 每日登录态巡检（24 小时内过期返回退出码 3，已失效返回 2，并触发企微/钉钉/飞书告警）
agent-meituan --notify-webhook "$WEBHOOK_URL" --notify-on session auth check --warn-before 24 --json

# 每日自动抓取经营宝门店与利润入库（官方发布包内置加签，无需额外配置）
agent-meituan --notify-webhook "$WEBHOOK_URL" --notify-on failure sync --datasets store,ros,flow_core,profit --signer-url http://127.0.0.1:18088 --output db --backend sqlite
```

---

## 五、常见异常自愈排查矩阵（AI 自助排错）

| 现象 / 报错 | 原因判断 | AI 自愈/处理动作 |
| :--- | :--- | :--- |
| `exit_code = 2` / `session_expired` / 302 登录页 | 会话过期或被风控踢出 | **立刻停止抓取**，提示用户人工运行 `agent-meituan login --platform <kaidianbao\|waimai>` |
| HTTP `403` / WAF 拦截 / 签名错误 | 目标接口需要 `mtgsig` 但签名未生效 | 确认加签模块已安装；或传 `signer_url` 指向签名服务（`schema_help` 可看 `mtgsig_placement`） |
| 报错缺少 `shop_id` / `poi_id` / `product_id` | 未传单店或单品必填变量 | 先同步 `store` / `project` 获取真实 ID，或改用 `sync_store_batch` 自动遍历 |
| `feedback_summary`、`income` 等返回 HTTP 403（openresty） | 该接口强制校验 `mtgsig`，当前构建无加签能力 | 使用官方发布包（内置加签），或传 `--signer-url` |
| `ros` 返回 0 行或 `code=1001 参数错误` | ROS 接口只接受**单日**窗口，且当天分数尚未生成，跨天/当日都会空 | 默认已改为查**昨天**；其他日期用 `--var start_time_ms=<ms> --var end_time_ms=<ms>`（必须同一天） |
| `income` / `operation_report` 导出轮询超时 | 导出任务限流（60 分钟一次）或必填 `indicators` 未传 | 隔一段时间重试；`operation_report` 传 `--var 'indicators=[...]'`；财务/营业额可先用 `profit`、`voucher` 替代 |
| 外卖接口返回空或提示未授权 | 当前激活账号是经营宝而不是外卖 | 用 `auth_list` 找外卖账号 `profile`，或在提示后请用户 `login --platform waimai` |
| 查询 `income` / `operation_report` 表无数据 | 这类接口是 `download_only: true`（`.xlsx` 原文件） | 查同步返回的 `saved_file` 路径直接交付 `.xlsx` 文件，不用 `db_query` 硬查 |
| `analyze query` / `db_query` 提示语法或只读受限 | `sql` 内包含 `;` 多句或写操作关键字 | 拆成单条 `SELECT`/`WITH` 查询，去掉多余分号与写操作关键字 |
| 提示找不到 `agent-meituan` 命令或环境变量未生效 | 安装 CLI / 导入 Skill 后未重启 AI 宿主进程 | 提示用户**完全退出并重启豆包或当前 AI 工具**；也可临时改用 `%USERPROFILE%\.local\bin\agent-meituan.exe`（Windows）绝对路径执行 |
