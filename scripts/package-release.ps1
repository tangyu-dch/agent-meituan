<#
.SYNOPSIS
    打包单个分发包：CLI 二进制 + Skill + 安装脚本，输出一个 zip。

.DESCRIPTION
    生成 artifacts\agent-meituan-<version>-windows-x64.zip，解压后目录结构：

        SKILL.md                  技能定义（也在 zip 根，故该包本身可直接在各客户端「上传/导入技能」里使用）
        resources\schemas\*.json  全部 22 个抓取配置与解析规则 JSON（供 AI 理解抓取方式与 CLI 加载）
        install.cmd               双击入口
        install.ps1               安装逻辑
        bin\agent-meituan.exe     已编译 CLI，接收方无需 Rust 工具链
        README.txt                使用说明

    install.ps1 会自行识别"发布包模式"（无 Cargo.toml 时），直接安装内置二进制并把根目录的
    SKILL.md 注册到所有检测到的 AI 客户端技能目录。

.PARAMETER OutputDir
    zip 输出目录，默认 artifacts。

.PARAMETER SkipBuild
    不重新编译，直接使用 target\release 下已有产物。

.PARAMETER SkillOnly
    只打包 SKILL.md 与规则库（供任意客户端「上传技能」入口使用），输出 artifacts\meituan-ops-skill.zip。

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1
#>
[CmdletBinding()]
param(
    [string]$OutputDir,
    [switch]$SkipBuild,
    [switch]$SkillOnly
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Add-Type -AssemblyName System.IO.Compression.FileSystem

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (-not $OutputDir) { $OutputDir = Join-Path $repo 'artifacts' }
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null

$skillSource = Join-Path $repo '.agents\skills\meituan-ops\SKILL.md'
$schemasSource = Join-Path $repo 'resources\schemas'
$rulesFile = Join-Path $repo 'resources\rules.json'
$rulesExample = Join-Path $repo 'resources\rules.local.example.json'
$skillClients = Join-Path $repo 'resources\skill-clients.json'
$hasRules = Test-Path -LiteralPath $rulesFile -PathType Leaf
if (-not $hasRules) {
    Write-Warning "未找到 $rulesFile —— 本次包内不含业务规则库（CI 构建即如此）。需要带上规则库时，请先把它放回 resources\rules.json 再打包。"
}
$installPs1 = Join-Path $PSScriptRoot 'install.ps1'
$installCmd = Join-Path $PSScriptRoot 'install.cmd'

if (-not (Test-Path -LiteralPath $skillSource -PathType Leaf)) { throw "Skill 源文件缺失：$skillSource" }
if (-not (Test-Path -LiteralPath $schemasSource -PathType Container)) { throw "Schema 目录缺失：$schemasSource" }
if (-not (Test-Path -LiteralPath $installPs1 -PathType Leaf)) { throw "安装脚本缺失：$installPs1" }
if (-not (Test-Path -LiteralPath $installCmd -PathType Leaf)) { throw "安装入口缺失：$installCmd" }

function Get-WorkspaceVersion {
    param([string]$CargoToml)
    $match = Select-String -LiteralPath $CargoToml -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $match) { throw "无法从 Cargo.toml 解析版本号" }
    return $match.Matches[0].Groups[1].Value
}

# ---------------------------------------------------------------- 仅 Skill 包
if ($SkillOnly) {
    $skillStaging = Join-Path $repo 'target\package\meituan-ops-skill'
    if (Test-Path -LiteralPath $skillStaging) { Remove-Item -LiteralPath $skillStaging -Recurse -Force }
    $skillSchemasDst = Join-Path $skillStaging 'resources\schemas'
    New-Item -ItemType Directory -Force -Path $skillSchemasDst | Out-Null
    Copy-Item -LiteralPath $skillSource -Destination (Join-Path $skillStaging 'SKILL.md') -Force
    Copy-Item -Path (Join-Path $schemasSource '*.json') -Destination $skillSchemasDst -Force
    if ($hasRules) { Copy-Item -LiteralPath $rulesFile -Destination (Join-Path $skillStaging 'resources\rules.json') -Force }
    if (Test-Path -LiteralPath $rulesExample) { Copy-Item -LiteralPath $rulesExample -Destination (Join-Path $skillStaging 'resources\rules.local.example.json') -Force }

    $archive = Join-Path $OutputDir 'meituan-ops-skill.zip'
    if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
    [IO.Compression.ZipFile]::CreateFromDirectory(
        $skillStaging,
        $archive,
        [IO.Compression.CompressionLevel]::Optimal,
        $false
    )
    Write-Output $archive
    return
}

# ---------------------------------------------------------------- 完整发布包
$version = Get-WorkspaceVersion -CargoToml (Join-Path $repo 'Cargo.toml')
$platform = if ([IO.Path]::DirectorySeparatorChar -eq '\') { 'windows-x64' } else { 'linux-x64' }
$exeName = if ($platform -eq 'windows-x64') { 'agent-meituan.exe' } else { 'agent-meituan' }
$binary = Join-Path $repo "target\release\$exeName"

if (-not $SkipBuild) {
    $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (-not (Test-Path -LiteralPath $cargo -PathType Leaf)) {
        $command = Get-Command cargo -ErrorAction SilentlyContinue
        $cargo = if ($command) { $command.Source } else { $null }
    }
    if (-not $cargo) { throw '未找到 cargo，无法编译。请安装 Rust 工具链，或先手工编译后使用 -SkipBuild。' }

    Write-Host "==> 编译 agent-meituan $version" -ForegroundColor Cyan
    Push-Location $repo
    try {
        & $cargo build --release -p meituan-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build 退出码 $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) { throw "编译产物缺失：$binary" }

$packageName = "agent-meituan-$version-$platform"
$staging = Join-Path $repo "target\package\$packageName"
if (Test-Path -LiteralPath $staging) { Remove-Item -LiteralPath $staging -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $staging 'bin') | Out-Null
$stagingSchemas = Join-Path $staging 'resources\schemas'
New-Item -ItemType Directory -Force -Path $stagingSchemas | Out-Null

Copy-Item -LiteralPath $binary -Destination (Join-Path $staging "bin\$exeName") -Force
Copy-Item -LiteralPath $skillSource -Destination (Join-Path $staging 'SKILL.md') -Force
Copy-Item -Path (Join-Path $schemasSource '*.json') -Destination $stagingSchemas -Force
if ($hasRules) { Copy-Item -LiteralPath $rulesFile -Destination (Join-Path $staging 'resources\rules.json') -Force }
if (Test-Path -LiteralPath $rulesExample) { Copy-Item -LiteralPath $rulesExample -Destination (Join-Path $staging 'resources\rules.local.example.json') -Force }
if (Test-Path -LiteralPath $skillClients) { Copy-Item -LiteralPath $skillClients -Destination (Join-Path $staging 'resources\skill-clients.json') -Force }
Copy-Item -LiteralPath $installPs1 -Destination (Join-Path $staging 'install.ps1') -Force
Copy-Item -LiteralPath $installCmd -Destination (Join-Path $staging 'install.cmd') -Force

# 许可证与第三方声明随包分发（发布包内需保留，便于接收方合规留档）
foreach ($licenseFile in @('LICENSE', 'LICENSE-COMMERCIAL.md', 'NOTICE')) {
    $licenseSource = Join-Path $repo $licenseFile
    if (Test-Path -LiteralPath $licenseSource -PathType Leaf) {
        Copy-Item -LiteralPath $licenseSource -Destination (Join-Path $staging $licenseFile) -Force
    }
}

$readme = @"
agent-meituan 一键安装包
版本: $version
平台: $platform
内含: CLI 可执行文件（bin\$exeName，已内置 mtgsig 加签能力）+ Skill（SKILL.md）+ 23 类抓取配置 JSON（resources\schemas\*.json）

一、安装（二选一）
1. 双击 install.cmd，按窗口提示完成安装
2. 或在 PowerShell 中执行:
   powershell -ExecutionPolicy Bypass -File install.ps1

安装脚本会一次完成:
  - 复制 CLI 到 %USERPROFILE%\.local\bin，并写入用户 PATH 与 AGENT_MEITUAN_CLI
  - 复制 SKILL.md 到 %USERPROFILE%\Doubao\skills\meituan-ops
  - 执行自检并打印版本、账号 Profile 状态

本包已含编译好的二进制，无需安装 Rust 或 Node.js。

二、安装之后
1. 重启你正在用的 AI 客户端，Skill 与新环境变量才会被加载
2. 首次使用需人工登录（短信、滑块、选店由本人操作）:
   agent-meituan login --platform kaidianbao
   或 agent-meituan login --platform waimai
3. 检查会话:
   agent-meituan --json auth check --warn-before 24
4. 在 AI 客户端里直接说需求即可，例如：
   「看一下我有哪些门店」
   「本周的差评有哪些」
   「拉最近 7 天订单，做营业分析」

三、常用命令（CLI）
  agent-meituan schema list                 查看 23 类数据集
  agent-meituan sync store --output csv     抓门店列表（CSV 落到 downloads 目录）
  agent-meituan sync feedback --var poi_id=<门店ID> --output csv
  agent-meituan selftest                    一键自检，看 OK / WARN / SKIP / FAIL
  agent-meituan --help                      全部参数

四、安装参数
  -InstallDir <PATH>   CLI 安装目录，默认 %USERPROFILE%\.local\bin
  -Clients <id,...>    只装指定客户端，默认 all（所有检测到的）
  -NoSkill             只装 CLI，不装 Skill
  -NoPath              不改动 PATH
  -Uninstall           卸载已安装的 CLI、Skill 与环境变量

五、授权与说明
  - 本包已内置 mtgsig 加签能力，按账号授权使用；请勿转售或二次分发
  - 未授权/缺加签模块的构建会直接报错拦截，不会发送未签名请求（避免"看似成功、数据不全"）
  - 若杀毒软件拦截，请对 bin\$exeName 放行后再运行安装脚本
  - 该 zip 根目录含 SKILL.md，也可在各客户端按"导入/上传技能"直接上传
  - 许可：程序主体 MIT（LICENSE）；加签模块商业授权（LICENSE-COMMERCIAL.md）；第三方组件见 NOTICE
"@

$readmePath = Join-Path $staging 'README.txt'
[IO.File]::WriteAllText($readmePath, $readme, [Text.UTF8Encoding]::new($true))

$archive = Join-Path $OutputDir "$packageName.zip"
if (Test-Path -LiteralPath $archive) { Remove-Item -LiteralPath $archive -Force }
[IO.Compression.ZipFile]::CreateFromDirectory(
    $staging,
    $archive,
    [IO.Compression.CompressionLevel]::Optimal,
    $false
)

$sizeMb = [math]::Round((Get-Item -LiteralPath $archive).Length / 1MB, 2)
Write-Host "`n已生成：$archive（$sizeMb MB）" -ForegroundColor Green
Write-Host "包内结构：" -ForegroundColor DarkGray
Get-ChildItem -LiteralPath $staging -Recurse -File |
    ForEach-Object { "  " + $_.FullName.Substring($staging.Length + 1) + "  ($([math]::Round($_.Length / 1MB, 2)) MB)" }
Write-Output $archive


