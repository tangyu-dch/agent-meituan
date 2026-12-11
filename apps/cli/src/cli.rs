use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use meituan_session::{AccountPlatform, DEFAULT_SUCCESS_PREFIX};

#[derive(Debug, Parser)]
#[command(
    name = "agent-meituan",
    version,
    about = "Lightweight Meituan merchant CLI with manual WebView2/browser login and portable Linux session reuse"
)]
pub struct Cli {
    /// Account profile name for multi-store/multi-account isolation (default: active account name)
    #[arg(short = 'p', long, global = true, env = "AGENT_MEITUAN_PROFILE")]
    pub profile: Option<String>,

    /// Custom path to the session JSON file (overrides --profile and default data directory)
    #[arg(long, global = true, env = "AGENT_MEITUAN_SESSION")]
    pub session_file: Option<PathBuf>,

    /// Emit machine-readable JSON output
    #[arg(long, global = true)]
    pub json: bool,

    /// Notification webhook URL(s) for alerts (WeCom, DingTalk, Feishu, or generic HTTP POST; repeatable)
    #[arg(
        long = "notify-webhook",
        global = true,
        env = "AGENT_MEITUAN_NOTIFY_WEBHOOK",
        value_delimiter = ',',
        value_name = "URL"
    )]
    pub notify_webhooks: Vec<String>,

    /// Notification channel formatter (auto-detects from URL by default)
    #[arg(
        long = "notify-channel",
        global = true,
        value_enum,
        default_value_t = NotifyChannelArg::Auto,
        env = "AGENT_MEITUAN_NOTIFY_CHANNEL"
    )]
    pub notify_channel: NotifyChannelArg,

    /// Optional signing secret for DingTalk / Feishu webhook bots
    #[arg(
        long = "notify-secret",
        global = true,
        env = "AGENT_MEITUAN_NOTIFY_SECRET"
    )]
    pub notify_secret: Option<String>,

    /// When to send notifications (default: failure)
    #[arg(
        long = "notify-on",
        global = true,
        value_enum,
        default_value_t = NotifyOnArg::Failure,
        env = "AGENT_MEITUAN_NOTIFY_ON"
    )]
    pub notify_on: NotifyOnArg,

    /// Optional @mention mobile numbers or '@all' for WeCom / DingTalk alerts
    #[arg(
        long = "notify-at",
        global = true,
        env = "AGENT_MEITUAN_NOTIFY_AT",
        value_delimiter = ','
    )]
    pub notify_at: Vec<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum NotifyChannelArg {
    Auto,
    Wecom,
    Dingtalk,
    Feishu,
    Webhook,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum NotifyOnArg {
    Failure,
    Session,
    Success,
    All,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Open a WebView2 window on Windows for manual login (or external Edge/Chrome)
    Login(LoginArgs),

    /// Manage and transfer portable session state and named profiles
    Auth(AuthArgs),

    /// Send an authenticated HTTP request using the stored session cookies
    Request(RequestArgs),

    /// Fetch or import Meituan datasets and store them in SQLite/Postgres/MySQL/ClickHouse/MongoDB
    Sync(Box<SyncArgs>),

    /// Submit and inspect background multi-account collection and analysis jobs
    Jobs(JobsArgs),

    /// Initialize or inspect database tables/collections across storage backends
    Db(DbArgs),

    /// Analyze, filter, aggregate, SQL-query, and report directly on CSV/JSON files (default ./downloads)
    #[command(aliases = ["data", "csv", "report"])]
    Analyze(AnalyzeArgs),

    /// Inspect and validate scraping type configurations, field schemas, placeholders, and DDL
    #[command(aliases = ["schemas", "config", "target"])]
    Schema(SchemaArgs),

    /// Show detected local Edge/Chrome browser executable paths
    Browser,

    /// Start the REST API and HTTP MCP server (also used by the Tauri desktop app)
    Serve(Box<ServeArgs>),

    /// Run a Model Context Protocol (MCP) stdio JSON-RPC server for AI agents
    Mcp(Box<McpArgs>),

    /// Smoke-test every dataset in one shot: rows / elapsed / status per dataset
    #[command(alias = "selftests")]
    Selftest(SelftestArgs),

    /// 规则库：查看分类/品牌/金额口径，识别已登录品牌，按规则给商品分类，问法路由到执行步骤
    #[command(aliases = ["brand"])]
    Rules(RulesArgs),

    /// 把 Skill 装到各家 AI 客户端（豆包 / WorkBuddy / 千问 / Codex / Claude 等）
    Skill(SkillArgs),

    /// 自检：加签能力 / 登录会话 / 规则库 / 客户端 Skill 一次看清
    Doctor(DoctorArgs),

    /// 缓存治理：看下载数据占了多少盘，按「超过 10G 或超过一年」清理
    Cache(CacheArgs),

    /// 自更新：从 GitHub 拉当前平台的包，只替换程序 / 抓取配置 / SKILL.md，规则库与会话不动
    Update(UpdateArgs),
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// 只检查有没有新版本，不下载、不改动
    #[arg(long)]
    pub check: bool,

    /// 真正执行替换（不加只演练，列出将被替换/保留的内容）
    #[arg(long = "yes")]
    pub yes: bool,

    /// 与远端同版本也强制覆盖重装
    #[arg(long)]
    pub force: bool,

    /// 指定发版 tag（默认取最新一次发布），如 v0.3.3
    #[arg(long = "tag", visible_alias = "version")]
    pub tag: Option<String>,

    /// 不更新 resources/schemas 抓取配置
    #[arg(long)]
    pub no_schemas: bool,

    /// 不刷新各 AI 客户端的技能目录
    #[arg(long)]
    pub no_skill: bool,

    /// 覆盖发布仓库（fork / 内网镜像），默认 tangyu-dch/agent-meituan
    #[arg(long)]
    pub repo: Option<String>,
}

#[derive(Debug, Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    pub command: CacheCommand,
}

#[derive(Debug, Subcommand)]
pub enum CacheCommand {
    /// 统计各目录体积、文件数与最老文件年龄（不做任何删除）
    Status(CacheStatusArgs),
    /// 清理：超龄（默认 365 天）删除，总量超阈值（默认 10G）从最老的删到阈值以下；默认演练
    Clean(CacheCleanArgs),
}

#[derive(Debug, Args)]
pub struct CacheStatusArgs {
    /// 要检查的目录，可重复传；默认 ./downloads
    #[arg(long = "dir", default_value = "./downloads")]
    pub dirs: Vec<String>,

    /// 体积上限，如 10G / 512M
    #[arg(long, default_value = "10G")]
    pub max_size: String,

    /// 文件年龄上限（天）
    #[arg(long, default_value_t = 365)]
    pub max_age_days: u64,
}

#[derive(Debug, Args)]
pub struct CacheCleanArgs {
    /// 要清理的目录，可重复传；默认 ./downloads
    #[arg(long = "dir", default_value = "./downloads")]
    pub dirs: Vec<String>,

    /// 体积上限，如 10G / 512M
    #[arg(long, default_value = "10G")]
    pub max_size: String,

    /// 文件年龄上限（天）
    #[arg(long, default_value_t = 365)]
    pub max_age_days: u64,

    /// 演练：只列出要删的文件（默认行为，写上更直观）
    #[arg(long)]
    pub dry_run: bool,

    /// 真正执行删除（不加此参数一律只演练）
    #[arg(long = "yes")]
    pub confirm: bool,
}

#[derive(Debug, Args)]
pub struct DoctorArgs {
    /// 预留：目前只做本地检查，不联网
    #[arg(long, hide = true)]
    pub online: bool,
}

#[derive(Debug, Args)]
pub struct SkillArgs {
    #[command(subcommand)]
    pub command: SkillCommand,
}

#[derive(Debug, Subcommand)]
pub enum SkillCommand {
    /// 列出注册表里的客户端、它们的技能目录，以及是否已安装
    List,

    /// 安装 SKILL.md + 规则库 + 抓取配置到客户端技能目录
    Install {
        /// 客户端 id 或名字，逗号分隔，或 all（默认 all = 所有已检测到的客户端）
        #[arg(long, default_value = "all")]
        client: String,

        /// 额外/自定义安装目录，可重复（用于注册表里没有的客户端）
        #[arg(long = "dir", value_name = "目录")]
        dir: Vec<PathBuf>,

        /// 客户端目录不存在时也创建（用于预装）
        #[arg(long)]
        force: bool,
    },

    /// 从各客户端技能目录里删除本技能
    Uninstall {
        /// 客户端 id 或名字，逗号分隔，或 all
        #[arg(long, default_value = "all")]
        client: String,
    },
}

#[derive(Debug, Args)]
pub struct RulesArgs {
    #[command(subcommand)]
    pub command: RulesCommand,
}

#[derive(Debug, Subcommand)]
pub enum RulesCommand {
    /// 规则库总览：分类阈值、品牌口径、可回答的问题类型
    List,

    /// 查看规则库全文（不传品牌）或某个品牌生效的口径
    Show {
        /// 品牌名或别名（取自本地规则库）；省略则输出整份规则库
        #[arg(long)]
        brand: Option<String>,
    },

    /// 从门店档案 CSV 识别当前账号实际登录的品牌
    Detect {
        /// 门店档案 CSV（默认取 downloads 下最新的 store_details_*.csv）
        #[arg(long)]
        input: Option<PathBuf>,

        /// 品牌列名（默认 brand_name，取不到时自动退回 store_name）
        #[arg(long, default_value = "brand_name")]
        column: String,

        /// 只显示前 N 个品牌
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },

    /// 按品牌口径把商品名分成 蛋糕 / 烘焙品 / 代金券 三类
    Classify {
        /// 当前品牌（可省略：省略时只应用全品牌规则）
        #[arg(long)]
        brand: Option<String>,

        /// 直接给商品名，可重复
        #[arg(long = "name", value_name = "商品名")]
        names: Vec<String>,

        /// 从 CSV 批量读取商品名（如 voucher_sales CSV）
        #[arg(long)]
        input: Option<PathBuf>,

        /// CSV 里的商品名列名
        #[arg(long, default_value = "project_name")]
        column: String,
    },

    /// 问法路由：一句话命中规则库里的问题类型，返回要拉的数据集与执行步骤
    Intent {
        /// 用户的原始问法，如「今天蛋糕卖了多少」
        query: String,
    },

    /// 规则库文件从哪读、扩展规则放哪、怎么写扩展
    Path,

    /// 规则库自检：品牌是否重名、阈值是否为正、意图是否缺数据集
    Check,
}

#[derive(Debug, Args)]
pub struct JobsArgs {
    /// Running background service, e.g. http://127.0.0.1:8787
    #[arg(
        long,
        default_value = "http://127.0.0.1:8787",
        env = "AGENT_MEITUAN_API_URL"
    )]
    pub server: String,
    #[arg(long, env = "AGENT_MEITUAN_API_TOKEN")]
    pub token: Option<String>,
    #[command(subcommand)]
    pub command: JobsCommand,
}

#[derive(Debug, Subcommand)]
pub enum JobsCommand {
    /// Submit a JSON plan and return immediately
    Submit {
        #[arg(long)]
        plan: PathBuf,
    },
    List,
    Status {
        id: String,
    },
    /// Stop local work; an upstream export already submitted may continue
    Cancel {
        id: String,
    },
    /// Continue unfinished targets using saved export identifiers
    Resume {
        id: String,
    },
    /// Remove old completed/cancelled job artifacts (dry-run unless --yes)
    Prune {
        #[arg(long, default_value_t = 30)]
        older_than_days: u64,
        #[arg(long = "yes")]
        confirm: bool,
    },
}

#[derive(Debug, Args)]
pub struct SelftestArgs {
    /// Datasets to test (comma-separated; default: all builtin datasets)
    #[arg(long, value_delimiter = ',')]
    pub datasets: Vec<String>,

    /// Template variable override shared by every dataset (repeatable)
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Fetch every page instead of only the first page (slower, checks completeness)
    #[arg(long)]
    pub full: bool,

    /// Directory for the CSVs written during the test (default: temp dir)
    #[arg(long = "csv-dir")]
    pub csv_dir: Option<PathBuf>,

    /// Skip datasets that need extra variables such as shop_id / product_id
    #[arg(long, default_value_t = true)]
    pub skip_var_required: bool,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Sign with cached H5guard (download if missing), or use the specified JS file by default
    #[arg(
        long,
        num_args = 0..=1,
        value_name = "FILE",
        env = "AGENT_MEITUAN_H5GUARD_JS",
        conflicts_with = "signer_url"
    )]
    pub h5guard_js: Option<Option<PathBuf>>,

    /// Rust mtgsig signer service URL (POST /sign) used by default for tool sync calls
    #[arg(long, env = "AGENT_MEITUAN_SIGNER_URL")]
    pub signer_url: Option<String>,

    /// Optional custom JSON manifest file merged with built-in resource configs
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,

    /// Directory used for saving downloaded files and CSV outputs
    #[arg(
        long,
        default_value = "./downloads",
        env = "AGENT_MEITUAN_DOWNLOAD_DIR"
    )]
    pub download_dir: PathBuf,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[derive(Debug, Clone, Args)]
pub struct ServeArgs {
    /// Listen address (IP:PORT) for the REST API and HTTP MCP server
    #[arg(long, default_value = "127.0.0.1:8787", env = "AGENT_MEITUAN_LISTEN")]
    pub listen: String,

    /// Bearer token required on /api/* endpoints (recommended)
    #[arg(long, env = "AGENT_MEITUAN_API_TOKEN")]
    pub token: Option<String>,

    /// Allow starting without --token (only recommended on strictly trusted loopback networks)
    #[arg(long)]
    pub no_auth: bool,

    /// Optional default manifest JSON file exposed via the REST API
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,

    /// Directory used for saving and serving downloaded export files
    #[arg(
        long,
        default_value = "./downloads",
        env = "AGENT_MEITUAN_DOWNLOAD_DIR"
    )]
    pub download_dir: PathBuf,

    /// Sign with cached H5guard (download if missing), or use the specified JS file by default
    #[arg(
        long,
        num_args = 0..=1,
        value_name = "FILE",
        env = "AGENT_MEITUAN_H5GUARD_JS",
        conflicts_with = "signer_url"
    )]
    pub h5guard_js: Option<Option<PathBuf>>,

    /// Rust mtgsig signer service URL (POST /sign) used by default for API/UI sync calls
    #[arg(long, env = "AGENT_MEITUAN_SIGNER_URL")]
    pub signer_url: Option<String>,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LoginPlatformArg {
    /// 美团经营宝 (https://ecom.meituan.com/meishi/)
    #[value(alias = "kdb", alias = "merchant", alias = "经营宝")]
    Kaidianbao,
    /// 美团外卖商家版 (https://e.waimai.meituan.com/new_fe/login_gw#/login)
    #[value(alias = "wm", alias = "operator", alias = "外卖")]
    Waimai,
}

impl From<LoginPlatformArg> for AccountPlatform {
    fn from(value: LoginPlatformArg) -> Self {
        match value {
            LoginPlatformArg::Kaidianbao => Self::Kaidianbao,
            LoginPlatformArg::Waimai => Self::Waimai,
        }
    }
}

#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Platform to log into: 'kaidianbao' (经营宝) or 'waimai' (外卖)
    #[arg(long, value_enum)]
    pub platform: LoginPlatformArg,

    /// Override the URL opened in the login window (defaults to the platform login URL)
    #[arg(long)]
    pub url: Option<String>,

    /// Override URL prefix that indicates login and store selection have completed
    #[arg(long)]
    pub success_prefix: Option<String>,

    /// Explicit path to a local Edge or Chrome executable
    #[arg(long)]
    pub browser: Option<PathBuf>,

    /// Use an external Edge/Chrome window instead of embedded WebView2 on Windows
    #[arg(long)]
    pub system_browser: bool,

    /// Timeout in seconds waiting for manual login completion
    #[arg(long, default_value_t = 300)]
    pub timeout_secs: u64,

    /// Keep the browser window open after saving the session
    #[arg(long)]
    pub keep_open: bool,

    /// Include cookies from all domains instead of filtering to Meituan/Sankuai/Dianping
    #[arg(long)]
    pub all_domains: bool,
}

#[derive(Debug, Args)]
pub struct AuthArgs {
    #[command(subcommand)]
    pub command: AuthCommands,
}

#[derive(Debug, Subcommand)]
pub enum AuthCommands {
    /// Inspect local session status, remaining TTL, and optionally verify online
    Status(AuthStatusArgs),

    /// Validate whether the client session is currently valid (local TTL + online check unless --offline)
    Check(AuthCheckArgs),

    /// List all stored profiles and highlight the active default profile
    List,

    /// Switch the active default profile
    Switch(AuthSwitchArgs),

    /// Export the stored session JSON (e.g. to copy to a headless Linux server)
    Export(AuthExportArgs),

    /// Upload the stored session JSON to a remote HTTP endpoint (e.g. 'auth receive' on Linux)
    Upload(AuthUploadArgs),

    /// Import a session JSON file exported from another machine
    Import(AuthImportArgs),

    /// Start a lightweight HTTP receiver to accept uploaded session JSON over HTTP
    Receive(AuthReceiveArgs),

    /// Remove the stored local session file (and optionally the browser profile)
    Logout(AuthLogoutArgs),
}

#[derive(Debug, Args)]
pub struct AuthStatusArgs {
    /// Send a lightweight GET check to verify the session is still accepted online
    #[arg(long)]
    pub verify: bool,

    /// URL used when --verify is enabled
    #[arg(long, default_value = DEFAULT_SUCCESS_PREFIX)]
    pub verify_url: String,

    /// Exit with code 3 if key cookie TTL is shorter than this threshold (hours), or code 2 if expired/missing
    #[arg(long)]
    pub warn_before: Option<u64>,

    /// List individual cookie names and domains
    #[arg(long)]
    pub verbose: bool,
}

#[derive(Debug, Args)]
pub struct AuthCheckArgs {
    /// Only check local cookies and expiry timestamps without sending an online request
    #[arg(long)]
    pub offline: bool,

    /// URL used for online session verification
    #[arg(long, default_value = DEFAULT_SUCCESS_PREFIX)]
    pub verify_url: String,

    /// Exit with code 3 if key cookie TTL is shorter than this threshold (hours)
    #[arg(long)]
    pub warn_before: Option<u64>,
}

#[derive(Debug, Args)]
pub struct AuthSwitchArgs {
    /// Profile name to set as active default
    pub name: String,
}

#[derive(Debug, Args)]
pub struct AuthExportArgs {
    /// Output file path; omit or pass '-' to write to stdout
    #[arg(short, long)]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AuthImportArgs {
    /// Input session JSON path, or '-' to read from stdin
    pub input: PathBuf,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum UploadMethod {
    Post,
    Put,
}

impl From<UploadMethod> for reqwest::Method {
    fn from(value: UploadMethod) -> Self {
        match value {
            UploadMethod::Post => reqwest::Method::POST,
            UploadMethod::Put => reqwest::Method::PUT,
        }
    }
}

#[derive(Debug, Args)]
pub struct AuthUploadArgs {
    /// Target HTTP/HTTPS endpoint URL (e.g. http://192.168.1.10:8787/session)
    pub url: String,

    /// HTTP method used for upload
    #[arg(short = 'X', long, value_enum, default_value_t = UploadMethod::Post)]
    pub method: UploadMethod,

    /// Optional bearer token sent as 'Authorization: Bearer <TOKEN>'
    #[arg(long, env = "AGENT_MEITUAN_UPLOAD_TOKEN")]
    pub token: Option<String>,

    /// Extra HTTP headers in 'Name: Value' format
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,

    /// Retry count on transient network or 5xx errors
    #[arg(long, default_value_t = 1)]
    pub retries: u32,

    /// Verify the session is accepted online before uploading
    #[arg(long)]
    pub verify: bool,

    /// URL used when --verify is enabled
    #[arg(long, default_value = DEFAULT_SUCCESS_PREFIX)]
    pub verify_url: String,

    /// Allow uploading even if local cookies appear expired
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct AuthReceiveArgs {
    /// Listen address in IP:PORT format
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub listen: String,

    /// Bearer token required from uploading clients
    #[arg(long, env = "AGENT_MEITUAN_UPLOAD_TOKEN")]
    pub token: Option<String>,

    /// Allow starting without --token (only recommended on loopback or strictly trusted LAN)
    #[arg(long)]
    pub no_auth: bool,

    /// Allow the uploader's X-Meituan-Profile header to select the destination profile
    #[arg(long)]
    pub allow_profile_header: bool,

    /// Exit cleanly after receiving one valid session upload
    #[arg(long)]
    pub once: bool,
}

#[derive(Debug, Args)]
pub struct AuthLogoutArgs {
    /// Also delete the local browser profile directory used during manual login
    #[arg(long)]
    pub purge_profile: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Delete,
    Patch,
}

impl From<HttpMethod> for reqwest::Method {
    fn from(value: HttpMethod) -> Self {
        match value {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Delete => reqwest::Method::DELETE,
            HttpMethod::Patch => reqwest::Method::PATCH,
        }
    }
}

#[derive(Debug, Args)]
pub struct RequestArgs {
    /// Target URL (must be http:// or https://)
    pub url: String,

    /// HTTP method
    #[arg(short = 'X', long, value_enum, default_value_t = HttpMethod::Get)]
    pub method: HttpMethod,

    /// Extra request headers in 'Name: Value' format
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,

    /// Sign with cached H5guard (download if missing), or use the specified JS file
    #[arg(long, num_args = 0..=1, value_name = "FILE", env = "AGENT_MEITUAN_H5GUARD_JS", conflicts_with = "signer_url")]
    pub h5guard_js: Option<Option<PathBuf>>,

    /// Rust mtgsig signer service URL (POST /sign); signs each request automatically
    #[arg(long, env = "AGENT_MEITUAN_SIGNER_URL")]
    pub signer_url: Option<String>,

    /// Where to send the generated mtgsig (default: header)
    #[arg(long, value_enum, default_value_t = MtgsigPlacementArg::Header)]
    pub mtgsig_placement: MtgsigPlacementArg,

    /// Raw request body string
    #[arg(short = 'd', long)]
    pub data: Option<String>,

    /// Template variable override in KEY=VALUE form (repeatable, e.g. --var shop_id=123)
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Read request body from a file
    #[arg(long)]
    pub data_file: Option<PathBuf>,

    /// Include response headers in output
    #[arg(short = 'i', long)]
    pub include: bool,

    /// Write response body to a file instead of stdout
    #[arg(short = 'o', long)]
    pub output: Option<PathBuf>,

    /// Retry count on transient network or 5xx errors
    #[arg(long, default_value_t = 0)]
    pub retries: u32,

    /// Exit with non-zero status code on HTTP >= 400 or login redirect responses
    #[arg(short = 'f', long)]
    pub fail: bool,

    /// Allow sending the request even if local session cookies appear expired
    #[arg(long)]
    pub allow_expired: bool,

    /// Do not follow HTTP redirects
    #[arg(long)]
    pub no_redirect: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum MtgsigPlacementArg {
    Header,
    Query,
}

impl From<MtgsigPlacementArg> for meituan_client::MtgsigPlacement {
    fn from(value: MtgsigPlacementArg) -> Self {
        match value {
            MtgsigPlacementArg::Header => Self::Header,
            MtgsigPlacementArg::Query => Self::Query,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SyncOutputArg {
    Csv,
    Db,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StorageBackendArg {
    Sqlite,
    Postgres,
    Mysql,
    Clickhouse,
    Mongodb,
}

impl From<StorageBackendArg> for meituan_storage::StorageBackendKind {
    fn from(value: StorageBackendArg) -> Self {
        match value {
            StorageBackendArg::Sqlite => Self::Sqlite,
            StorageBackendArg::Postgres => Self::Postgres,
            StorageBackendArg::Mysql => Self::Mysql,
            StorageBackendArg::Clickhouse => Self::Clickhouse,
            StorageBackendArg::Mongodb => Self::Mongodb,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum DbModeArg {
    PerAccount,
    Shared,
}

impl From<DbModeArg> for meituan_storage::DbIsolationMode {
    fn from(value: DbModeArg) -> Self {
        match value {
            DbModeArg::PerAccount => Self::PerAccount,
            DbModeArg::Shared => Self::Shared,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct DbTargetArgs {
    /// Storage backend (defaults to sqlite for 'db' commands; pass explicitly to write 'sync' output to a database)
    #[arg(long, value_enum, env = "AGENT_MEITUAN_BACKEND")]
    pub backend: Option<StorageBackendArg>,

    /// Multi-account database mode: 'per-account' (separate DB per profile) or 'shared' (single DB partitioned by account_profile)
    #[arg(long, value_enum, default_value_t = DbModeArg::PerAccount, env = "AGENT_MEITUAN_DB_MODE")]
    pub db_mode: DbModeArg,

    /// Connection DSN / file path (defaults to local SQLite file under config data dir)
    #[arg(long, env = "AGENT_MEITUAN_DSN")]
    pub dsn: Option<String>,

    /// Database name override (used by ClickHouse / MongoDB, or overrides DB path in Postgres / MySQL)
    #[arg(long, env = "AGENT_MEITUAN_DATABASE")]
    pub database: Option<String>,

    /// Prefix applied to default table names (e.g. 'mt_' -> 'mt_stores')
    #[arg(long, env = "AGENT_MEITUAN_TABLE_PREFIX")]
    pub table_prefix: Option<String>,

    /// Custom table mapping in 'dataset=table_name' format (repeatable or comma-separated)
    #[arg(long = "table-map", env = "AGENT_MEITUAN_TABLE_MAP")]
    pub table_map: Vec<String>,
}

impl DbTargetArgs {
    pub fn resolved_backend(&self) -> StorageBackendArg {
        self.backend.unwrap_or(StorageBackendArg::Sqlite)
    }

    pub fn has_explicit_db_target(&self) -> bool {
        self.backend.is_some() || self.dsn.is_some() || self.database.is_some()
    }
}

#[derive(Debug, Args)]
#[command(disable_help_subcommand = true)]
pub struct SchemaArgs {
    #[command(subcommand)]
    pub command: SchemaCommands,
}

#[derive(Debug, Subcommand)]
pub enum SchemaCommands {
    /// List all available scraping types with channel, mode, table, and description
    #[command(alias = "ls")]
    List(SchemaListArgs),

    /// Show complete scraping configuration, columns, placeholders, rendered preview, and DDL for one type
    #[command(aliases = ["get", "inspect", "info"])]
    Show(SchemaShowArgs),

    /// Print runnable CLI usage help, parameter explanations, and examples for any JSON scraping type
    #[command(alias = "doc")]
    Help(SchemaHelpArgs),

    /// Validate resource schema JSON files and DDL syntax
    #[command(alias = "check")]
    Validate(SchemaValidateArgs),
}

#[derive(Debug, Args)]
pub struct SchemaHelpArgs {
    /// Target scraping type / JSON name (omit to display the help index for all types)
    #[arg(value_name = "DATASET")]
    pub dataset: Option<String>,

    /// Filter by business channel when listing all help entries: 'kaidianbao' (经营宝) or 'waimai' (外卖)
    #[arg(long)]
    pub channel: Option<String>,

    /// Optional custom JSON manifest file to merge with built-in resource configs
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,

    /// Preview SQL DDL statements with table & column remarks for a backend
    #[arg(long, value_enum)]
    pub backend: Option<StorageBackendArg>,
}

#[derive(Debug, Args)]
pub struct SchemaListArgs {
    /// Filter by business channel: 'kaidianbao' (经营宝) or 'waimai' (外卖)
    #[arg(long)]
    pub channel: Option<String>,

    /// Optional custom JSON manifest file to merge with built-in resource configs
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct SchemaShowArgs {
    /// Target scraping type / dataset name (e.g. 'store', 'waimai_store', 'message')
    #[arg(value_name = "DATASET")]
    pub dataset: String,

    /// Optional custom JSON manifest file to merge with built-in resource configs
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,

    /// Preview SQL DDL statements with table & column remarks for a backend
    #[arg(long, value_enum)]
    pub backend: Option<StorageBackendArg>,

    /// Template variable override in KEY=VALUE form (repeatable, used with --render)
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Render request URL, headers, body, and export settings using active --profile session cookies and --var
    #[arg(long)]
    pub render: bool,

    /// Print the raw JSON object (target + schema) in CLI output
    #[arg(long)]
    pub raw: bool,
}

#[derive(Debug, Args)]
pub struct SchemaValidateArgs {
    /// Optional custom JSON manifest file to validate alongside built-in resource configs
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DbArgs {
    #[command(subcommand)]
    pub command: DbCommands,
}

#[derive(Debug, Subcommand)]
pub enum DbCommands {
    /// Create missing tables/collections in the target database
    Init(DbInitArgs),

    /// Show table/collection row counts
    Status(DbStatusArgs),

    /// Print DDL statements (or collection/index commands) for the selected backend without connecting
    Schema(DbSchemaArgs),

    /// Run a read-only query against the target database
    Query(DbQueryArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AnalyzeOutputFormat {
    Auto,
    Json,
    Csv,
    Markdown,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AnalyzeReportKind {
    Auto,
    StoreHealth,
    Ros,
    Feedback,
    Profit,
    Flow,
    Waimai,
}

#[derive(Debug, Args)]
#[command(disable_help_subcommand = true)]
pub struct AnalyzeArgs {
    #[command(subcommand)]
    pub command: AnalyzeCommands,
}

#[derive(Debug, Subcommand)]
pub enum AnalyzeCommands {
    /// Discover CSV/JSON/XLSX files in --dir (or --input), with row counts, columns, and matched schemas
    #[command(alias = "ls")]
    Files(AnalyzeFilesArgs),

    /// Compute summary metrics (sum/avg/min/max, category distributions, or --group-by) from CSV/JSON files
    #[command(aliases = ["stats", "profile"])]
    Summary(AnalyzeSummaryArgs),

    /// Run flexible read-only SQL (SELECT/WITH/JOIN/GROUP BY) or flag filters directly over CSV/JSON files
    #[command(alias = "sql")]
    Query(AnalyzeQueryArgs),

    /// Generate a structured multi-section statistical report directly from CSV files
    Report(AnalyzeReportArgs),
}

#[derive(Debug, Args)]
pub struct AnalyzeFilesArgs {
    /// Directory containing downloaded CSV/JSON/XLSX files
    #[arg(long, default_value = "./downloads", env = "AGENT_MEITUAN_CSV_DIR")]
    pub dir: PathBuf,

    /// Specific file or directory paths (repeatable)
    #[arg(long = "input", alias = "file", value_name = "PATH")]
    pub inputs: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AnalyzeSummaryArgs {
    /// Directory containing CSV/JSON files when resolving --dataset or auto-discovering latest files
    #[arg(long, default_value = "./downloads", env = "AGENT_MEITUAN_CSV_DIR")]
    pub dir: PathBuf,

    /// Explicit CSV/JSON file(s) (supports 'alias=path.csv'; repeatable)
    #[arg(long = "input", alias = "file", value_name = "SPEC")]
    pub inputs: Vec<String>,

    /// Dataset or table name(s) to resolve from --dir (comma-separated or repeatable)
    #[arg(long = "dataset", alias = "datasets", value_delimiter = ',')]
    pub datasets: Vec<String>,

    /// Union all dated CSV files per table prefix instead of picking only the latest file
    #[arg(long = "all-dates")]
    pub all_dates: bool,

    /// Optional SQL WHERE filter before summarizing (e.g. "poi_id != '-1'")
    #[arg(long = "where")]
    pub where_clause: Option<String>,

    /// Group-by column(s), comma-separated (e.g. "city_name" or "report_date")
    #[arg(long = "group-by", value_delimiter = ',')]
    pub group_by: Vec<String>,

    /// Custom SQL aggregate expressions when --group-by is set (comma-separated, e.g. "SUM(real_payed) AS total_pay")
    #[arg(long = "metrics", value_delimiter = ',')]
    pub metrics: Vec<String>,

    /// Output format: auto, json, csv, markdown, or table
    #[arg(long, value_enum, default_value_t = AnalyzeOutputFormat::Auto)]
    pub format: AnalyzeOutputFormat,

    /// Write formatted summary output to a file path (CSV / Markdown / JSON)
    #[arg(long = "out", alias = "output-file", value_name = "FILE")]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AnalyzeQueryArgs {
    /// Directory containing CSV/JSON files to auto-load by table name
    #[arg(long, default_value = "./downloads", env = "AGENT_MEITUAN_CSV_DIR")]
    pub dir: PathBuf,

    /// Explicit CSV/JSON file(s) (supports 'alias=path.csv'; repeatable)
    #[arg(long = "input", alias = "file", value_name = "SPEC")]
    pub inputs: Vec<String>,

    /// Restrict auto-loading from --dir to specific dataset/table names (comma-separated)
    #[arg(long = "dataset", alias = "datasets", value_delimiter = ',')]
    pub datasets: Vec<String>,

    /// Union all dated CSV files per table prefix instead of loading only the latest file per table
    #[arg(long = "all-dates")]
    pub all_dates: bool,

    /// Read-only SQL statement (SELECT/WITH/EXPLAIN/PRAGMA; supports JOIN and GROUP BY across loaded CSV tables)
    #[arg(long)]
    pub sql: Option<String>,

    /// Projected columns when --sql is omitted (comma-separated, default '*')
    #[arg(long, value_delimiter = ',')]
    pub columns: Vec<String>,

    /// SQL WHERE expression when --sql is omitted (e.g. "show = 0 AND city_name = '上海'")
    #[arg(long = "where")]
    pub where_clause: Option<String>,

    /// Group-by column(s) when --sql is omitted (comma-separated)
    #[arg(long = "group-by", value_delimiter = ',')]
    pub group_by: Vec<String>,

    /// Aggregate expression(s) when --group-by is set without --sql (comma-separated)
    #[arg(long = "metrics", value_delimiter = ',')]
    pub metrics: Vec<String>,

    /// Sort column or expression when --sql is omitted
    #[arg(long)]
    pub sort: Option<String>,

    /// Sort descending when --sort is set
    #[arg(long)]
    pub desc: bool,

    /// Maximum rows returned when --sql is omitted
    #[arg(long, default_value_t = 100)]
    pub limit: u32,

    /// Output format: auto, json, csv, markdown, or table
    #[arg(long, value_enum, default_value_t = AnalyzeOutputFormat::Auto)]
    pub format: AnalyzeOutputFormat,

    /// Save query results directly to a CSV / Markdown / JSON file
    #[arg(long = "out", alias = "output-file", value_name = "FILE")]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct AnalyzeReportArgs {
    /// Directory containing CSV/JSON files (default ./downloads)
    #[arg(long, default_value = "./downloads", env = "AGENT_MEITUAN_CSV_DIR")]
    pub dir: PathBuf,

    /// Explicit CSV/JSON file(s) (supports 'alias=path.csv'; repeatable)
    #[arg(long = "input", alias = "file", value_name = "SPEC")]
    pub inputs: Vec<String>,

    /// Report focus: auto (all available sections), store-health, ros, feedback, profit, flow, or waimai
    #[arg(long, value_enum, default_value_t = AnalyzeReportKind::Auto)]
    pub kind: AnalyzeReportKind,

    /// Union all dated CSV files per table prefix instead of using only the latest snapshot per table
    #[arg(long = "all-dates")]
    pub all_dates: bool,

    /// Optional date filter string (e.g. 2026-12-08) applied to date-scoped tables
    #[arg(long)]
    pub date: Option<String>,

    /// Maximum rows per detail/ranking section
    #[arg(long, default_value_t = 20)]
    pub top: u32,

    /// Output format: auto, json, csv, markdown, or table
    #[arg(long, value_enum, default_value_t = AnalyzeOutputFormat::Auto)]
    pub format: AnalyzeOutputFormat,

    /// Save generated statistical report to a Markdown / JSON / CSV file
    #[arg(long = "out", alias = "output-file", value_name = "FILE")]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct DbInitArgs {
    /// Optional JSON manifest file with custom "schemas" definitions to initialize
    #[arg(long)]
    pub manifest: Option<PathBuf>,

    /// Also initialize all remaining schemas from resources/schemas/ (beyond the core 7)
    #[arg(long)]
    pub all: bool,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[derive(Debug, Args)]
pub struct DbSchemaArgs {
    /// Optional JSON manifest file with custom "schemas" definitions to include
    #[arg(long)]
    pub manifest: Option<PathBuf>,

    /// Print DDL for all 21 resource schemas in resources/schemas/
    #[arg(long)]
    pub all: bool,

    /// Print the embedded built-in datasets JSON schema configuration and exit
    #[arg(long)]
    pub builtin_json: bool,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[derive(Debug, Args)]
pub struct DbStatusArgs {
    #[command(flatten)]
    pub target: DbTargetArgs,

    /// Do not auto-create missing tables before querying status
    #[arg(long)]
    pub no_auto_create: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum QueryOutputFormat {
    Json,
    Csv,
}

#[derive(Debug, Args)]
pub struct DbQueryArgs {
    /// Read-only SQL query (SELECT / WITH / EXPLAIN / PRAGMA / SHOW)
    #[arg(long)]
    pub sql: Option<String>,

    /// Dataset or resource schema name shorthand when --sql is omitted (default: store)
    #[arg(long, default_value = "store")]
    pub dataset: String,

    /// Row limit when --sql is omitted
    #[arg(long, default_value_t = 50)]
    pub limit: u32,

    /// Output format (defaults to JSON; pass 'csv' for CSV rows)
    #[arg(long = "out-format", value_enum, default_value_t = QueryOutputFormat::Json)]
    pub out_format: QueryOutputFormat,

    /// Do not auto-create missing tables before querying
    #[arg(long)]
    pub no_auto_create: bool,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum InputFormatArg {
    Auto,
    Json,
    Csv,
}

impl From<InputFormatArg> for meituan_storage::InputFormat {
    fn from(value: InputFormatArg) -> Self {
        match value {
            InputFormatArg::Auto => Self::Auto,
            InputFormatArg::Json => Self::Json,
            InputFormatArg::Csv => Self::Csv,
        }
    }
}

#[derive(Debug, Args)]
pub struct SyncArgs {
    /// Internal signature value supplied by the local API; not a CLI parameter.
    #[arg(skip)]
    pub mtgsig: Option<String>,
    /// Target dataset or resource schema name (e.g. 'store', 'store_status', 'ros'; omit when using --manifest or --datasets)
    #[arg(value_name = "DATASET")]
    pub dataset: Option<String>,

    /// Target multiple datasets or custom schema names (comma-separated or repeatable)
    #[arg(long = "datasets", value_delimiter = ',')]
    pub datasets: Vec<String>,

    /// Filter targets by business channel: 'kaidianbao' (经营宝) or 'waimai' (外卖)
    #[arg(long)]
    pub channel: Option<String>,

    /// JSON manifest file describing scraping parameters, placeholders, schemas, and targets
    #[arg(long, env = "AGENT_MEITUAN_MANIFEST")]
    pub manifest: Option<PathBuf>,

    /// Template variable override in KEY=VALUE form (repeatable, e.g. --var shop_id=123)
    #[arg(long = "var", value_name = "KEY=VALUE")]
    pub vars: Vec<String>,

    /// Dot-separated JSON path to the array of records (e.g. data.list)
    #[arg(long = "list-path")]
    pub list_path: Option<String>,

    /// Authenticated upstream URL to fetch JSON records from
    #[arg(long)]
    pub url: Option<String>,

    /// Local JSON or CSV file path (or '-' for stdin) instead of fetching over HTTP
    #[arg(long)]
    pub input: Option<PathBuf>,

    /// Input payload format (default: auto-detect JSON vs CSV)
    #[arg(long, value_enum, default_value_t = InputFormatArg::Auto)]
    pub format: InputFormatArg,

    /// HTTP method when --url is used
    #[arg(short = 'X', long, value_enum, default_value_t = HttpMethod::Get)]
    pub method: HttpMethod,

    /// Extra HTTP headers in 'Name: Value' format
    #[arg(short = 'H', long = "header")]
    pub headers: Vec<String>,

    /// Sign with cached H5guard (download if missing), or use the specified JS file
    #[arg(long, num_args = 0..=1, value_name = "FILE", env = "AGENT_MEITUAN_H5GUARD_JS", conflicts_with = "signer_url")]
    pub h5guard_js: Option<Option<PathBuf>>,

    /// Rust mtgsig signer service URL (POST /sign); signs each request automatically
    #[arg(long, env = "AGENT_MEITUAN_SIGNER_URL")]
    pub signer_url: Option<String>,

    /// Where to send the generated mtgsig (default: header)
    #[arg(long, value_enum, default_value_t = MtgsigPlacementArg::Header)]
    pub mtgsig_placement: MtgsigPlacementArg,

    /// Raw HTTP request body when --url is used
    #[arg(short = 'd', long)]
    pub data: Option<String>,

    /// Read HTTP request body from file
    #[arg(long)]
    pub data_file: Option<PathBuf>,

    /// Retry count on transient HTTP errors
    #[arg(long, default_value_t = 1)]
    pub retries: u32,

    /// Allow fetching even if local session cookies appear expired
    #[arg(long)]
    pub allow_expired: bool,

    /// Disable automatic CREATE TABLE IF NOT EXISTS before writing
    #[arg(long)]
    pub no_auto_create: bool,

    /// Custom target table/collection name for this dataset
    #[arg(long)]
    pub table: Option<String>,

    /// Save downloaded payload bytes to PATH (directory or file template; supports {{today}}, {{filename}})
    #[arg(long = "save-file", value_name = "PATH")]
    pub save_file: Option<PathBuf>,

    /// Download and save files without parsing or writing output
    #[arg(long)]
    pub download_only: bool,

    /// Output destination for parsed records: 'csv' (default) or 'db' (auto-selected when --backend/--dsn is passed)
    #[arg(long, value_enum, env = "AGENT_MEITUAN_OUTPUT")]
    pub output: Option<SyncOutputArg>,

    /// Directory where default CSV output files are written (default: ./downloads)
    #[arg(
        long = "csv-dir",
        default_value = "./downloads",
        env = "AGENT_MEITUAN_CSV_DIR"
    )]
    pub csv_dir: PathBuf,

    /// 连通性验活：只取第 1 页（等价 --max-pages 1）。正式取数不要用，会造成数据不全。
    /// 新名称：--smoke-test
    #[arg(long = "first-page", visible_alias = "smoke-test")]
    pub first_page: bool,

    /// Override maximum pages to fetch for paginated targets (0 = fetch all pages until exhausted)
    #[arg(long = "max-pages", value_name = "N")]
    pub max_pages: Option<u32>,

    /// Override page size for paginated targets
    #[arg(long = "page-size", value_name = "N")]
    pub page_size: Option<u32>,

    /// Actually execute write/state-changing targets (e.g. feedback_reply). Without it any
    /// target declaring `"write": true` only prints the planned request and sends nothing.
    #[arg(long)]
    pub confirm: bool,

    /// Minimum delay between consecutive write requests, in milliseconds
    #[arg(long = "write-interval-ms", default_value_t = 2500)]
    pub write_interval_ms: u64,

    #[command(flatten)]
    pub target: DbTargetArgs,
}

#[cfg(test)]
mod h5guard_cli_tests {
    use super::*;

    #[test]
    fn h5guard_flag_accepts_default_and_explicit_file() {
        let auto = Cli::try_parse_from([
            "agent-meituan",
            "request",
            "https://ecom.meituan.com/api",
            "--h5guard-js",
        ])
        .unwrap();
        let Commands::Request(args) = auto.command else {
            panic!("expected request")
        };
        assert!(matches!(args.h5guard_js, Some(None)));

        let selected = Cli::try_parse_from([
            "agent-meituan",
            "sync",
            "store",
            "--url",
            "https://ecom.meituan.com/api",
            "--h5guard-js",
            "custom.js",
        ])
        .unwrap();
        let Commands::Sync(args) = selected.command else {
            panic!("expected sync")
        };
        assert_eq!(args.h5guard_js.flatten(), Some(PathBuf::from("custom.js")));
    }
}
