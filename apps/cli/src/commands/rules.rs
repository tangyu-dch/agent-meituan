//! 规则库命令：把 `resources/rules.json`（唯一权威口径）暴露给人和 AI。
//!
//! SKILL.md 只做入口，真正的分类规则、品牌例外、金额口径、问法路由都在 rules.json 里，
//! 因此新增品牌或改口径不需要重新编译，也不需要改 Skill 正文。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::cli::{RulesArgs, RulesCommand};

#[derive(Debug, Clone, Default)]
struct Thresholds {
    inch: f64,
    cup: f64,
    pound: f64,
    hao: f64,
}

#[derive(Debug, Clone)]
struct BrandRules {
    name: String,
    aliases: Vec<String>,
    amount_total_excludes_voucher: bool,
    cake_keywords: Vec<String>,
    excludes: Vec<String>,
    notes: String,
}

#[derive(Debug, Clone)]
struct Intent {
    id: String,
    title: String,
    examples: Vec<String>,
    datasets: Vec<String>,
    steps: Vec<String>,
    answer_shape: Vec<String>,
}

#[derive(Debug, Clone)]
struct Rules {
    path: PathBuf,
    sources: Vec<PathBuf>,
    overlays: Vec<PathBuf>,
    voucher_keywords: Vec<String>,
    global_cake_keywords: Vec<String>,
    thresholds: Thresholds,
    default_excludes_voucher: bool,
    brands: Vec<BrandRules>,
    intents: Vec<Intent>,
    red_lines: Vec<String>,
    metrics: Value,
    review: Value,
    version: u64,
}

fn str_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn f64_of(value: Option<&Value>) -> Option<f64> {
    value.and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()))
}

fn bool_of(value: Option<&Value>, default: bool) -> bool {
    value.and_then(Value::as_bool).unwrap_or(default)
}

fn merge_json(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                match base_map.get_mut(key) {
                    Some(slot) => merge_json(slot, value),
                    None => {
                        base_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (Value::Array(base_arr), Value::Array(overlay_arr)) => merge_arrays(base_arr, overlay_arr),
        (base_value, overlay_value) => *base_value = overlay_value.clone(),
    }
}

/// 数组合并策略：
/// - 对象数组按 `name`（品牌）或 `id`（问题类型）合并，同名对象内字段再合并 → 只写要改的字段即可；
/// - 字符串数组做并集去重 → 只追加新关键字即可；
/// - 其它情况直接追加。
fn merge_arrays(base: &mut Vec<Value>, overlay: &[Value]) {
    fn key_of(value: &Value) -> Option<String> {
        value
            .get("name")
            .or_else(|| value.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    for item in overlay {
        let key = key_of(item);
        if let (Some(key), true) = (key.as_deref(), item.is_object()) {
            if let Some(slot) = base
                .iter_mut()
                .find(|existing| key_of(existing).as_deref() == Some(key))
            {
                merge_json(slot, item);
                continue;
            }
            base.push(item.clone());
            continue;
        }
        if item.is_string() {
            if !base.contains(item) {
                base.push(item.clone());
            }
            continue;
        }
        base.push(item.clone());
    }
}

impl Rules {
    fn env_path(key: &str) -> Option<PathBuf> {
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    /// 基础规则库：随包发布，升级时整体替换。这里的规则不要手改，改在叠加层。
    fn base_candidates() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(custom) = Self::env_path("AGENT_MEITUAN_RULES_FILE") {
            out.push(custom);
        }
        if let Some(schemas) = meituan_storage::builtin_resources_dir() {
            out.push(schemas.join("rules.json"));
            if let Some(parent) = schemas.parent() {
                out.push(parent.join("rules.json"));
            }
        }
        out.push(PathBuf::from("resources/rules.json"));
        out
    }

    /// 叠加层位置：用户自己的规则文件，升级不会被覆盖，后出现的会覆盖前面的同名字段。
    fn overlay_candidates() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(custom) = Self::env_path("AGENT_MEITUAN_RULES_OVERLAY") {
            out.push(custom);
        }
        if let Ok(dir) = meituan_session::default_data_dir() {
            out.push(dir.join("rules.local.json"));
        }
        out.push(PathBuf::from("resources/rules.local.json"));
        out
    }

    /// 推荐给用户放扩展规则的位置（目录不存在也会返回，用于提示）
    fn preferred_overlay_path() -> PathBuf {
        meituan_session::default_data_dir()
            .map(|dir| dir.join("rules.local.json"))
            .unwrap_or_else(|_| PathBuf::from("resources/rules.local.json"))
    }

    fn load() -> Result<Self> {
        let base_path = Self::base_candidates()
            .into_iter()
            .find(|p| p.is_file())
            .context(
                "未找到 rules.json（业务规则库）。规则库属于客户口径，不随 GitHub 发布的包分发：\n\
                 1) 有规则文件时，放到 <安装目录>\\resources\\rules.json，或\n\
                 2) 用环境变量 AGENT_MEITUAN_RULES_FILE=<规则文件路径> 指定，或\n\
                 3) 在 %APPDATA%\\agent-meituan\\rules.local.json 里写你自己的规则（叠加层，格式见 rules.local.example.json）\n\
                 本地打包（scripts\\package-release.ps1）会把规则库一起打进包里。",
            )?;
        let text = fs::read_to_string(&base_path)
            .with_context(|| format!("读取规则库失败：{}", base_path.display()))?;
        let mut raw: Value = serde_json::from_str(&text)
            .with_context(|| format!("解析规则库失败：{}", base_path.display()))?;

        let mut sources = vec![base_path.clone()];
        let mut overlays = Vec::new();
        for path in Self::overlay_candidates() {
            if !path.is_file() || path == base_path {
                continue;
            }
            let overlay_text = fs::read_to_string(&path)
                .with_context(|| format!("读取扩展规则失败：{}", path.display()))?;
            let overlay: Value = serde_json::from_str(&overlay_text)
                .with_context(|| format!("解析扩展规则失败：{}", path.display()))?;
            merge_json(&mut raw, &overlay);
            sources.push(path.clone());
            overlays.push(path);
        }

        let mut rules = Self::parse(raw, base_path)?;
        rules.sources = sources;
        rules.overlays = overlays;
        Ok(rules)
    }

    fn parse(raw: Value, path: PathBuf) -> Result<Self> {
        let classification = raw.get("classification").cloned().unwrap_or(Value::Null);
        let thresholds_raw = classification
            .get("spec_thresholds")
            .cloned()
            .unwrap_or(Value::Null);
        let thresholds = Thresholds {
            inch: f64_of(thresholds_raw.get("inch")).unwrap_or(4.0),
            cup: f64_of(thresholds_raw.get("cup")).unwrap_or(6.0),
            pound: f64_of(thresholds_raw.get("pound")).unwrap_or(1.0),
            hao: f64_of(thresholds_raw.get("hao")).unwrap_or(4.0),
        };

        let default_excludes_voucher = bool_of(
            raw.pointer("/classification/amount_total_excludes_voucher"),
            false,
        );

        let mut brands = Vec::new();
        for item in raw
            .get("brands")
            .and_then(Value::as_array)
            .or_else(|| raw.pointer("/brands").and_then(Value::as_array))
            .into_iter()
            .flatten()
        {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let excludes: Vec<String> = item
                .get("excludes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| {
                            let what = e.get("what").and_then(Value::as_str)?;
                            let scope = e.get("scope").and_then(Value::as_str).unwrap_or("");
                            Some(if scope.is_empty() {
                                what.to_string()
                            } else {
                                format!("{what}（{scope}）")
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            brands.push(BrandRules {
                name: name.to_string(),
                aliases: str_list(item.get("aliases")),
                amount_total_excludes_voucher: bool_of(
                    item.get("amount_total_excludes_voucher"),
                    default_excludes_voucher,
                ),
                cake_keywords: str_list(item.get("cake_keywords")),
                excludes,
                notes: item
                    .get("notes")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }

        let mut intents = Vec::new();
        for item in raw
            .get("qa_intents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            intents.push(Intent {
                id: id.to_string(),
                title: item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string(),
                examples: str_list(item.get("examples")),
                datasets: str_list(item.get("datasets")),
                steps: str_list(item.get("steps")),
                answer_shape: str_list(item.get("answer_shape")),
            });
        }

        Ok(Self {
            path,
            sources: Vec::new(),
            overlays: Vec::new(),
            voucher_keywords: {
                let list = str_list(classification.get("voucher_keywords"));
                if list.is_empty() {
                    vec!["券".to_string()]
                } else {
                    list
                }
            },
            global_cake_keywords: str_list(classification.get("global_cake_keywords")),
            thresholds,
            default_excludes_voucher,
            brands,
            intents,
            red_lines: str_list(raw.get("red_lines")),
            metrics: raw.get("metrics").cloned().unwrap_or(Value::Null),
            review: raw.get("review").cloned().unwrap_or(Value::Null),
            version: raw.get("version").and_then(Value::as_u64).unwrap_or(1),
        })
    }

    fn find_brand(&self, query: &str) -> Option<&BrandRules> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        self.brands
            .iter()
            .find(|b| b.name == q || b.aliases.iter().any(|a| a == q))
            .or_else(|| {
                self.brands.iter().find(|b| {
                    b.name.contains(q)
                        || q.contains(b.name.as_str())
                        || b.aliases
                            .iter()
                            .any(|a| a.contains(q) || q.contains(a.as_str()))
                })
            })
    }

    fn match_by_store_name(&self, store_name: &str) -> Option<&BrandRules> {
        self.brands.iter().find(|b| {
            store_name.contains(b.name.as_str())
                || b.aliases.iter().any(|a| store_name.contains(a.as_str()))
        })
    }

    fn intent_hits(&self, query: &str) -> Vec<(&Intent, usize)> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(&Intent, usize)> = self
            .intents
            .iter()
            .filter_map(|intent| {
                let mut score = 0usize;
                for ex in &intent.examples {
                    if q.contains(ex.as_str()) || ex.contains(q) {
                        score += 10;
                    }
                }
                if q.contains(intent.title.as_str()) {
                    score += 8;
                }
                for kw in ["蛋糕", "烘焙", "面包", "代金券", "券", "核销", "售卖", "应得",
                           "到账", "差评", "好评", "下线", "营业", "评分", "ROS", "曝光",
                           "转化", "外卖", "套餐", "销量", "退款"] {
                    if q.contains(kw) && (intent.title.contains(kw)
                        || intent.examples.iter().any(|e| e.contains(kw)))
                    {
                        score += 2;
                    }
                }
                (score > 0).then_some((intent, score))
            })
            .collect();
        hits.sort_by(|a, b| b.1.cmp(&a.1));
        hits
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Cake,
    Bakery,
    Voucher,
}

impl Category {
    fn label(self) -> &'static str {
        match self {
            Category::Cake => "蛋糕",
            Category::Bakery => "烘焙品",
            Category::Voucher => "代金券",
        }
    }
}

#[derive(Debug, Default, Clone)]
struct Specs {
    inch: Vec<f64>,
    cup: Vec<f64>,
    pound: Vec<f64>,
    hao: Vec<f64>,
    inch_raw: Option<String>,
}

fn cn_to_num(token: &str) -> Option<f64> {
    let digit = |c: char| -> Option<f64> {
        match c {
            '一' => Some(1.0),
            '二' => Some(2.0),
            '两' => Some(2.0),
            '三' => Some(3.0),
            '四' => Some(4.0),
            '五' => Some(5.0),
            '六' => Some(6.0),
            '七' => Some(7.0),
            '八' => Some(8.0),
            '九' => Some(9.0),
            _ => None,
        }
    };
    let cs: Vec<char> = token.chars().collect();
    match cs.as_slice() {
        [c] if *c == '十' => Some(10.0),
        [c] => digit(*c),
        ['十', b] => digit(*b).map(|v| 10.0 + v),
        [a, '十'] => digit(*a).map(|v| v * 10.0),
        [a, '十', b] => match (digit(*a), digit(*b)) {
            (Some(x), Some(y)) => Some(x * 10.0 + y),
            _ => None,
        },
        _ => None,
    }
}

fn parse_len(token: &str) -> Option<f64> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return t.parse::<f64>().ok();
    }
    cn_to_num(t)
}

fn is_number_char(c: char) -> bool {
    c.is_ascii_digit() || c == '.' || "一二两三四五六七八九十".contains(c)
}

fn parse_specs(name: &str) -> Specs {
    let cs: Vec<char> = name.chars().collect();
    let mut out = Specs::default();
    let mut i = 0usize;
    while i < cs.len() {
        let (unit, ulen): (&str, usize) = if cs[i] == '英' && i + 1 < cs.len() && cs[i + 1] == '寸' {
            ("inch", 2)
        } else if cs[i] == '寸' {
            ("inch", 1)
        } else if cs[i] == '磅' {
            ("pound", 1)
        } else if cs[i] == '号' {
            ("hao", 1)
        } else if cs[i] == '杯' {
            ("cup", 1)
        } else {
            i += 1;
            continue;
        };

        let mut end = i;
        if unit == "cup" && end > 0 && cs[end - 1] == '纸' {
            end -= 1;
        }
        let mut start = end;
        while start > 0 {
            let c = cs[start - 1];
            if is_number_char(c) || c == '+' {
                start -= 1;
            } else {
                break;
            }
        }
        let expr: String = cs[start..end].iter().collect();
        let values: Vec<f64> = expr.split('+').filter_map(parse_len).collect();
        if !values.is_empty() {
            match unit {
                "inch" => {
                    if out.inch_raw.is_none() {
                        out.inch_raw = Some(
                            values
                                .iter()
                                .map(|v| fmt_num(*v))
                                .collect::<Vec<_>>()
                                .join("+"),
                        );
                    }
                    out.inch.extend(values.iter().copied());
                }
                "cup" => out.cup.extend(values.iter().copied()),
                "pound" => out.pound.extend(values.iter().copied()),
                "hao" => out.hao.extend(values.iter().copied()),
                _ => {}
            }
        }
        i += ulen;
    }
    out
}

fn max_of(values: &[f64]) -> Option<f64> {
    values
        .iter()
        .copied()
        .fold(None, |acc: Option<f64>, v| match acc {
            Some(a) if a > v => Some(a),
            _ => Some(v),
        })
}

fn fmt_num(v: f64) -> String {
    if (v.fract()).abs() < f64::EPSILON {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

#[derive(Debug, Clone)]
struct Classified {
    name: String,
    category: Category,
    spec_unit: Option<&'static str>,
    spec_value: Option<f64>,
    inch_raw: Option<String>,
    inch_max: Option<f64>,
    cake_size: Option<String>,
    reason: String,
}

fn classify(name: &str, brand: Option<&BrandRules>, rules: &Rules) -> Classified {
    let trimmed = name.trim();
    let specs = parse_specs(trimmed);

    let mut result = Classified {
        name: trimmed.to_string(),
        category: Category::Bakery,
        spec_unit: None,
        spec_value: None,
        inch_raw: specs.inch_raw.clone(),
        inch_max: max_of(&specs.inch),
        cake_size: None,
        reason: String::new(),
    };

    if let Some(kw) = rules
        .voucher_keywords
        .iter()
        .find(|k| trimmed.contains(k.as_str()))
    {
        result.category = Category::Voucher;
        result.reason = format!("品名包含「{kw}」，按代金券单列");
        return result;
    }

    if let Some(kw) = rules
        .global_cake_keywords
        .iter()
        .find(|k| trimmed.contains(k.as_str()))
    {
        result.category = Category::Cake;
        result.reason = format!("命中全品牌关键字「{kw}」");
        return result;
    }
    if let Some(b) = brand {
        if let Some(kw) = b.cake_keywords.iter().find(|k| trimmed.contains(k.as_str())) {
            result.category = Category::Cake;
            result.reason = format!("命中 {} 的品牌关键字「{kw}」", b.name);
            return result;
        }
    }

    let checks = [
        ("inch", specs.inch.as_slice(), rules.thresholds.inch),
        ("cup", specs.cup.as_slice(), rules.thresholds.cup),
        ("pound", specs.pound.as_slice(), rules.thresholds.pound),
        ("hao", specs.hao.as_slice(), rules.thresholds.hao),
    ];
    for (unit, values, limit) in checks {
        if let Some(v) = max_of(values) {
            result.spec_unit = Some(unit);
            result.spec_value = Some(v);
            result.cake_size = Some(match unit {
                "inch" => match &specs.inch_raw {
                    Some(raw) if specs.inch.len() > 1 => format!("多层 {raw}"),
                    _ => format!("{} 寸", fmt_num(v)),
                },
                "cup" => format!("{} 杯", fmt_num(v)),
                "pound" => format!("{} 磅", fmt_num(v)),
                _ => format!("{} 号", fmt_num(v)),
            });
            if v >= limit {
                result.category = Category::Cake;
                result.reason = format!("规格 {v} {unit} ≥ 达标线 {limit}");
            } else {
                result.reason = format!("规格 {v} {unit} < 达标线 {limit}，归烘焙品");
            }
            return result;
        }
    }

    result.reason = "无可用规格（寸/杯/磅/号），归烘焙品".to_string();
    result
}

fn classified_json(c: &Classified) -> Value {
    json!({
        "name": c.name,
        "category": c.category.label(),
        "spec_unit": c.spec_unit,
        "spec_value": c.spec_value,
        "inch_raw": c.inch_raw,
        "inch_max": c.inch_max,
        "cake_size": c.cake_size,
        "reason": c.reason,
    })
}

fn latest_store_details() -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir("downloads").ok()?.flatten() {
        let path = entry.path();
        let name = path.file_name()?.to_string_lossy().to_string();
        if !name.starts_with("store_details") || !name.ends_with(".csv") {
            continue;
        }
        let modified = entry.metadata().ok()?.modified().ok()?;
        if best.as_ref().map(|(t, _)| modified > *t).unwrap_or(true) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, p)| p)
}

fn read_column(path: &Path, column: &str) -> Result<Vec<String>> {
    let text =
        fs::read_to_string(path).with_context(|| format!("读取 CSV 失败：{}", path.display()))?;
    let rows = meituan_storage::parse_csv_to_json_array(&text)
        .with_context(|| format!("解析 CSV 失败：{}", path.display()))?;
    let mut out = Vec::new();
    for row in rows {
        let value = row
            .get(column)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !value.is_empty() {
            out.push(value.to_string());
        }
    }
    Ok(out)
}

pub fn run(args: &RulesArgs, json_out: bool) -> Result<()> {
    let rules = Rules::load()?;
    match &args.command {
        RulesCommand::List => cmd_list(&rules, json_out),
        RulesCommand::Show { brand } => cmd_show(&rules, brand.as_deref(), json_out),
        RulesCommand::Detect {
            input,
            column,
            limit,
        } => cmd_detect(&rules, input.as_deref(), column, *limit, json_out),
        RulesCommand::Classify {
            brand,
            names,
            input,
            column,
        } => cmd_classify(
            &rules,
            brand.as_deref(),
            names,
            input.as_deref(),
            column,
            json_out,
        ),
        RulesCommand::Intent { query } => cmd_intent(&rules, query, json_out),
        RulesCommand::Path => cmd_path(&rules, json_out),
        RulesCommand::Check => cmd_check(&rules, json_out),
    }
}

fn cmd_path(rules: &Rules, json_out: bool) -> Result<()> {
    let preferred = Rules::preferred_overlay_path();
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "base": rules.path,
                "loaded": rules.sources,
                "overlays": rules.overlays,
                "overlay_candidates": Rules::overlay_candidates(),
                "preferred_overlay": preferred,
                "env": {
                    "AGENT_MEITUAN_RULES_FILE": "整体替换基础规则库（调试用）",
                    "AGENT_MEITUAN_RULES_OVERLAY": "指定扩展规则文件",
                }
            }))?
        );
        return Ok(());
    }

    println!("基础规则库：{}", rules.path.display());
    if rules.overlays.is_empty() {
        println!("扩展规则：未加载（还没有扩展文件）");
    } else {
        for path in &rules.overlays {
            println!("扩展规则：{}", path.display());
        }
    }
    println!("建议放置：{}", preferred.display());
    if !preferred.is_file() {
        println!("（该文件不存在；新建它即可追加品牌、关键字、阈值，不会影响基础规则库）");
    }
    println!();
    println!("扩展文件写法：只写要改或要加的部分，JSON 合并规则如下");
    println!("  对象            → 逐字段覆盖，未提到的字段保留");
    println!("  品牌/问题数组   → 按 name / id 匹配，同名的只覆盖写的字段，新名字则追加");
    println!("  字符串数组      → 并集去重（例如往 cake_keywords 里加一个关键字）");
    Ok(())
}

fn cmd_list(rules: &Rules, json_out: bool) -> Result<()> {
    if json_out {
        let brands: Vec<Value> = rules
            .brands
            .iter()
            .map(|b| {
                json!({
                    "name": b.name,
                    "aliases": b.aliases,
                    "amount_total_excludes_voucher": b.amount_total_excludes_voucher,
                    "cake_keywords": b.cake_keywords,
                    "excludes": b.excludes,
                    "notes": b.notes,
                })
            })
            .collect();
        let intents: Vec<Value> = rules
            .intents
            .iter()
            .map(|i| json!({"id": i.id, "title": i.title, "datasets": i.datasets}))
            .collect();
        println!(
            "{}",
            json!({
                "ok": true,
                "rules_file": rules.path.display().to_string(),
                "version": rules.version,
                "categories": ["蛋糕", "烘焙品", "代金券"],
                "thresholds": {
                    "inch": rules.thresholds.inch,
                    "cup": rules.thresholds.cup,
                    "pound": rules.thresholds.pound,
                    "hao": rules.thresholds.hao,
                },
                "brands": brands,
                "intents": intents,
                "red_line_count": rules.red_lines.len(),
            })
        );
        return Ok(());
    }

    println!("规则库：{}（v{}）", rules.path.display(), rules.version);
    println!(
        "分类：蛋糕 / 烘焙品 / 代金券　达标线：寸≥{}、杯≥{}、磅≥{}、号≥{}",
        fmt_num(rules.thresholds.inch),
        fmt_num(rules.thresholds.cup),
        fmt_num(rules.thresholds.pound),
        fmt_num(rules.thresholds.hao)
    );
    println!("全品牌蛋糕关键字：{}", rules.global_cake_keywords.join("、"));
    println!("\n品牌口径：");
    for b in &rules.brands {
        let voucher = if b.amount_total_excludes_voucher {
            "金额总额剔除代金券"
        } else {
            "金额总额含代金券"
        };
        let kw = if b.cake_keywords.is_empty() {
            String::new()
        } else {
            format!("，蛋糕关键字：{}", b.cake_keywords.join("、"))
        };
        println!("- {}：{}{}", b.name, voucher, kw);
    }
    println!("\n可回答的问题类型：");
    for i in &rules.intents {
        println!("- [{}] {}（数据集：{}）", i.id, i.title, i.datasets.join("、"));
    }
    println!("\n红线 {} 条：agent-meituan rules show 查看详情", rules.red_lines.len());
    Ok(())
}

fn cmd_show(rules: &Rules, brand: Option<&str>, json_out: bool) -> Result<()> {
    if let Some(query) = brand {
        let found = rules.find_brand(query);
        let excludes = found
            .map(|b| b.amount_total_excludes_voucher)
            .unwrap_or(rules.default_excludes_voucher);
        let keywords = found.map(|b| b.cake_keywords.clone()).unwrap_or_default();
        let name = found.map(|b| b.name.clone()).unwrap_or(query.to_string());
        let brand_excludes = found.map(|b| b.excludes.clone()).unwrap_or_default();

        if json_out {
            println!(
                "{}",
                json!({
                    "ok": true,
                    "rules_file": rules.path.display().to_string(),
                    "brand": name,
                    "matched": found.is_some(),
                    "amount_total_excludes_voucher": excludes,
                    "amount_total_rule": if excludes { "金额总额 = 蛋糕 + 烘焙品（剔除代金券）" } else { "金额总额含代金券" },
                    "count_total_rule": "笔数总额始终含代金券",
                    "cake_keywords": keywords,
                    "global_cake_keywords": rules.global_cake_keywords,
                    "voucher_keywords": rules.voucher_keywords,
                    "excludes": brand_excludes,
                    "thresholds": {
                        "inch": rules.thresholds.inch,
                        "cup": rules.thresholds.cup,
                        "pound": rules.thresholds.pound,
                        "hao": rules.thresholds.hao,
                    },
                    "notes": found.map(|b| b.notes.clone()).unwrap_or_default(),
                    "review": rules.review,
                    "metrics": rules.metrics,
                    "red_lines": rules.red_lines,
                })
            );
            return Ok(());
        }

        println!("品牌：{name}");
        if found.is_none() {
            println!("（规则库里没有该品牌，按默认口径处理；如需例外请在 resources/rules.json 的 brands 里补一条）");
        }
        println!(
            "金额总额：{}",
            if excludes {
                "剔除代金券，总额 = 蛋糕 + 烘焙品"
            } else {
                "含代金券"
            }
        );
        println!("笔数总额：始终含代金券");
        println!(
            "蛋糕达标线：寸/英寸 ≥ {}，杯 ≥ {}，磅 ≥ {}，号 ≥ {}",
            fmt_num(rules.thresholds.inch),
            fmt_num(rules.thresholds.cup),
            fmt_num(rules.thresholds.pound),
            fmt_num(rules.thresholds.hao)
        );
        println!("全品牌蛋糕关键字：{}", rules.global_cake_keywords.join("、"));
        if keywords.is_empty() {
            println!("品牌专属蛋糕关键字：无");
        } else {
            println!("品牌专属蛋糕关键字：{}", keywords.join("、"));
        }
        if let Some(found) = found
            && !found.notes.is_empty()
        {
            println!("备注：{}", found.notes);
        }
        if let Some(summary) = rules.review.get("rule").and_then(Value::as_str) {
            println!("评价口径：{summary}");
        }
        println!("\n金额四层口径与红线：用 `agent-meituan rules show --json` 读取 metrics / red_lines");
        return Ok(());
    }

    // 不传品牌：看整份规则库
    if json_out {
        println!(
            "{}",
            json!({
                "ok": true,
                "rules_file": rules.path.display().to_string(),
                "version": rules.version,
                "metrics": rules.metrics,
                "review": rules.review,
                "red_lines": rules.red_lines,
                "brands": rules.brands.iter().map(|b| json!({
                    "name": b.name,
                    "amount_total_excludes_voucher": b.amount_total_excludes_voucher,
                    "cake_keywords": b.cake_keywords,
                    "excludes": b.excludes,
                    "notes": b.notes,
                })).collect::<Vec<_>>(),
                "intents": rules.intents.iter().map(|i| json!({
                    "id": i.id,
                    "title": i.title,
                    "examples": i.examples,
                    "datasets": i.datasets,
                    "steps": i.steps,
                    "answer_shape": i.answer_shape,
                })).collect::<Vec<_>>(),
            })
        );
        return Ok(());
    }

    println!("规则库：{}（v{}）\n", rules.path.display(), rules.version);
    println!("== 金额四层口径 ==");
    if let Some(layers) = rules.metrics.get("layers").and_then(Value::as_array) {
        for layer in layers {
            let name = layer.get("name").and_then(Value::as_str).unwrap_or("");
            let source = layer.get("source").and_then(Value::as_str).unwrap_or("");
            println!("- {name}：{source}");
        }
    }
    if let Some(line) = rules.metrics.get("naming_red_line").and_then(Value::as_str) {
        println!("\n{line}");
    }
    if let Some(rule) = rules.review.get("rule").and_then(Value::as_str) {
        println!("\n== 评价口径 ==\n{rule}");
    }
    println!("\n== 红线 ==");
    for (idx, line) in rules.red_lines.iter().enumerate() {
        println!("{}. {line}", idx + 1);
    }
    Ok(())
}

fn cmd_detect(
    rules: &Rules,
    input: Option<&Path>,
    column: &str,
    limit: usize,
    json_out: bool,
) -> Result<()> {
    let path = match input {
        Some(p) => p.to_path_buf(),
        None => latest_store_details().context(
            "downloads 目录下没有 store_details_*.csv；先执行 \
             `agent-meituan sync store_detail --var shop_id=<门店ID>` 或 sync_store_batch",
        )?,
    };
    let mut values = read_column(&path, column).unwrap_or_default();
    let used_column = if values.is_empty() && column == "brand_name" {
        values = read_column(&path, "store_name").unwrap_or_default();
        "store_name"
    } else {
        column
    };
    if values.is_empty() {
        bail!(
            "列 `{column}` 为空或不存在：{}。用 --column 指定实际列名（常见：brand_name / store_name）",
            path.display()
        );
    }

    let mut counts: Vec<(String, usize)> = Vec::new();
    for v in &values {
        if let Some(slot) = counts.iter_mut().find(|(k, _)| k == v) {
            slot.1 += 1;
        } else {
            counts.push((v.clone(), 1));
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total = values.len();

    let items: Vec<Value> = counts
        .iter()
        .take(limit)
        .map(|(name, count)| {
            let matched = rules.match_by_store_name(name);
            json!({
                "brand": name,
                "stores": count,
                "share_pct": if total == 0 { 0.0 } else { (*count as f64) * 100.0 / (total as f64) },
                "registered": matched.map(|b| b.name.clone()),
                "amount_total_excludes_voucher": matched.map(|b| b.amount_total_excludes_voucher),
            })
        })
        .collect();

    let suggested = items
        .iter()
        .find(|i| i.get("registered").map(|v| !v.is_null()).unwrap_or(false))
        .cloned();

    if json_out {
        println!(
            "{}",
            json!({
                "ok": true,
                "file": path.display().to_string(),
                "column": used_column,
                "rows": total,
                "brands": items,
                "suggested_brand": suggested,
            })
        );
        return Ok(());
    }

    println!(
        "门店档案：{}（列 {used_column}，共 {total} 行）",
        path.display()
    );
    for item in &items {
        let brand = item["brand"].as_str().unwrap_or("");
        let stores = item["stores"].as_u64().unwrap_or(0);
        let tag = match item["registered"].as_str() {
            Some(name) => format!("规则库已注册：{name}"),
            None => "未注册（按默认口径）".to_string(),
        };
        println!("- {brand}：{stores} 家（{tag}）");
    }
    if let Some(name) = suggested.and_then(|v| v["registered"].as_str().map(str::to_string)) {
        println!("\n建议当前品牌：{name}（后续统计用 --brand {name} 套用其口径）");
    }
    Ok(())
}

fn cmd_classify(
    rules: &Rules,
    brand: Option<&str>,
    names: &[String],
    input: Option<&Path>,
    column: &str,
    json_out: bool,
) -> Result<()> {
    let brand_rules = brand.and_then(|b| rules.find_brand(b));
    if let Some(b) = brand
        && brand_rules.is_none()
    {
        eprintln!("提示：规则库里没有品牌 `{b}`，本条按默认口径分类（不含品牌专属例外）");
    }

    let mut all_names: Vec<String> = names.to_vec();
    if let Some(path) = input {
        all_names.extend(read_column(path, column)?);
    }
    if all_names.is_empty() {
        bail!("没有可分类的商品名：传 --name \"6英寸水果蛋糕\" 或 --input <CSV> --column project_name");
    }

    let results: Vec<Classified> = all_names
        .iter()
        .map(|n| classify(n, brand_rules, rules))
        .collect();

    if json_out {
        let items: Vec<Value> = results.iter().map(classified_json).collect();
        println!(
            "{}",
            json!({
                "ok": true,
                "brand": brand_rules.map(|b| b.name.clone()).or_else(|| brand.map(str::to_string)),
                "count": items.len(),
                "items": items,
            })
        );
        return Ok(());
    }

    let mut counts = [0usize; 3];
    for item in &results {
        let tag = match item.category {
            Category::Cake => {
                counts[0] += 1;
                "蛋糕"
            }
            Category::Bakery => {
                counts[1] += 1;
                "烘焙品"
            }
            Category::Voucher => {
                counts[2] += 1;
                "代金券"
            }
        };
        let size = item
            .cake_size
            .as_deref()
            .map(|s| format!(" [{s}]"))
            .unwrap_or_default();
        println!("- {}{size} → {tag}（{}）", item.name, item.reason);
    }
    println!(
        "\n合计 {} 条：蛋糕 {}、烘焙品 {}、代金券 {}",
        results.len(),
        counts[0],
        counts[1],
        counts[2]
    );
    Ok(())
}

fn cmd_intent(rules: &Rules, query: &str, json_out: bool) -> Result<()> {
    let hits = rules.intent_hits(query);
    if hits.is_empty() {
        if json_out {
            println!(
                "{}",
                json!({"ok": false, "query": query, "error": "规则库没有匹配的问题类型"})
            );
            return Ok(());
        }
        println!("规则库没有匹配「{query}」的问题类型，可用类型：");
        for i in &rules.intents {
            println!("- {}：{}", i.id, i.title);
        }
        return Ok(());
    }

    let top = hits[0].0;
    if json_out {
        let all: Vec<Value> = hits
            .iter()
            .map(|(i, score)| {
                json!({
                    "id": i.id,
                    "title": i.title,
                    "score": score,
                    "datasets": i.datasets,
                    "steps": i.steps,
                    "answer_shape": i.answer_shape,
                })
            })
            .collect();
        println!(
            "{}",
            json!({
                "ok": true,
                "query": query,
                "intent": top.id,
                "matched": all,
                "rules_file": rules.path.display().to_string(),
            })
        );
        return Ok(());
    }

    println!("问题：{query}\n命中意图：{}（{}）", top.id, top.title);
    println!("数据集：{}", top.datasets.join("、"));
    println!("\n执行步骤：");
    for (idx, step) in top.steps.iter().enumerate() {
        println!("{}. {step}", idx + 1);
    }
    if !top.answer_shape.is_empty() {
        println!("\n回答应包含：{}", top.answer_shape.join("；"));
    }
    if hits.len() > 1 {
        println!("\n其他可能：{}", hits[1..].iter().map(|(i, _)| i.id.clone()).collect::<Vec<_>>().join("、"));
    }
    Ok(())
}

fn cmd_check(rules: &Rules, json_out: bool) -> Result<()> {
    let mut problems: Vec<String> = Vec::new();
    if rules.brands.is_empty() {
        problems.push("brands 为空".to_string());
    }
    let mut seen = Vec::new();
    for b in &rules.brands {
        if seen.contains(&b.name) {
            problems.push(format!("品牌重名：{}", b.name));
        }
        seen.push(b.name.clone());
    }
    for (label, v) in [
        ("inch", rules.thresholds.inch),
        ("cup", rules.thresholds.cup),
        ("pound", rules.thresholds.pound),
        ("hao", rules.thresholds.hao),
    ] {
        if !(v > 0.0) {
            problems.push(format!("阈值 {label} 不是正数：{v}"));
        }
    }
    if rules.intents.is_empty() {
        problems.push("qa_intents 为空（问答路由不可用）".to_string());
    }
    for intent in &rules.intents {
        if intent.datasets.is_empty() {
            problems.push(format!("意图 {} 没有指定 datasets", intent.id));
        }
    }
    if rules.red_lines.is_empty() {
        problems.push("red_lines 为空".to_string());
    }

    if json_out {
        println!(
            "{}",
            json!({
                "ok": problems.is_empty(),
                "rules_file": rules.path.display().to_string(),
                "version": rules.version,
                "brands": rules.brands.len(),
                "intents": rules.intents.len(),
                "red_lines": rules.red_lines.len(),
                "problems": problems,
            })
        );
    } else if problems.is_empty() {
        println!(
            "规则库自检通过：{} 个品牌、{} 类问法、{} 条红线（{}）",
            rules.brands.len(),
            rules.intents.len(),
            rules.red_lines.len(),
            rules.path.display()
        );
    } else {
        println!("规则库自检发现 {} 个问题：", problems.len());
        for p in &problems {
            println!("- {p}");
        }
        bail!("规则库校验未通过");
    }
    Ok(())
}