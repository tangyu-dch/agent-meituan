<#
.SYNOPSIS
    agent-meituan 一键安装：编译（或复用）CLI 二进制，安装到 PATH，并把 Skill 装进检测到的 AI 客户端。

.DESCRIPTION
    一次完成原本需要手工做的两件事：
      1. CLI  —— 构建 target\release\agent-meituan.exe，复制到安装目录，写入用户 PATH，
                 并设置 AGENT_MEITUAN_CLI 环境变量。
      2. Skill —— 把 SKILL.md 与规则库/抓取配置装进各 AI 客户端的用户级技能目录
    最后执行自检并输出结果。脚本可重复执行，已安装会覆盖为当前版本。

.PARAMETER InstallDir
    CLI 安装目录。默认 %USERPROFILE%\.local\bin。

.PARAMETER Clients
    要把 Skill 装进哪些客户端：id 逗号分隔，或 all（默认，=所有检测到的客户端）。
    清单见 resources\skill-clients.json，用 `agent-meituan skill list` 查看当前状态。

.PARAMETER SkillDir
    额外的自定义技能根目录（可重复），脚本会在其下创建 meituan-ops 子目录，
    用于注册表里没有的客户端或指定位置。

.PARAMETER SkipBuild
    不执行 cargo build，直接使用 target\release 下已有产物。

.PARAMETER Headless
    编译 Linux 无头版（--no-default-features，剔除可见浏览器登录）。

.PARAMETER NoSkill
    只装 CLI，不安装 Skill。

.PARAMETER NoPath
    不改动用户 PATH（仅在目标目录已在 PATH 时使用）。

.PARAMETER Uninstall
    卸载：删除已安装的 CLI、Skill 目录和 AGENT_MEITUAN_CLI 环境变量。

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\install.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -SkipBuild -InstallDir D:\tools\bin
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:USERPROFILE '.local\bin'),
    [string]$Clients = 'all',
    [string[]]$SkillDir,
    [switch]$SkipBuild,
    [switch]$Headless,
    [switch]$NoSkill,
    [switch]$NoPath,
    [switch]$Uninstall
)

$ErrorActionPreference = 'Stop'

$scriptRoot = $PSScriptRoot
$repoCandidate = [IO.Path]::GetFullPath((Join-Path $scriptRoot '..'))
$isRepo = Test-Path -LiteralPath (Join-Path $repoCandidate 'Cargo.toml') -PathType Leaf
$repo = if ($isRepo) { $repoCandidate } else { $scriptRoot }
$modeLabel = if ($isRepo) { '源码仓库' } else { '发布包' }
$isWindowsHost = [IO.Path]::DirectorySeparatorChar -eq '\'
$exeName = if ($isWindowsHost) { 'agent-meituan.exe' } else { 'agent-meituan' }
$installedExe = Join-Path $InstallDir $exeName
$skillName = 'meituan-ops'
$skillSource = if ($isRepo) {
    Join-Path $repo ".agents/skills/$skillName/SKILL.md"
}
else {
    Join-Path $repo 'SKILL.md'
}
$schemasSource = Join-Path $repo 'resources\schemas'

function Write-Step { param([string]$Message) Write-Host "`n==> $Message" -ForegroundColor Cyan }
function Write-Ok { param([string]$Message) Write-Host "    [OK] $Message" -ForegroundColor Green }
function Write-Note { param([string]$Message) Write-Host "    [!]  $Message" -ForegroundColor Yellow }

function Resolve-SkillRoot {
    param([string]$Preferred)
    if ($Preferred) { return $Preferred }
    $candidates = @(
        (Join-Path $env:USERPROFILE 'Doubao\skills'),
        (Join-Path $env:USERPROFILE '.doubao\skills')
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Container) { return $candidate }
    }
    return $candidates[0]
}

function Find-Cargo {
    $roots = @($env:CARGO_HOME, (Join-Path $env:USERPROFILE '.cargo')) | Where-Object { $_ }
    foreach ($root in $roots) {
        $candidate = Join-Path (Join-Path $root 'bin') $(if ($isWindowsHost) { 'cargo.exe' } else { 'cargo' })
        if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
    }
    $command = Get-Command cargo -ErrorAction SilentlyContinue
    if ($command) { return $command.Source }
    return $null
}

function Test-PathEntry {
    param([string]$PathValue, [string]$Directory)
    $target = $Directory.Trim().TrimEnd('\')
    foreach ($entry in ($PathValue -split ';')) {
        if (-not $entry.Trim()) { continue }
        if ([string]::Equals($entry.Trim().TrimEnd('\'), $target, [StringComparison]::OrdinalIgnoreCase)) { return $true }
    }
    return $false
}

function Add-UserPathEntry {
    param([string]$Directory)
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    if ((Test-PathEntry -PathValue $userPath -Directory $Directory) -or
        (Test-PathEntry -PathValue $machinePath -Directory $Directory)) {
        Write-Ok "PATH 已包含 $Directory，跳过"
        return $false
    }
    $entries = @($userPath -split ';' | Where-Object { $_.Trim() } | ForEach-Object { $_.Trim() })
    $newValue = (@($entries) + $Directory) -join ';'
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains 'Path') { $kind = $key.GetValueKind('Path') }
        $key.SetValue('Path', $newValue, $kind)
    }
    finally {
        $key.Close()
    }
    Write-Ok "已把 $Directory 加入用户 PATH"
    return $true
}

$skillRoot = Resolve-SkillRoot -Preferred ($SkillDir | Select-Object -First 1)
$skillTarget = Join-Path $skillRoot $skillName
$pathChanged = $false

# ---------------------------------------------------------------- 卸载
if ($Uninstall) {
    Write-Step '卸载 agent-meituan'
    if (Test-Path -LiteralPath $installedExe -PathType Leaf) {
        try {
            Remove-Item -LiteralPath $installedExe -Force
            Write-Ok "已删除 $installedExe"
        }
        catch {
            throw "删除失败，请先关闭正在运行的 agent-meituan：$($_.Exception.Message)"
        }
    }
    else {
        Write-Note "未找到 $installedExe，跳过"
    }

    if (Test-Path -LiteralPath $skillTarget -PathType Container) {
        Remove-Item -LiteralPath $skillTarget -Recurse -Force
        Write-Ok "已删除 Skill 目录 $skillTarget"
    }
    else {
        Write-Note "未找到 Skill 目录 $skillTarget，跳过"
    }

    $installedSchemasDir = Join-Path $InstallDir 'resources\schemas'
    if (Test-Path -LiteralPath $installedSchemasDir -PathType Container) {
        Remove-Item -LiteralPath (Join-Path $InstallDir 'resources') -Recurse -Force
        Write-Ok "已删除配置目录 $installedSchemasDir"
    }

    $current = [Environment]::GetEnvironmentVariable('AGENT_MEITUAN_CLI', 'User')
    if ($current) {
        [Environment]::SetEnvironmentVariable('AGENT_MEITUAN_CLI', $null, 'User')
        Write-Ok '已清除 AGENT_MEITUAN_CLI 环境变量'
    }

    Write-Note "用户 PATH 中的 $InstallDir 未自动移除（可能存放其他工具），如不再需要请手动清理"
    Write-Host "`n卸载完成。`n" -ForegroundColor Green
    return
}

Write-Host '==================================================' -ForegroundColor DarkGray
Write-Host ' agent-meituan 一键安装（CLI + Skill，多客户端）' -ForegroundColor White
Write-Host '==================================================' -ForegroundColor DarkGray
Write-Host " 安装来源：$modeLabel（$repo）"
Write-Host " CLI 安装到：$InstallDir"
Write-Host " Skill 客户端：$Clients（详细见 agent-meituan skill list）"

# ---------------------------------------------------------------- 1. 构建
Write-Step '步骤 1/4 准备 CLI 二进制'
$prebuilt = if ($isRepo) {
    Join-Path $repo "target/release/$exeName"
}
else {
    Join-Path $repo "bin/$exeName"
}
$sourceExe = $null

if (-not $SkipBuild -and $isRepo) {
    $cargo = Find-Cargo
    if ($cargo) {
        $cargoArgs = @('build', '--release', '-p', 'meituan-cli')
        if ($Headless) { $cargoArgs += '--no-default-features' }
        Write-Host "    执行：$cargo $($cargoArgs -join ' ')"
        Push-Location $repo
        try {
            & $cargo @cargoArgs
            if ($LASTEXITCODE -ne 0) { throw "cargo build 退出码 $LASTEXITCODE" }
        }
        finally {
            Pop-Location
        }
        Write-Ok '编译完成'
    }
    else {
        Write-Note '未检测到 cargo/Rust 工具链，尝试复用已有编译产物'
    }
}
elseif (-not $isRepo) {
    Write-Ok '发布包模式，直接使用内置二进制'
}

if (Test-Path -LiteralPath $prebuilt -PathType Leaf) {
    $sourceExe = $prebuilt
    Write-Ok "使用产物 $prebuilt"
}
else {
    throw "未找到可用的 CLI 二进制：$prebuilt。若在源码仓库内，请先安装 Rust 工具链（https://rustup.rs）或执行 cargo build --release -p meituan-cli；若在发布包内，说明压缩包不完整，请重新下载。"
}

# ---------------------------------------------------------------- 2. 安装 CLI
Write-Step '步骤 2/4 安装 CLI'
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
try {
    Copy-Item -LiteralPath $sourceExe -Destination $installedExe -Force
}
catch {
    throw "复制失败，目标文件可能正被占用，请关闭 agent-meituan 后重试：$($_.Exception.Message)"
}
Write-Ok "已安装 $installedExe"

if (Test-Path -LiteralPath $schemasSource -PathType Container) {
    $cliSchemasTarget = Join-Path $InstallDir 'resources\schemas'
    New-Item -ItemType Directory -Force -Path $cliSchemasTarget | Out-Null
    Copy-Item -Path (Join-Path $schemasSource '*.json') -Destination $cliSchemasTarget -Force
    Write-Ok "已复制抓取配置 JSON 到 $cliSchemasTarget"
}

foreach ($rulesName in @('rules.json','rules.local.example.json','skill-clients.json')) {
    $rulesSource = Join-Path $repo "resources\$rulesName"
    if (Test-Path -LiteralPath $rulesSource -PathType Leaf) {
        $rulesTarget = Join-Path $InstallDir 'resources'
        New-Item -ItemType Directory -Force -Path $rulesTarget | Out-Null
        Copy-Item -LiteralPath $rulesSource -Destination $rulesTarget -Force
    }
}
Write-Ok "已复制规则库与客户端注册表到 resources\（rules.json / skill-clients.json，可扩展）"

if ($NoPath) {
    Write-Note '按要求跳过 PATH 配置'
}
else {
    $pathChanged = Add-UserPathEntry -Directory $InstallDir
}

[Environment]::SetEnvironmentVariable('AGENT_MEITUAN_CLI', $installedExe, 'User')
Write-Ok "已设置 AGENT_MEITUAN_CLI=$installedExe"

# ---------------------------------------------------------------- 3. 安装 Skill
Write-Step '步骤 3/4 安装 Skill（多客户端）'
if ($NoSkill) {
    Write-Note '按要求跳过 Skill 安装'
}
else {
    # 统一走 CLI 的 skill 命令：目标目录由 resources\skill-clients.json 决定，
    # 客户端有增减时只改这个 JSON，安装脚本不用跟着改。
    $skillArgs = @('skill', 'install', '--client', $Clients)
    if ($SkillDir) { $skillArgs += @('--dir', $SkillDir) }
    & $installedExe @skillArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Note 'skill 命令执行失败，回退到直接复制 SKILL.md 到默认技能目录'
        if (Test-Path -LiteralPath $skillSource -PathType Leaf) {
            New-Item -ItemType Directory -Force -Path $skillTarget | Out-Null
            Copy-Item -LiteralPath $skillSource -Destination (Join-Path $skillTarget 'SKILL.md') -Force
            if (Test-Path -LiteralPath $schemasSource -PathType Container) {
                $skillSchemasTarget = Join-Path $skillTarget 'resources\schemas'
                New-Item -ItemType Directory -Force -Path $skillSchemasTarget | Out-Null
                Copy-Item -Path (Join-Path $schemasSource '*.json') -Destination $skillSchemasTarget -Force
            }
            Get-ChildItem -LiteralPath (Join-Path $repo 'resources') -Filter '*.json' -File |
                ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $skillTarget 'resources') -Force }
            Write-Ok "已安装 $skillTarget\SKILL.md"
        }
    }
}

# ---------------------------------------------------------------- 4. 自检
Write-Step '步骤 4/4 自检'
$version = & $installedExe --version 2>$null
if ($LASTEXITCODE -ne 0) { throw "CLI 无法运行，退出码 $LASTEXITCODE" }
Write-Ok "版本：$version"

try {
    $raw = & $installedExe --json auth list 2>$null
    if ($LASTEXITCODE -eq 0 -and $raw) {
        $profiles = $raw | ConvertFrom-Json
        $active = @($profiles | Where-Object { $_.active })
        if ($active.Count -gt 0) {
            Write-Ok "检测到 $($profiles.Count) 个账号 Profile，当前默认：$($active[0].name)（cookie $($active[0].cookie_count) 条）"
        }
        else {
            Write-Ok "检测到 $($profiles.Count) 个账号 Profile，尚无默认账号"
        }
    }
    else {
        Write-Note '未能读取账号列表，可由 Skill 调用 agent-meituan login 打开系统浏览器完成登录'
    }
}
catch {
    Write-Note "账号自检跳过：$($_.Exception.Message)"
}

if (-not $NoSkill -and (Test-Path -LiteralPath (Join-Path $skillTarget 'SKILL.md') -PathType Leaf)) {
    Write-Ok "Skill 就位：$skillTarget"
}

# ---------------------------------------------------------------- 结果
Write-Host "`n安装完成。" -ForegroundColor Green
Write-Host '--------------------------------------------------' -ForegroundColor DarkGray
Write-Host " CLI          $installedExe"
Write-Host " 环境变量      AGENT_MEITUAN_CLI"
if (-not $NoSkill) { Write-Host " Skill        $Clients（多客户端，见 agent-meituan skill list）" }
Write-Host '--------------------------------------------------' -ForegroundColor DarkGray
Write-Host ' 下一步：'
if ($pathChanged) {
    Write-Host '   1) 重启终端（或重启你正在用的 AI 客户端）使 PATH 与新环境变量生效'
}
else {
    Write-Host '   1) 重启你正在用的 AI 客户端使新 Skill 与环境变量生效'
}
Write-Host '   2) 首次使用需人工登录：agent-meituan login --platform kaidianbao'
Write-Host '   3) 验证链路：agent-meituan --json auth check --warn-before 24'
Write-Host ''



