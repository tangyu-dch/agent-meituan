//! `update` 自更新：从 GitHub Release 下载当前平台的安装包，替换「二进制 + 抓取配置 + SKILL.md」。
//!
//! 边界（重要）：
//! - **会替换**：`bin/agent-meituan[.exe]`、`resources/schemas/*.json`、`SKILL.md`、
//!   `resources/skill-clients.json`、`install.ps1|install.cmd|install.sh`。
//! - **绝不碰**：`resources/rules.json`、`resources/rules.local*.json`、`session.json`、
//!   `*.db`、`downloads/` 下的业务数据、`.batch_state/`。
//!
//! 默认只做「检查 + 下载 + 展示计划」，加 `--yes` 才真正替换。

use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::cli::{SkillArgs, SkillCommand, UpdateArgs};

const DEFAULT_REPO: &str = "tangyu-dch/agent-meituan";

/// 当前平台的资产标识，与 CI 产物命名保持一致
fn platform_id() -> Option<&'static str> {
    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("macos-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x64-musl")
    } else {
        None
    }
}

fn asset_ext() -> &'static str {
    if cfg!(target_os = "windows") { ".zip" } else { ".tar.gz" }
}

fn exe_name() -> &'static str {
    if cfg!(target_os = "windows") { "agent-meituan.exe" } else { "agent-meituan" }
}

/// `v0.3.12` / `0.3.12` → (0, 3, 12)
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let t = text.trim().trim_start_matches(['v', 'V']);
    let core = t.split(['-', '+']).next().unwrap_or(t);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("agent-meituan/{}", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(180))
        .build()
        .context("初始化 HTTP 客户端失败")
}

/// 一次发布的信息：tag + 资产下载地址。API 被限流时走网页重定向兜底，资产地址按命名规则推导。
struct ReleaseInfo {
    tag: String,
    assets: Vec<(String, String)>,
    source: &'static str,
}

async fn api_release(repo: &str, tag: &Option<String>) -> Result<Value> {
    let mut req = http_client()?.get(match tag {
        Some(t) => format!("https://api.github.com/repos/{repo}/releases/tags/{t}"),
        None => format!("https://api.github.com/repos/{repo}/releases/latest"),
    });
    req = req.header("Accept", "application/vnd.github+json");
    // 公共 token 可把 60 次/小时的匿名额度提到 5000 次
    if let Ok(token) = std::env::var("GH_TOKEN").or_else(|_| std::env::var("GITHUB_TOKEN")) {
        if !token.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", token.trim()));
        }
    }
    let resp = req.send().await.context("请求 GitHub API 失败")?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        bail!("GitHub API HTTP {status}：{}", body.chars().take(200).collect::<String>());
    }
    serde_json::from_str(&body).context("解析 GitHub 发布信息失败")
}

/// 兜底：不问 API，直接跟 `releases/latest` 的 302 拿 tag
async fn redirect_tag(repo: &str, tag: &Option<String>) -> Result<String> {
    if let Some(t) = tag {
        return Ok(t.clone());
    }
    let client = reqwest::Client::builder()
        .user_agent(format!("agent-meituan/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let url = format!("https://github.com/{repo}/releases/latest");
    let resp = client.get(&url).send().await.context("访问发布页失败")?;
    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let tag = location.rsplit('/').next().unwrap_or("").to_string();
    if parse_version(&tag).is_none() {
        bail!("无法从发布页解析版本号（Location: {location}）");
    }
    Ok(tag)
}

async fn resolve_release(repo: &str, tag: &Option<String>) -> Result<ReleaseInfo> {
    // 1) 内网镜像 / 自定义地址
    if let Ok(custom) = std::env::var("AGENT_MEITUAN_UPDATE_API") {
        if !custom.trim().is_empty() {
            let text = http_client()?
                .get(custom.trim())
                .send()
                .await
                .context("请求更新地址失败")?
                .error_for_status()
                .context("更新地址返回错误状态")?
                .text()
                .await?;
            let value: Value = serde_json::from_str(&text).context("解析更新信息失败")?;
            return Ok(ReleaseInfo {
                tag: value["tag_name"].as_str().unwrap_or("").to_string(),
                assets: collect_assets(&value),
                source: "mirror",
            });
        }
    }

    // 2) GitHub API（额度用尽就退到网页重定向）
    match api_release(repo, tag).await {
        Ok(value) => Ok(ReleaseInfo {
            tag: value["tag_name"].as_str().unwrap_or("").to_string(),
            assets: collect_assets(&value),
            source: "api",
        }),
        Err(api_err) => match redirect_tag(repo, tag).await {
            Ok(t) => Ok(ReleaseInfo { tag: t, assets: Vec::new(), source: "redirect" }),
            Err(_) => Err(api_err),
        },
    }
}

fn collect_assets(value: &Value) -> Vec<(String, String)> {
    value["assets"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|a| {
                    Some((
                        a["name"].as_str()?.to_string(),
                        a["browser_download_url"].as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn download(url: &str, target: &Path) -> Result<()> {
    let mut resp = http_client()?
        .get(url)
        .send()
        .await
        .with_context(|| format!("下载失败：{url}"))?
        .error_for_status()
        .with_context(|| format!("下载返回错误状态：{url}"))?;
    let mut file = File::create(target).with_context(|| format!("写入临时文件失败：{}", target.display()))?;
    while let Some(chunk) = resp.chunk().await.context("读取下载内容失败")? {
        file.write_all(&chunk).context("写临时文件失败")?;
    }
    file.flush()?;
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = BufReader::new(File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive).with_context(|| format!("打开压缩包失败：{}", archive.display()))?;
    let mut zip = zip::ZipArchive::new(file).context("解析 zip 失败")?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out = dest.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
    }
    Ok(())
}

fn extract_tar_gz(archive: &Path, dest: &Path) -> Result<()> {
    let file = File::open(archive).with_context(|| format!("打开压缩包失败：{}", archive.display()))?;
    let gz = flate2::read::GzDecoder::new(BufReader::new(file));
    let mut tar = tar::Archive::new(gz);
    tar.unpack(dest).context("解压 tar.gz 失败")?;
    Ok(())
}

/// 安装根目录：当前 exe 所在目录
fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("无法确定当前可执行文件位置")?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| anyhow::anyhow!("无法确定安装目录"))
}

/// 替换正在运行的二进制：Windows 先改名再落新文件；失败自动回滚
fn replace_binary(src: &Path, dst: &Path) -> Result<()> {
    let old = dst.with_extension(format!("{}.old", dst.extension().and_then(|e| e.to_str()).unwrap_or("bin")));
    let _ = fs::remove_file(&old);
    if dst.exists() {
        fs::rename(dst, &old)
            .with_context(|| format!("无法重命名正在使用的程序：{}（是否被其他程序占用？）", dst.display()))?;
    }
    match fs::copy(src, dst) {
        Ok(_) => {
            let _ = fs::remove_file(&old); // Windows 上运行中的旧文件删不掉，留待下次更新清理
            Ok(())
        }
        Err(e) => {
            let _ = fs::rename(&old, dst);
            Err(e).with_context(|| format!("写入新程序失败：{}", dst.display()))
        }
    }
}

/// 用包内 schemas 覆盖安装目录，并删除包内已不存在的旧 schema
fn sync_schemas(pkg_schemas: &Path, dest_dir: &Path) -> Result<(usize, Vec<String>)> {
    fs::create_dir_all(dest_dir)?;
    let mut names = Vec::new();
    for entry in fs::read_dir(pkg_schemas)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        fs::copy(&path, dest_dir.join(&name))?;
        names.push(name);
    }
    let mut removed = Vec::new();
    for entry in fs::read_dir(dest_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !names.contains(&name) {
            let _ = fs::remove_file(&path);
            removed.push(name);
        }
    }
    Ok((names.len(), removed))
}

/// 找出解压出来的包根目录（bin/ 与 resources/ 所在层）
fn find_pkg_root(dir: &Path) -> Option<PathBuf> {
    if dir.join("bin").is_dir() || dir.join("resources").is_dir() {
        return Some(dir.to_path_buf());
    }
    for entry in fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() {
            if let Some(found) = find_pkg_root(&path) {
                return Some(found);
            }
        }
    }
    None
}

pub async fn run(args: &UpdateArgs, json_out: bool) -> Result<()> {
    let platform = match platform_id() {
        Some(p) => p,
        None => bail!("当前平台（{} / {}）没有对应的发布包，请手动下载", std::env::consts::OS, std::env::consts::ARCH),
    };
    let current = env!("CARGO_PKG_VERSION");
    let repo = args.repo.clone().unwrap_or_else(|| DEFAULT_REPO.to_string());
    let release = resolve_release(&repo, &args.tag).await?;

    let tag = release.tag.clone();
    let latest = parse_version(&tag).unwrap_or((0, 0, 0));
    let cur = parse_version(current).unwrap_or((0, 0, 0));

    // 资产名由发布规则推导，API 不可用时同样能拼出下载地址
    let ver = tag.trim_start_matches(['v', 'V']);
    let asset_name = format!("agent-meituan-{ver}-{platform}{}", asset_ext());
    let asset_url = release
        .assets
        .iter()
        .find(|(n, _)| n == &asset_name)
        .map(|(_, u)| u.clone())
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases/download/{tag}/{asset_name}"));
    let sums_url = release
        .assets
        .iter()
        .find(|(n, _)| n == "SHA256SUMS")
        .map(|(_, u)| u.clone())
        .unwrap_or_else(|| format!("https://github.com/{repo}/releases/download/{tag}/SHA256SUMS"));

    let info = json!({
        "current": current,
        "latest": tag,
        "platform": platform,
        "asset": asset_name,
        "release_source": release.source,
        "up_to_date": latest <= cur,
    });

    if args.check {
        if json_out {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else if latest <= cur {
            if latest < cur {
                println!("本地是 {current}，远端最新 {tag}（本地版本更新，属未发布的开发版）");
            } else {
                println!("已是最新版本：{current}（远端 {tag}）");
            }
        } else {
            println!("发现新版本：{current} → {tag}（{asset_name}）");
            println!("执行 `agent-meituan update --yes` 下载并替换。");
        }
        return Ok(());
    }

    if latest <= cur && !args.force {
        if json_out {
            println!("{}", serde_json::to_string_pretty(&info)?);
        } else {
            println!("已是最新版本：{current}（远端 {tag}）。确需覆盖重装请加 --force。");
        }
        return Ok(());
    }

    let dir = install_dir()?;
    let tmp = std::env::temp_dir().join(format!("agent-meituan-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp)?;

    let archive = tmp.join(&asset_name);
    download(&asset_url, &archive).await?;
    let actual = sha256_file(&archive)?;

    // 校验 SHA256SUMS；拿不到校验文件时明确告知「未能校验」，不假装通过
    let mut checksum_ok: Option<bool> = None;
    {
        let sums_path = tmp.join("SHA256SUMS");
        if download(&sums_url, &sums_path).await.is_ok() {
            let text = fs::read_to_string(&sums_path).unwrap_or_default();
            let expected = text
                .lines()
                .find(|l| l.trim_end().ends_with(&asset_name))
                .and_then(|l| l.split_whitespace().next())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !expected.is_empty() {
                checksum_ok = Some(expected == actual);
                if expected != actual {
                    bail!("校验失败：{asset_name} 的 SHA256 与发布页不一致，已中止（未见任何文件被替换）");
                }
            }
        }
    }

    let extract_dir = tmp.join("pkg");
    fs::create_dir_all(&extract_dir)?;
    if asset_name.ends_with(".zip") {
        extract_zip(&archive, &extract_dir)?;
    } else {
        extract_tar_gz(&archive, &extract_dir)?;
    }
    let pkg = find_pkg_root(&extract_dir)
        .ok_or_else(|| anyhow::anyhow!("安装包结构异常：里面没有 bin/ 或 resources/"))?;

    let mut replaced: Vec<String> = Vec::new();
    let mut preserved: Vec<String> = Vec::new();

    // 1) 二进制
    let new_exe = pkg.join("bin").join(exe_name());
    if !new_exe.is_file() {
        bail!("安装包里缺少 {}", new_exe.display());
    }

    if !args.yes {
        // 演练：不落盘，只报告计划
        let plan = json!({
            "dry_run": true,
            "info": info,
            "install_dir": dir.display().to_string(),
            "will_replace": ["bin agent-meituan", "resources/schemas/*.json", "SKILL.md", "resources/skill-clients.json"],
            "will_keep": ["resources/rules.json", "resources/rules.local*.json", "session.json", "*.db", "downloads/"],
        });
        if json_out {
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            println!("计划更新 {current} → {tag}（{platform}）");
            println!("  安装目录：{}", dir.display());
            println!("  将替换：可执行文件、resources\\schemas、SKILL.md、skill-clients.json");
            println!("  将保留：rules.json / rules.local*.json / session.json / *.db / downloads");
            println!("\n这是演练（未改动任何文件）。确认执行请加 --yes。");
        }
        let _ = fs::remove_dir_all(&tmp);
        return Ok(());
    }

    replace_binary(&new_exe, &dir.join(exe_name()))?;
    replaced.push(format!("bin/{}", exe_name()));

    // 2) 抓取配置（schemas）—— 只动 schema，不碰规则库
    if !args.no_schemas {
        if let Some(pkg_schemas) = [pkg.join("resources").join("schemas"), pkg.join("resources")]
            .into_iter()
            .find(|p| p.join("vars.json").is_file() || p.is_dir())
        {
            let (count, removed) = sync_schemas(&pkg_schemas, &dir.join("resources").join("schemas"))?;
            replaced.push(format!("resources/schemas（{count} 个 JSON）"));
            if !removed.is_empty() {
                replaced.push(format!("删除已下线 schema：{}", removed.join("、")));
            }
        }
    }

    // 3) SKILL.md 与客户端注册表、安装脚本
    if let Ok(skill_md) = fs::read(pkg.join("SKILL.md")) {
        fs::write(dir.join("SKILL.md"), skill_md)?;
        replaced.push("SKILL.md".into());
    }
    for name in ["skill-clients.json", "rules.local.example.json"] {
        let src = pkg.join("resources").join(name);
        if src.is_file() {
            fs::create_dir_all(dir.join("resources"))?;
            fs::copy(&src, dir.join("resources").join(name))?;
            replaced.push(format!("resources/{name}"));
        }
    }
    for name in ["install.ps1", "install.cmd", "install.sh"] {
        let src = pkg.join(name);
        if src.is_file() {
            fs::copy(&src, dir.join(name))?;
            replaced.push(name.into());
        }
    }

    // 明确记录保留项，避免用户误以为规则库被覆盖
    for name in ["rules.json", "rules.local.json", "session.json"] {
        let p = dir.join("resources").join(name);
        if p.exists() {
            preserved.push(format!("resources/{name}"));
        }
    }

    // 4) 刷新各客户端的 Skill（规则库不随包，技能目录里已有的规则文件同样不动）
    let mut skill_refreshed = false;
    if !args.no_skill {
        let skill_args = SkillArgs {
            command: SkillCommand::Install {
                client: "all".to_string(),
                dir: Vec::new(),
                force: true,
            },
        };
        match crate::commands::skill::run(&skill_args, json_out) {
            Ok(()) => skill_refreshed = true,
            Err(e) => eprintln!("提示：技能刷新失败（{e}），可稍后手动执行 `agent-meituan skill install --client all --force`"),
        }
    }

    let summary = json!({
        "dry_run": false,
        "from": current,
        "to": tag,
        "platform": platform,
        "install_dir": dir.display().to_string(),
        "checksum_verified": checksum_ok,
        "replaced": replaced,
        "preserved": preserved,
        "skill_refreshed": skill_refreshed,
    });

    if json_out {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        println!("更新完成：{current} → {tag}（{platform}）");
        match checksum_ok {
            Some(true) => println!("  校验：SHA256SUMS 已通过"),
            Some(false) => println!("  校验：与 SHA256SUMS 不一致（已在替换前中止，不应出现此提示）"),
            None => println!("  校验：未取到 SHA256SUMS，本次未做哈希校验"),
        }
        for r in &replaced {
            println!("  ✔ {r}");
        }
        if !preserved.is_empty() {
            println!("  保留未动：{}", preserved.join("、"));
        }
        if !skill_refreshed && !args.no_skill {
            println!("  技能目录未刷新，请手动执行 `agent-meituan skill install --client all --force`");
        }
        println!("  下一步：运行 `agent-meituan doctor` 确认加签/会话/规则库状态。");
    }

    let _ = fs::remove_dir_all(&tmp);
    Ok(())
}
