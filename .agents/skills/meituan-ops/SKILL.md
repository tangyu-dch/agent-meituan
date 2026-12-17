---
name: meituan-ops
description: >-
  agent-meituan 全流程闭环操作技能（适用于豆包、WorkBuddy、千问、Codex、Claude Code 等任意 AI 客户端）：涵盖项目能力全景、双平台（经营宝 + 外卖）
  23 类数据集、经营门店与套餐关联区分、商品分析、登录态巡检与跨端迁移、自动 mtgsig 加签、多库幂等落库、只读 SQL 多维数据分析、
  统计报表生成、告警巡检与异常自愈闭环，以及 AI 驱动的跨平台原生应用操作。
---

# `agent-meituan` 全流程闭环操作指南（通用 AI 客户端 SOP）

本技能让任意 AI 客户端（豆包、WorkBuddy、千问、Codex、Claude Code 等）完整掌握 **`agent-meituan` 能做什么、已经实现了什么、如何一步步跑通闭环**，并在不越过风控边界的前提下，自动完成“**验活 → 发现配置 → 加签采集 → 文件核验 → 本地 CSV 汇总与 SQL 分析 → 输出统计报表 → 巡检告警**”全链路任务。

> **安装后必读（重启生效）**：无论是首次安装 CLI、导入/更新本 Skill，还是运行 `install.cmd` / `install.ps1` / `install.sh` 完成安装后，**都必须完全退出并重新启动你正在使用的 AI 客户端（桌面端、CLI、IDE 插件或 MCP 客户端）**，新写入的 `PATH`、`AGENT_MEITUAN_CLI` 环境变量、Skill 定义及 MCP 配置才会正式加载生效。

> **先跑自检**：`agent-meituan doctor` 一条命令输出构建信息、是否内置本地加签、签名服务配置、登录会话、规则库/抓取配置是否就位、各客户端 Skill 是否装上。排障从它开始，别猜。退出码 0 正常 / 3 警告 / 2 阻断。

> **技能装在哪、怎么补装**：`agent-meituan skill list` 列出各客户端（豆包、WorkBuddy / CodeBuddy、Qwen Code、千问办公、Codex、Claude Code、通用 `~/.agents/skills`）的技能目录与安装状态；`agent-meituan skill install --client <id|all>` 补装，`agent-meituan skill install --dir <目录>` 装到任意自定义目录。目标目录清单在 `resources/skill-clients.json`，新增客户端只改这个文件。

---

## 一、项目定位：这个项目能做啥、已经实现了什么？

`agent-meituan` 是面向**美团经营宝（`kaidianbao`）**与**美团外卖（`waimai`）**的轻量商家数据采集与分析底座，已经完整实现以下 6 大模块闭环：

1. **人机分离的安全登录态管理（多账号 & 跨端复用）**
   - Skill 调用 CLI 打开系统 Edge / Chrome 的可见窗口；操作人员自行扫码、输入短信验证码、完成人机校验与选店（`login --platform kaidianbao|waimai`），CLI 保存隔离的本地会话。
   - 支持多账号列出/切换（`auth list` / `auth switch`）、本地 TTL 与在线校验（`auth check --warn-before 24`，标准退出码 `0`=正常、`2`=失效需人工重登、`3`=临期预警）。
   - 支持导出/导入与 HTTP 安全推送（`auth export/import`、`auth upload/receive`），可将 Windows 采集的登录态无缝迁移到无头 Linux 服务器（`--no-default-features` 裁剪编译）。
2. **原生防风控 `mtgsig` 自动签名**
   - 加签由商业授权模块提供（官方发布包已内置），自动按接口要求把签名放入 `header` 或 `query`；未安装该模块时会**直接报错拦截**，不会以未签名方式发送（可用 `--signer-url` 指向外部签名服务）。
3. **23 类内置数据集与统一结构化解析**
   - 经营宝 18 类 + 美团外卖 5 类（含评价回复写操作、已下线的 `operation_report`，不是 23 个可用采集接口），内置请求模板、翻页/异步导出轮询逻辑、外卖 `GB18030` CSV 自动转码、JSON Schema 字段映射、**表与字段中文注释**及多方言建表 DDL（可通过 `schema list` / `schema help` 随时自查）。
4. **CSV 默认落盘 + 文件直查分析（无需数据库） & 5 大数据库可选幂等入库**
   - **默认存储方式为 CSV 文件**（`./downloads/<table_name>_<today>.csv`），开箱即用零配置。
   - 新增 **`analyze`（别名 `data` / `csv` / `report`）CLI**：直接针对本地 CSV/JSON 文件进行扫描（`files`）、数值/分组统计汇总（`summary`）、多表 `JOIN`/过滤/排序（`query`，支持只读 SQL 与免 SQL 快捷参数，支持 `--all-dates` 自动合并多天历史文件）以及一键多板块报表生成（`report`），并可直接通过 `--format csv|markdown|json --out <FILE>` 导出成果文件。
   - 如需持久化入库，也可显式指定 `--output db` 写入 **SQLite / PostgreSQL / MySQL / ClickHouse / MongoDB**，并使用 `db init --all`、`db status`、`db query` 查询。
5. **3 种集成形态**
   - **stdio MCP Server**（`agent-meituan mcp`）：给 Antigravity、Claude Desktop、Cursor 等直接调用。
   - **REST API + HTTP `/mcp` Server**（`agent-meituan serve` + `docs/openapi.yaml`）：给 Coze 等平台插件、Web 前端或自定义调度器接入。
   - **结构化 CLI**（`agent-meituan --json ...`）：Skill 编排本机登录、采集、分析和报表流程。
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
2. **Coze 等平台 HTTP 插件模式**（挂载 `docs/openapi.yaml` 指向 `agent-meituan serve`）：
   - `GET /api/v1/profiles` → `POST /api/v1/profiles/{name}/check` → `POST /api/v1/sync` → `POST /api/v1/db/query`（或直连 `POST /mcp` 调用 `data_*` 工具）。
3. **命令行 CLI 模式（最灵活，推荐 AI 客户端直接调度）**：
   - 尽量携带 `--json` 获取结构化结果；
   - 默认按文件采集与分析：`sync` 输出到 `./downloads/*.csv`，接着用 `agent-meituan analyze files|summary|query|report` 对本地 CSV 做灵活筛选、跨表 `JOIN`、汇总与出报表（可 `--out` 保存新文件）。
   - **多账号或预生成导出使用 `jobs` 后台队列**，按下一节操作；不要逐账号阻塞等待导出完成。

### AI 驱动的原生应用操作（RPA）

用户用自然语言描述目标后，AI 在本机 MCP 会话中查看应用当前状态、判断下一步、执行操作并复查结果。不需要预先编写业务 SOP，也不要求把一次性任务做成固定流程。Windows 使用 Microsoft UI Automation，macOS 使用 AX Accessibility，Linux 使用 AT-SPI 读取控件树和操作可访问控件，并可返回窗口截图供视觉判断；不需要桌面壳或额外 GUI。

| MCP 工具 | 用途 |
| :--- | :--- |
| `rpa_windows` | 查看当前可见窗口、标题和进程 ID |
| `rpa_launch` | 启动应用并返回进程 ID、窗口和初始控件树；macOS 使用 `open -a` |
| `rpa_inspect` | 读取指定应用最新的控件树 |
| `rpa_click` | 按最新控件树的控件标识调用可访问控件 |
| `rpa_click_at` | 无障碍控件不可操作时，按最新窗口截图的像素坐标点击 |
| `rpa_type_text` | 在非密码控件中输入文字 |
| `rpa_press_key` | 向当前选定窗口发送单键或快捷键，例如 Enter、Tab、Ctrl+A |
| `rpa_move_mouse` / `rpa_drag` | 移动鼠标或在窗口内拖拽；拖拽要求用户确认 |
| `rpa_scroll` | 对应用窗口或无障碍滚动容器滚动 |
| `rpa_clipboard` | 调用复制快捷键；剪切和粘贴需要用户确认 |
| `rpa_window_action` | 关闭、最小化、最大化或还原窗口 |
| `rpa_wait_for` | 等待指定无障碍控件可见且可用 |
| `rpa_screenshot` | 控件树信息不足时读取当前窗口截图 |
| `rpa_workflow_*` | 可选：录制、校验、编辑和回放需要重复执行的固定流程；支持受限重试和失败恢复 |

#### AI 实时操作循环

1. **选定应用并观察现状**：按用户指定调用 `rpa_launch`，或用 `rpa_windows` 找到已打开的窗口；随后 `rpa_inspect` 查看控件树。只把程序路径和独立参数交给启动工具，不拼接 shell 命令。
2. **根据当前界面决定下一步**：优先用控件树中的控件操作。Windows 使用最近一次检查返回的 `runtime_id`；macOS/Linux 使用 `stable_id`。每次操作后读取工具结果并检查界面变化，再决定是否继续；页面变化后旧标识可能失效，遇到不匹配或多个匹配时重新检查。
3. **必要时使用截图辅助**：控件树信息不足时调用 `rpa_screenshot` 判断可见界面。只有无法通过无障碍控件操作时才考虑 `rpa_click_at`；坐标必须取自刚获取的截图，并以所选窗口截图左上角为原点。macOS/Linux 每次坐标点击都要先取得用户明确确认。点击后重新检查界面。
4. **执行并验证目标**：目标清楚时可直接进行普通导航、筛选和草稿填写；不要为了临时任务先制作固定工作流。操作完成后检查最终界面或结果，并简要告诉用户完成了什么、哪些步骤失败、是否还需人工处理。

**确认边界与限制：**

- 发送、提交、删除、购买、支付、退款、改价、上下架等有外部影响的操作，先展示目标和完整内容，取得用户明确确认后再执行；只有确认发生在当前对话且目标/内容未变化，才可在运行时要求时传 `user_confirmed=true`。
- 可能触发提交或删除的 Enter、Delete、Backspace，拖拽、剪切/粘贴，以及关闭或最小化窗口，执行前确认具体目标和影响；普通导航快捷键无需额外确认。密码、验证码等由用户本人输入，不从界面读取或回传密码控件内容；运行时拒绝密码控件输入。
- 控件树只返回可访问的非密码文本，单控件最多 2000 字符；只读取完成当前任务所需的信息。窗口关闭、权限不足、无障碍树不可用或截图失败时停止并报告，不静默重试有副作用的操作。
- Windows 截图坐标点击限制在选定窗口边界内，并要求命中控件仍属于该应用进程。macOS/Linux 坐标点击要求应用处于前台并限制在窗口截图区域内。macOS 需由用户授予辅助功能权限；截图还需屏幕录制权限。Linux 需要桌面会话运行 AT-SPI；Wayland 支持取决于桌面环境和输入后端。权限只能由用户本人授予。
- RPA 只控制运行 CLI/MCP 的同一台交互式桌面会话；远端或无人登录的服务不能操作用户电脑桌面。浏览器页面优先使用已有结构化 API / 数据集；用户要求操作真实界面时再用 UI RPA。

#### 可选：保存重复任务

只有用户明确希望复用固定步骤时，才用 `rpa_workflow_record_start` / `rpa_workflow_record_stop` 录制并保存流程。录制会清空输入文字并移除一次性确认标志；保存前需补齐输入内容，再用 `rpa_workflow_editor` 编辑、`rpa_workflow_validate` 校验、`rpa_workflow_run` 回放。失败恢复可配置，但自动重试只允许读取、等待和截图等观察动作；回放时每个动作仍受原有确认规则约束。界面变化后先重新检查定位和结果，不要盲目重放。

### 高效采集与多账号流水线

适用于多个账号、收益 Excel / 外卖导出等需要预生成文件的任务。先用 `jobs --help` 确认已安装版本支持；后台服务与调用端应使用同一版本 CLI。

1. 明确每个账号的业务日期、品牌和门店范围；用 `schema help` 确认变量，只选择本次需要的数据集。常规分页保持全量；提高效率不能使用 `first_page` 或截断页数。
2. 启动或复用独立常驻服务 `agent-meituan serve --listen 127.0.0.1:8787 --token <TOKEN> --h5guard-js --download-dir ./downloads`。由宿主提供后台进程管理，避免阻塞当前对话；Windows 启动辅助进程使用隐藏窗口。登录小窗口不负责启动或停止该服务。用受控环境变量 `AGENT_MEITUAN_API_TOKEN` 向 `jobs` 提供相同 Token，不将真实 Token 写入计划、报告或回复。
3. 写入 JSON 计划，然后 `agent-meituan jobs submit --plan ./plan.json`。提交立即返回 `job.id`；同一账号已有运行任务时查询原任务，不重复提交。
4. 常规数据按账号顺序采集；每个账号的导出任务会提前提交，在等待预生成期间继续采集其他数据集和下一个账号。账号全部目标完成后立即生成其独立概览，并与后续账号采集并行；不要等所有账号结束后才分析第一家。后台限制同时分析为 2、实际网络并发为 4，轮询等待不占网络并发；尊重上游限流，不能靠并发绕过。
5. 每隔约 10–30 秒执行 `agent-meituan jobs status <ID>`（轮询周期可配置），读取各账号和目标的 `status`、`polls`、`next_poll_at`、`report_file` 与采集 `result`。等待期间可执行其他独立工作；不要在一个 shell 中不断长时间 sleep，也不要高频查询。已有账号 `completed` 时立即读取其报告/文件并开始品牌、经营名单筛选与数据分析。
6. 队列输出隔离在 `<download-dir>/.jobs/<ID>/accounts/<PROFILE>/target-<N>/`，从状态返回的具体文件路径读取，禁止扫描共享 downloads 根目录混入其他账号/批次。自动 `report.json` / `report.md` 默认是文件概览；计划提供 `store_scope` 时按名单筛选，并列出纳入/排除范围。未提供名单时不能直接当最终经营日报。只有 XLSX 时返回下载结果和提示，由具备表格读取能力的宿主继续分析；不能声称已自动解析 Excel。
7. `waiting_export` 表示已提交、等待生成，不表示无数据。超时/重启后，先 `jobs status` 再 `jobs resume <ID>`，使用保存的 taskId / 文件匹配条件继续查询；已成功目标跳过。`jobs cancel <ID>` 只停止本地执行，上游已提交生成可能继续。服务关闭后任务不会自行运行，重启服务并显式恢复；重启前后的请求业务日期已冻结。
8. 提交响应丢失会标记为结果未知，恢复会阻止再次预生成；先在上游下载管理核实，不能自动重试非幂等提交。缺 taskId / 限流也不会拿任意历史报表充当当前日期。失败、待生成、二进制未解析应明确列出；不把部分数据包装成完整结果。

示例计划（账号、日期和数据集按实际替换；`date` 只控制报告筛选，不替代请求中的 `vars`）：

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

`jobs list` 可发现已有任务。REST 等价接口是 `POST/GET /api/v1/jobs`、`GET /api/v1/jobs/<ID>`、`POST /api/v1/jobs/<ID>/cancel|resume`；同样携带服务 Bearer Token。当前 stdio MCP 的 `sync_dataset` 仍为等待完成模式，后台队列需通过 CLI 或 REST 使用，不猜造 MCP 工具名。

---

## 三、23 类内置数据集全清单与原始 JSON 配置（不猜名字、按需选取）

> **抓取原理与原始配置读取**：所有数据集的完整抓取配置（包括目标 URL、HTTP 方法、请求头/请求体模板、`mtgsig` 签名位置、分页/异步导出轮询规则、变量字典 `vars.json` 及字段解析路径）已全部随包保存在 **`resources/schemas/*.json`**（与本 `SKILL.md` 同级目录下，如 `resources/schemas/store.json`、`resources/schemas/waimai_store.json`、`resources/schemas/vars.json`）。  
> AI 可直接读取这些 `.json` 文件理解具体如何抓取，也可通过 CLI/MCP 实时查询：
> - `agent-meituan schema show <dataset> --raw`（查看完整原始 JSON 配置）
> - `agent-meituan --json schema help <dataset>`（查看必填变量、请求预览与建表结构）
>
> **签名规则（重要）**：所有请求**默认自动携带 `mtgsig`**——即使下表标"无"，CLI 也会签名（服务端忽略多余签名，实测不影响）。下表的 `mtgsig` 列仅说明该接口的真实签名位置（header / query）。只有显式 `--signer-url` 或 schema 里钉死签名值时才不自动签；签名缺失不会再"裸发"，会直接报错。

### A. 美团经营宝（`channel: kaidianbao`，18 类）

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
| `income` | `income_details` | export/POST | query | 无（**注意 60 分钟限流**） | 收益明细异步导出（**`download_only: true`**，保存 `.xlsx` 原文件）。已有任务使用 `jobs resume` 继续查询；限流或缺 taskId 时明确报错，不自动复用日期未经核实的历史文件；轮询超时≠没数据。默认等待约 5 分钟（`poll_interval_ms` 2000 × `max_polls` 150），可用 `AGENT_MEITUAN_EXPORT_MAX_POLLS` / `AGENT_MEITUAN_EXPORT_POLL_MS` 临时放宽 |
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

### 第 0 步：环境自检

开始取数或分析前执行 `agent-meituan --json doctor`。退出码 `0` 正常、`3` 有警告、`2` 有阻断。检查构建、可选 Python/pip、本地加签、会话、规则与技能安装状态。

CSV/JSON 解析、SQL 汇总和 Markdown/JSON/CSV 报表由 Rust CLI 原生完成，无需 Python。CLI 可发现 XLSX/XLS 文件，但不会解析其工作表；将原文件交给宿主表格工具，或用外部工具转换为字段正确的 CSV/JSON 后分析。不能将“下载成功”描述成“Excel 分析完成”。

Python、pandas、openpyxl、matplotlib 仅是外部 Excel 分析和绘图的可选方案。仅在当前任务确实需要且宿主无对应能力时准备这些工具；缺 Python 不阻止原生 CSV/JSON 分析。若采用 Python，依赖安装到实际使用的解释器中。

### 第 1 步：账号与会话验活（人工边界保护）
- 先执行 `auth_list` 与 `auth_check`（建议 `warn_before=24`）。
- **遇到 `valid=false` / `exit_code=2` / `session_expired=true`**：
  - **立即停止抓数**，绝不尝试自动过验证码/滑块/拼假签名。
  - 引导用户在本地运行对应平台登录命令后继续：
    - 经营宝：`agent-meituan login --platform kaidianbao`
    - 美团外卖：`agent-meituan login --platform waimai`
- 若存在多个账号（如同时有经营宝和外卖账号），切换 `--profile <账号名>` 再抓对应渠道数据；若运行在无头 Linux 服务器，提示用户在可见浏览器环境完成登录后通过 `auth upload` / `auth receive` 或 `auth export` / `auth import` 同步会话。

### 第 2 步：参数自发现与建表就绪
- 需要了解字段含义、必填 `--var`、默认输出或建表语句时，先调用 `schema_help`（或 `agent-meituan schema show <dataset> --json`）。
- 首次初始化全量表结构（CLI 可跑 `agent-meituan db init --all --backend sqlite`）。

### 第 3 步：分层联动采集（默认存为 CSV 文件）
- 优先让数据落为 `./downloads/*.csv`（CLI 与 MCP 的默认模式；除非用户明确要求写数据库才加 `--output db`）：
  - **按获取方式控制日期跨度**：普通 `fetch_mode: api` 的 HTTP 直取每次只请求**单个自然日**。用户需要多日数据时，按日期逐天发起请求，确认每天完成后再合并分析；不要把 30 天日期范围一次塞进直取请求。`fetch_mode: download` / `export` 这类文件下载或异步导出，每次最多允许**一个月**的日期范围；超过一个月就按月拆分。若具体数据集另有更严格限制（例如 `ros` 只支持单日且通常查昨天），遵守更严格规则。设置 `begin_date` / `end_date`、`start_time_ms` / `end_time_ms` 等变量时，先通过 `schema_help` 核对该数据集使用的日期参数和格式。
  1. **多店状态与档案联动**：调用 `sync_store_batch`（先拉 `store`/`waimai_store` 自动过滤 `-1`，再遍历 `poi_id` 批量抓 `store_detail`、`store_status`、`feedback_summary` 等并落成 CSV）。**支持断点续传**：已完成的 `(门店,数据集)` 组合记在 `downloads/.batch_state/`，中断后重跑会自动跳过；要整批重来传 `reset=true`。
  2. **团购商品与门店关联联动**：先 `sync project`，再通过 `analyze query --dataset project` 取 `product_id` 传给 `sync_dataset(dataset="project_stores", vars={"product_id": "..."})`。`project_stores` 仅表示套餐适用关系，不能扩充经营日报的门店名单，也不能据此分摊销售或收益。
  3. **经营/评价/消息/财务/外卖**：按需同步 `ros`、`flow_core`、`special_groupon_flow`、`feedback`、`dianping_feedback`、`message`、`voucher`、`profit` 及外卖 `waimai_store`、`waimai_order`、`waimai_feedback`、`waimai_report_risk`。
  4. **二进制 Excel 下载类**：`income`、`operation_report`、`waimai_finance` 为 `download_only: true`，执行后会把 `.xlsx` 原文件保存到 `downloads` 目录，直接向用户返回文件路径。

### 第 4 步：文件清单与数据量自检
- 采集完立即调用 `data_files` 或运行：
  ```powershell
  agent-meituan --json analyze files --dir ./downloads
  ```
  确认目标 CSV 文件是否生成、行数是否大于 0、表名（如 `stores`、`store_statuses`、`store_ros`、`profit_details`）与列名是否齐备；不要直接把几万字原始 CSV 原文塞进对话上下文，先用第 5 步聚合压缩后再读。

### 缓存治理（每次取数前后各查一次，超 10G 或超一年必须清）

> 默认落盘是 CSV，任务跑久了 `downloads` 会涨到几十 GB，拖慢分析、占满磁盘。“数据可再生、配置不可再生”——清理只针对落盘数据，登录态、规则库、数据库、断点续传状态一律不碰。

1. **每轮任务开始前查一次，结束后再查一次**：

   ```powershell
   agent-meituan cache status                     # 默认查 ./downloads，阈值 10G / 365 天
   agent-meituan cache status --dir ./downloads --dir D:\meituan-data   # 多个目录分别统计
   agent-meituan --json cache status              # 机器可读，便于判断是否触发
   ```

2. **触发清理的判定（任一成立就要清）**：缓存总量 **> 10 GB**；或存在最后修改时间 **> 365 天** 的文件。`status` 输出里的 `needs_cleanup` 就是这条结论，不要自己另算一遍。

3. **清理必须两步走，不能直接删**：

   ```powershell
   agent-meituan cache clean                      # 演练：只列清单和预计释放量，不删任何东西
   agent-meituan cache clean --yes                # 用户确认后才真删
   ```

   先把演练清单（哪几个文件、多少天、合计释放多少）告诉用户；用户同意后再执行 `--yes`。

4. **阈值可覆盖**：客户有留存规定时按客户规定替换默认值，例如只保留 180 天：

   ```powershell
   agent-meituan cache clean --max-age-days 180 --yes
   agent-meituan cache clean --max-size 50G --yes    # 大客户数据盘更宽松时
   ```

5. **永远不要手工删**：`session.json`（登录态）、`rules.json`（业务规则库）、`*.db`（数据库）、`downloads\.batch_state\`（批量断点续传状态）。工具的清理已内置保护，不要用 `rm` / `del` / 资源管理器绕过去，也不要为了“腾地方”删这几类文件。

6. **回报结论要带数字**：清理前总量 → 清理后总量 → 释放了多少、涉及几个文件。只说“清理完成”没有信息量。

### 版本更新（只检查，不擅自替换）

工具本身会迭代（新数据集、抓包配置修正）。AI 可以查版本，但**不能替用户执行替换**——替换会重启工具链，属于用户决策。

```powershell
agent-meituan update --check       # 只报告：当前版本 / 远端版本 / 是否有新版
agent-meituan update               # 演练：列出将替换与将保留的内容，不动文件
agent-meituan update --yes         # 用户明确同意后才执行
```

- 更新只替换三样：可执行文件、`resources/schemas`（抓取配置）、`SKILL.md`；**规则库 `rules.json`、`rules.local*.json`、`session.json`、`*.db`、`downloads` 全部保留**，不需要重新登录、不需要重新配规则。
- 用户担心装了新版反而不能用时，用 `--version <tag>` 固定版本 / 回退。
- 更新完成后提醒用户跑一次 `agent-meituan doctor`（加签 / 会话 / 规则库一次看清）。
- 报错里出现 `SIGNER_MODULE_MISSING` 时不要自己想办法绕过，说明当前二进制不含加签模块，建议用 `update --yes` 换官方发布包。

### 数据完整性红线（防漏页、防静默截断）

> 取数最大的坑不是"报错"，而是"看起来成功、其实少了一半"。以下 8 条是硬约束，出报表前必须逐条过。

1. **`--first-page` 只能用于验活**。它的真实语义是"只取第 1 页"，历史上大部分"数据不全"都源自正式取数时误加了它。正式采集一律不加。
2. **翻页默认全自动**。schema 里 `max_pages: 0` 表示"一直翻到服务端说没有为止"（内部安全上限 400 页）。不要再用 `--max-pages 20` 这类手工限页。
3. **抓完自动对账**。上游返回 `total` 大于实际行数时，stderr 会打印 `warn: 数据可能不完整 — 上游 total=X，实际拉到 Y 行`。看到这条必须重跑（或分日期切片重拉），不能直接拿 CSV 出结论。
4. **评价类必须全量拉再本地过滤**。`feedback` / `dianping_feedback` 的 `start_time` / `end_time` 服务端会忽略，传了也返回全量；因此"要上周差评"的做法是：全量拉 → 本地按评价时间 + 星级筛。`poi_id=-1` 会直接报 `1001 poiId错误`，必须逐店真实 ID 拉。
5. **逐店循环要核对行数**。多店批量时，总行数应约等于各店行数之和；某家为 0 或明显偏少就单独重跑那一家，不要当成"这家没数据"。
6. **已知 total 语义例外：`message`**。它的 `total` 统计的是折叠进卡片的明细条数（`collapseCnt`），远大于列表行数，属正常现象；该 schema 已移除 total 对账，用 `end` 标志判断结束。
7. **落库/落 CSV 靠 `key_fields` 去重**。CLI 现在写 CSV 时已自动按主键去重并打印 `note: 去重 N 行`；如手工分析历史文件，仍需自行去重。
8. **导出类复用已知任务，不反复预生成**。`income` / 外卖导出先用 `jobs list/status` 查已有任务，恢复时使用原 taskId；命中限流时保留失败状态，不自动取最近历史文件。手动复用历史报表前必须核实账号、类型和业务日期。轮询超时≠没数据，应恢复查询；`operation_report` 已下线，不要再用。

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
agent-meituan --json analyze query --input t=./downloads/xxx.csv --sql "SELECT COUNT(*) FROM t"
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


### 口径规则：只认规则库（唯一来源，不按记忆算）

所有业务口径——三分类、规格达标线、品牌例外、四层金额、评价好差评、门店范围、红线、问法路由——都定义在 `resources/rules.json`。本文件不再重复口径正文，出数前先读规则、按规则算。

```powershell
agent-meituan rules list                     # 总览：分类阈值 + 品牌口径 + 问法类型
agent-meituan rules show --brand <品牌>        # 某品牌生效口径（自动合并默认规则）
agent-meituan rules show --json              # 完整规则库（含 metrics / red_lines）
agent-meituan rules detect                   # 当前账号实际登录了哪些品牌（读最新门店档案 CSV）
agent-meituan rules intent "今天蛋糕卖了多少"    # 问法路由：命中哪个意图、拉哪些数据集、什么步骤
agent-meituan rules classify --brand <品牌> --input <CSV> --column project_name   # 商品三分类
agent-meituan rules path                     # 规则库在哪、扩展规则放哪、怎么写
agent-meituan rules check                    # 改过规则后自检
```

硬性要求：

1. 品牌没确定就先 `rules detect` 或问用户，**不能把账号 Profile 名当品牌名**；门店是否计入按 `classification.scope_rule` 与 `scope_notes`。
2. 金额四层（售卖 / 核销 / 应得 / 到账）按 `metrics.layers` 分别取，命名遵守 `metrics.naming_red_line`，替代关系见 `metrics.forbidden_substitutions`。
3. 好差评按 `review.rule`（`score > 3.5` 记好评）；`feedback` / `dianping_feedback` 的 start_time / end_time 服务端会忽略，需全量拉回本地按 `add_time` + `score` 筛。
4. 交易粒度、退订、状态码看 `metrics.trade_notes`；导出与解析的坑看 `metrics.ops_notes`（report_date、到账滞后、income 轮询、xlsx dimension）。
5. `red_lines` 任意一条命中，宁可回答「未取得」，也不要用相邻口径凑数。

### 扩展规则：换品牌、加口径、临时特例都不改代码

规则库分两层——**基础库**随包发布、升级时整体替换；**扩展库**放在用户目录，升级不会覆盖：

- 位置：`%APPDATA%\agent-meituan\rules.local.json`（macOS / Linux 为 `~/.config/agent-meituan/rules.local.json`），`agent-meituan rules path` 会打印真实路径并提示写法。
- 也可用环境变量 `AGENT_MEITUAN_RULES_OVERLAY=<文件>` 临时指定；`AGENT_MEITUAN_RULES_FILE` 是整体替换基础库，仅调试用。
- 只写要新增或要改的部分，模板见随包 `resources/rules.local.example.json`：
  - 对象 → 逐字段覆盖，没写的字段保持不变；
  - 品牌数组按 `name` 匹配、问法数组按 `id` 匹配，同名只覆盖写了字段，新名字直接追加；
  - 字符串数组做并集去重（往 `global_cake_keywords` 里加一个关键字即可）。
- 改完先 `rules check`，再用 `rules show --brand <品牌>` 或 `rules intent "..."` 验证；不需要重新编译，也不需要改本文件。

### 蛋糕品类识别（规则在规则库，别手写复刻）

分类顺序全部来自 `classification`：先排代金券（`voucher_keywords`）→ 再看全品牌 `global_cake_keywords` 与品牌专属 `cake_keywords` 例外 → 再比 `spec_thresholds`（寸≥4、杯≥6、磅≥1、号≥4）→ 其余归烘焙品。计数注意看 `classification.count_notes`。批量判断直接跑 `agent-meituan rules classify --brand <品牌> --input <CSV> --column project_name`，不要把规则抄进脚本。

### 门店商品明细与可执行查询

`voucher` 现保留 `order_no`、`product_id`、`project_name`、`verify_poi_id`、`verify_poi_name`、`verify_time`。商品 ID 优先取完整 `longDealId`，短 `dealId` 可能为负数，不能直接拿它与套餐目录关联。旧 CSV 不含新列时，重新采集或从保留的原始响应本地重解析，不猜名称。

默认 CSV 工作流可直接使用新增字段；已有 SQL 数据库的旧 `voucher_sales` 表不会自动加列，写入前先核验表结构并安排显式迁移，或使用新表名导入。不要删除旧库来处理缺列问题。

以下使用内存 SQLite `analyze query`。先将名单显式注册为 `scope`，交易 CSV 注册为 `voucher_sales`；将 `PROFILE` 替换为目标账号，并检查 `buy_time` 的单位。本例是北京时间 2026-12-08 的 Unix 秒购买窗口，仅用于售卖分析：

```powershell
agent-meituan analyze query --input scope=./store_scope.csv --input voucher_sales=./downloads/account_voucher_sales_2026-12-09.csv --sql "SELECT v.verify_poi_id, MAX(v.verify_poi_name) AS store_name, v.product_id, MAX(v.project_name) AS project_name, COUNT(*) AS sale_records, ROUND(SUM(v.sale_price - v.refund_money), 2) AS net_sale FROM voucher_sales v WHERE v.account_profile = 'PROFILE' AND CAST(v.buy_time AS INTEGER) >= 1796659200 AND CAST(v.buy_time AS INTEGER) < 1796745600 AND EXISTS (SELECT 1 FROM scope s WHERE s.account_profile = v.account_profile AND s.poi_id = v.verify_poi_id AND s.include_report = 1) GROUP BY v.verify_poi_id, v.product_id" --format csv --out ./store_product_sales.csv
```

- 将 `EXISTS` 换成 `NOT EXISTS` 可列名单外/未知归属交易，不能将这些行直接删除。`verify_poi_id` 是核销归属，未核销的购买可能无门店，不等于没有销量。
- 需要“适用套餐”时，按账号和 `product_id` 连接 `project_stores` 与 `projects`，按门店/套餐去重，输出“适用套餐名称”，不计算销量或收益。`project_stores` 不能直接 JOIN 交易后累加金额，否则一券会被所有适用门店重复计算。
- 需要“门店×商品×核销收益”时，使用核实后的收益明细，按实际收益/核销日期及经营名单过滤，再按账号、`store_external_id`、`project_external_id` 分组，输出 `store_name`、`project_name`、核销数量、`merchant_income`；不要用购买窗口或 `settle_price` 冒充核销收益。`income` 默认下载 XLSX，需读取正确工作表或转换字段后分析，不能假定已自动入库。
- 商品目录代表当前配置，交易自带名称代表当时记录。缺名称时可按完整项目 ID 辅助匹配并注明“目录补充”；不能只按商品名模糊匹配，更不能把所有适用套餐当成该门店已经售出的商品。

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

4. **经营宝收益、售卖和退款分别汇总**
```sql
-- 仅适用于 merchant_income/customer_paid 已带冲正符号的收益流水；
-- 先限定账号、业务日期和经营名单。退款金额是单列披露，不再从已冲正净额重复扣减。
WITH order_rollup AS (
  SELECT
    account_profile, order_no,
    MAX(CASE WHEN transaction_type LIKE '%退%' OR merchant_refund > 0 OR merchant_income < 0 THEN 1 ELSE 0 END) AS has_refund,
    SUM(customer_paid) AS net_customer_paid,
    SUM(merchant_income) AS net_merchant_income,
    SUM(merchant_refund) AS refund_amt
  FROM income_details
  GROUP BY account_profile, order_no
)
SELECT
  COUNT(*) AS distinct_orders,
  SUM(CASE WHEN has_refund = 0 AND net_merchant_income > 0 THEN 1 ELSE 0 END) AS no_refund_orders,
  SUM(CASE WHEN has_refund = 1 AND net_merchant_income > 0 THEN 1 ELSE 0 END) AS refund_with_balance_orders,
  SUM(CASE WHEN has_refund = 1 THEN 1 ELSE 0 END) AS refunded_orders,
  ROUND(SUM(net_customer_paid), 2) AS net_customer_paid,
  ROUND(SUM(net_merchant_income), 2) AS net_merchant_income,
  ROUND(SUM(refund_amt), 2) AS total_refund_amt
FROM order_rollup
```
```sql
-- voucher_sales：仅售卖口径；先按购买日期和名单筛选，结果不代表核销收益或独立订单：
SELECT
  COUNT(*) AS total_vouchers,
  SUM(CASE WHEN status != 4 AND refund_money = 0 THEN 1 ELSE 0 END) AS no_refund_vouchers,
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
2. **核心 KPI 总览表**：仅列已有且口径明确的指标；售卖记录/独立订单/核销数量、售卖额/财务售价/顾客实付/商家应得分别命名，缺失项标明未取得，不互相替代。
3. **分维度统计明细表**：按门店 / 日期 / 城市 / 商品或套餐的对齐表格（金额保留两位小数，比率标明 `%`），另列范围外与归属未知交易；注明商品名来自交易还是适用套餐目录。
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
| `income` 导出轮询超时 | 异步任务未完成或限流，不能视为成功 | 查同账号任务记录，核验已完成文件的类型和业务日期；`profit` 可提供财务汇总，`voucher` 只能提供售卖分析，不能替代核销收益；已下线的 `operation_report` 不重试 |
| 外卖接口返回空或提示未授权 | 当前激活账号是经营宝而不是外卖 | 用 `auth_list` 找外卖账号 `profile`，或在提示后请用户 `login --platform waimai` |
| 查询 `income` / `operation_report` 表无数据 | 这类接口是 `download_only: true`（`.xlsx` 原文件） | 查同步返回的 `saved_file` 路径直接交付 `.xlsx` 文件，不用 `db_query` 硬查 |
| `analyze query` / `db_query` 提示语法或只读受限 | `sql` 内包含 `;` 多句或写操作关键字 | 拆成单条 `SELECT`/`WITH` 查询，去掉多余分号与写操作关键字 |
| 不确定是缺加签、缺会话还是缺资源 | 直接跑 `agent-meituan doctor`，按 FAIL 项处理 |
| 提示找不到 `agent-meituan` 命令或环境变量未生效 | 安装 CLI / 导入 Skill 后未重启 AI 宿主进程 | 提示用户**完全退出并重启当前 AI 客户端**；也可临时改用 `%USERPROFILE%\.local\bin\agent-meituan.exe`（Windows）绝对路径执行 |
| `jobs list/status` 报 `10061` 连接被拒 | 本地 `127.0.0.1:8787` 后台服务未启动 | 先 `agent-meituan serve --listen 127.0.0.1:8787 --token <TOKEN> --download-dir ./downloads` 起服务再用 jobs；单账号直连采集不依赖该服务 |
| `openpyxl` 读 `.xlsx` 行数明显偏少、漏读尾部 | 文件维度声明错误（`dimension` 被写成极小范围） | 加载后先 `ws.reset_dimensions()` 再迭代；或改用 Excel COM 解析，不要按旧 `max_row` 截断 |



### 报表范围、内存和任务保留

- 最终品牌报表先确认经营名单。使用 `agent-meituan analyze report --dir ./downloads --input stores=./downloads/stores.csv --input store_scope=./scope.csv --out ./report.md`；提供显式输入时列全本次要分析的业务表。`scope.csv` 列为 `poi_id,store_name,brand_name,include_report`，填写门店完整名称；`include_report` 默认 true，false/0 排除；提供 `brand_name` 时完整门店名还必须包含品牌名。关联套餐覆盖门店不能自动算作经营门店。
- 后台计划可添加 `store_scope` 数组，每项另带 `profile`。提供名单后每个账号都必须有条目；只做该账号范围内筛选。JSON/Markdown 报告展示纳入和排除门店，缺门店标识的数据表明确排除，不能充当全品牌汇总。名单缺少 `brand_name` 时只有人工名单筛选，不会推断品牌。
- 报表按门店 ID 或全名匹配；`profit_details.item_name` 可按门店全名匹配，其他表的商品名不能作为门店名。无核销门店的未消费券可能被排除，不能将筛选后券额称作全部购买销售额。
- 单个分析文件默认最多 64 MiB；可用 `AGENT_MEITUAN_MAX_ANALYSIS_BYTES` 配置字节数。超过限制先拆分或过滤；该限制是原始文件大小，并非总进程内存保证。
- `cache clean` 保护 `.jobs` 的状态、checkpoint 和报告。独立执行 `jobs prune --older-than-days 30` 预览，确认范围后 `jobs prune --older-than-days 30 --yes`。仅清理超过保留期的 completed/cancelled 任务，正在执行、失败和中断任务保留用于恢复。该命令连接常驻服务，不是自动定时删除。
