//! AI-Infra-Guard (AIG) fingerprint adaptation.
//!
//! observer_ward 的指纹采用 Nuclei 风格的结构化 `Template`，而腾讯朱雀实验室
//! [AI-Infra-Guard](https://github.com/Tencent/AI-Infra-Guard) 的 AI 基础设施
//! 指纹采用一套 FOFA 风格的 matcher DSL（`body=`/`title=`/`header=`/`icon=`，
//! 以 `&&` / `||` 连接）。本模块负责把 AIG 指纹**适配为当前工具的 `Template`
//! 格式**，供 CLI（`--import-aig`）与 API（`POST /v1/fingerprints/import`）复用。
//!
//! 转换产物落地为普通 `custom` 指纹，并统一打上 `ai` 标签，便于在指纹管理接口
//! 中按 `tag=ai` 过滤。AIG 指纹数据按 Apache-2.0 许可证使用，转换后会在
//! `info.reference` / `info.metadata.source` 中保留归属声明。

use engine::template::Template;
use log::warn;
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::Path;

/// AIG 仓库地址，用于在转换产物中保留 Apache-2.0 归属。
pub const AIG_ATTRIBUTION: &str = "https://github.com/Tencent/AI-Infra-Guard";

// ---------------------------------------------------------------------------
// AIG 原始格式
// ---------------------------------------------------------------------------

/// 一条 AIG 指纹文件的反序列化结构。
#[derive(Debug, Clone, Deserialize)]
pub struct AigFingerprint {
  pub info: AigInfo,
  #[serde(default)]
  pub http: Vec<AigRule>,
  /// AIG 把版本提取规则单列为 `version` 块。
  #[serde(default)]
  pub version: Vec<AigRule>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AigInfo {
  pub name: String,
  #[serde(default)]
  pub author: Option<String>,
  #[serde(default)]
  pub severity: Option<String>,
  /// AIG 使用 `desc`，对应 `Template` 的 `description`。
  #[serde(default)]
  pub desc: Option<String>,
  #[serde(default)]
  pub metadata: BTreeMap<String, Json>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AigRule {
  #[serde(default)]
  pub method: Option<String>,
  pub path: String,
  /// matcher DSL 字符串列表（多条之间为 OR 关系）。
  #[serde(default)]
  pub matchers: Vec<String>,
  /// `version` 块使用单数 `extractor`。
  #[serde(default)]
  pub extractor: Option<AigExtractor>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AigExtractor {
  #[serde(default)]
  pub part: Option<String>,
  #[serde(default)]
  pub group: Option<usize>,
  pub regex: String,
}

// ---------------------------------------------------------------------------
// 转换结果
// ---------------------------------------------------------------------------

/// 单条指纹的转换结果。
#[derive(Debug)]
pub struct ConversionReport {
  /// 来源标识：文件名或 `document #N`。
  pub source: String,
  /// 转换成功的 `Template`，或失败原因。
  pub outcome: Result<ConvertedTemplate, String>,
}

/// 转换成功的指纹及转换过程中产生的告警（非致命）。
#[derive(Debug)]
pub struct ConvertedTemplate {
  pub template: Template,
  pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// matcher DSL 解析
// ---------------------------------------------------------------------------

/// matcher 之间 / matcher 内部多词之间的逻辑关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Logic {
  And,
  #[default]
  Or,
}

/// 一条 DSL 字符串解析后的产物，按 part 归桶。
#[derive(Debug, Default)]
struct DslParts {
  logic: Logic,
  body: Vec<String>,
  header: Vec<String>,
  title: Vec<String>,
  icon: Vec<String>,
}

/// 把单条 matcher DSL 字符串（如 `body="X" && header="Y"`）解析为 [`DslParts`]。
///
/// 解析器逐字符扫描，能正确处理值内部的转义引号 `\"`，比简单的分隔更稳健。
/// 当前 AIG 数据中 `&&` 与 `||` 不会在同一条 DSL 中混用，若遇到混用则返回错误。
fn parse_dsl(dsl: &str) -> Result<DslParts, String> {
  let chars: Vec<char> = dsl.chars().collect();
  let len = chars.len();
  let mut i = 0;
  let mut parts = DslParts::default();
  let mut op: Option<Logic> = None;

  let skip_ws = |i: &mut usize| {
    while *i < len && chars[*i].is_whitespace() {
      *i += 1;
    }
  };

  loop {
    skip_ws(&mut i);
    if i >= len {
      break;
    }
    // 读取 key
    let key_start = i;
    while i < len && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '_' | '.' | '-')) {
      i += 1;
    }
    if i == key_start {
      return Err(format!("expected matcher key near offset {i}"));
    }
    let key: String = chars[key_start..i].iter().collect();
    skip_ws(&mut i);
    if i >= len || chars[i] != '=' {
      return Err(format!("expected '=' after key '{key}'"));
    }
    i += 1;
    skip_ws(&mut i);
    if i >= len || chars[i] != '"' {
      return Err(format!("expected '\"' for value of key '{key}'"));
    }
    i += 1;
    // 读取带转义的值
    let mut value = String::new();
    loop {
      if i >= len {
        return Err(format!("unterminated value for key '{key}'"));
      }
      let c = chars[i];
      if c == '\\' && i + 1 < len && chars[i + 1] == '"' {
        value.push('"');
        i += 2;
        continue;
      }
      if c == '"' {
        i += 1;
        break;
      }
      value.push(c);
      i += 1;
    }
    push_term(&mut parts, &key, value);
    // 读取连接符
    skip_ws(&mut i);
    if i >= len {
      break;
    }
    let this_op = if i + 1 < len && chars[i] == '&' && chars[i + 1] == '&' {
      Logic::And
    } else if i + 1 < len && chars[i] == '|' && chars[i + 1] == '|' {
      Logic::Or
    } else {
      return Err(format!("expected '&&' or '||' near offset {i}"));
    };
    i += 2;
    match op {
      Some(prev) if prev != this_op => {
        return Err("mixed '&&' and '||' in one matcher is not supported".into());
      }
      _ => op = Some(this_op),
    }
  }

  if parts.body.is_empty()
    && parts.header.is_empty()
    && parts.title.is_empty()
    && parts.icon.is_empty()
  {
    return Err("no usable matcher term in DSL".into());
  }
  parts.logic = op.unwrap_or(Logic::Or);
  Ok(parts)
}

/// 把一个 `key="value"` 词项按 key 归桶。无法识别的 key 会被忽略。
fn push_term(parts: &mut DslParts, key: &str, value: String) {
  match key {
    "body" | "html" | "http.html" => parts.body.push(value),
    "header" => parts.header.push(value),
    "title" | "http.title" => parts.title.push(value),
    // AIG 用 `icon`，同时兼容 FOFA `icon_hash` / Shodan `http.favicon.hash`。
    "icon" | "icon_hash" | "http.favicon.hash" => {
      for h in value.split(',') {
        let h = h.trim();
        if !h.is_empty() {
          parts.icon.push(h.to_string());
        }
      }
    }
    other => warn!("aig: ignored unsupported matcher key '{other}'"),
  }
}

/// 转义正则元字符，使字面量可安全嵌入 `title` 的正则匹配。
fn regex_escape(s: &str) -> String {
  let mut out = String::with_capacity(s.len());
  for c in s.chars() {
    if matches!(
      c,
      '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
    ) {
      out.push('\\');
    }
    out.push(c);
  }
  out
}

/// 用 [`DslParts`] 构建一组 matcher JSON 以及 matcher 之间的逻辑关系。
fn build_matchers(parts: &DslParts) -> (Logic, Vec<Json>) {
  let mut matchers = Vec::new();
  let and = parts.logic == Logic::And;
  // body / header：同 part 多词合并为一个 word matcher，AND 时设 condition=and。
  if !parts.body.is_empty() {
    matchers.push(word_matcher("body", &parts.body, and));
  }
  if !parts.header.is_empty() {
    matchers.push(word_matcher("header", &parts.header, and));
  }
  // title：AIG `title=` 语义为 HTML <title> 内容匹配，落到 body 的正则 matcher。
  for t in &parts.title {
    matchers.push(json!({
      "type": "regex",
      "part": "body",
      "regex": [format!("(?mi)<title[^>]*>{}.*?</title>", regex_escape(t))],
    }));
  }
  // icon：favicon 哈希 matcher。
  if !parts.icon.is_empty() {
    let mut hash = parts.icon.clone();
    hash.sort();
    hash.dedup();
    matchers.push(json!({ "type": "favicon", "hash": hash }));
  }
  (parts.logic, matchers)
}

fn word_matcher(part: &str, words: &[String], and: bool) -> Json {
  let mut w: Vec<String> = words.to_vec();
  w.sort();
  w.dedup();
  let mut m = json!({ "type": "word", "part": part, "words": w });
  if and && words.len() > 1 {
    m["condition"] = json!("and");
  }
  m
}

// ---------------------------------------------------------------------------
// AIG -> Template
// ---------------------------------------------------------------------------

const KNOWN_SEVERITY: &[&str] = &["unknown", "info", "low", "medium", "high", "critical"];

/// 把 `info.name` 规范化为合法的指纹 id（`[a-z0-9_.:-]`）。
fn sanitize_id(name: &str) -> String {
  let mut out = String::new();
  let mut prev_dash = false;
  for c in name.trim().to_lowercase().chars() {
    if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':') {
      out.push(c);
      prev_dash = false;
    } else if (c.is_whitespace() || matches!(c, '/' | '-')) && !prev_dash && !out.is_empty() {
      // 空白、斜杠与连字符统一折叠为单个 '-'，避免出现连续或前导 '-'。
      out.push('-');
      prev_dash = true;
    }
  }
  while out.ends_with('-') {
    out.pop();
  }
  out
}

/// 以 `http` 规则块的 matcher 状况判断该规则是否可用于检测。
fn rule_path(path: &str) -> Json {
  let p = if path.starts_with("{{BaseURL}}") {
    path.to_string()
  } else if let Some(stripped) = path.strip_prefix('/') {
    format!("{{{{BaseURL}}}}/{stripped}")
  } else {
    format!("{{{{BaseURL}}}}/{path}")
  };
  json!([p])
}

/// 把单条 AIG 检测规则转换为 `http` 请求 JSON。失败时返回 `Err`，
/// 部分 DSL 解析失败则记入 `warnings` 并跳过对应 matcher。
fn convert_http_rule(
  rule: &AigRule,
  idx: usize,
  warnings: &mut Vec<String>,
) -> Result<Json, String> {
  let method = rule
    .method
    .clone()
    .unwrap_or_else(|| "GET".into())
    .to_uppercase();
  let mut all_matchers: Vec<Json> = Vec::new();
  let mut logics: Vec<Logic> = Vec::new();
  for dsl in &rule.matchers {
    match parse_dsl(dsl) {
      Ok(parts) => {
        let (logic, matchers) = build_matchers(&parts);
        if logic == Logic::And && matchers.len() > 1 && rule.matchers.len() > 1 {
          warnings.push(format!(
            "rule[{idx}]: cross-part AND in a multi-matcher block degraded to OR"
          ));
        }
        logics.push(logic);
        all_matchers.extend(matchers);
      }
      Err(e) => warnings.push(format!("rule[{idx}]: skip matcher ({e}): {dsl}")),
    }
  }
  if all_matchers.is_empty() {
    return Err(format!("rule[{idx}]: no usable matcher"));
  }
  let mut req =
    json!({ "method": method, "path": rule_path(&rule.path), "matchers": all_matchers });
  // 仅当全部 DSL 一致为 AND 时，整条请求的 matchers-condition 才设为 and。
  if all_matchers.len() > 1 && logics.iter().all(|l| *l == Logic::And) {
    req["matchers-condition"] = json!("and");
  }
  Ok(req)
}

/// 把 AIG `version` 规则转换为带 regex extractor 的 `http` 请求 JSON。
fn convert_version_rule(rule: &AigRule) -> Option<Json> {
  let ex = rule.extractor.as_ref()?;
  let method = rule
    .method
    .clone()
    .unwrap_or_else(|| "GET".into())
    .to_uppercase();
  Some(json!({
    "method": method,
    "path": rule_path(&rule.path),
    "extractors": [{
      "type": "regex",
      "name": "version",
      "part": ex.part.clone().unwrap_or_else(|| "body".into()),
      "group": ex.group.unwrap_or(1),
      "regex": [ex.regex.clone()],
    }],
  }))
}

/// 把一条 AIG 指纹转换为 observer_ward 的 [`Template`]。
pub fn convert_aig(aig: &AigFingerprint) -> Result<ConvertedTemplate, String> {
  let mut warnings: Vec<String> = Vec::new();

  let id = sanitize_id(&aig.info.name);
  if id.is_empty() {
    return Err(format!("cannot derive id from name '{}'", aig.info.name));
  }

  // 检测规则
  let mut http: Vec<Json> = Vec::new();
  for (idx, rule) in aig.http.iter().enumerate() {
    match convert_http_rule(rule, idx, &mut warnings) {
      Ok(req) => http.push(req),
      Err(e) => warnings.push(e),
    }
  }
  if http.is_empty() {
    return Err("no usable http detection rule after conversion".into());
  }
  // 版本提取规则
  for rule in &aig.version {
    match convert_version_rule(rule) {
      Some(req) => http.push(req),
      None => warnings.push("version rule without extractor skipped".into()),
    }
  }

  // 严重度
  let severity = match aig.info.severity.as_deref().map(str::to_lowercase) {
    Some(s) if KNOWN_SEVERITY.contains(&s.as_str()) => s,
    Some(other) => {
      warnings.push(format!("unknown severity '{other}', fallback to 'info'"));
      "info".into()
    }
    None => "info".into(),
  };

  // 标签：product 居首，附加 detect/tech/ai，便于 nuclei 标签生成与 tag=ai 过滤。
  let product = aig
    .info
    .metadata
    .get("product")
    .and_then(|v| v.as_str())
    .map(str::to_string)
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| id.clone());
  let mut tags = vec!["detect".to_string(), "tech".to_string()];
  if !tags.contains(&product) {
    tags.push(product.clone());
  }
  tags.push("ai".to_string());

  // metadata：保留 AIG 原始元数据并追加归属来源。
  let mut metadata: serde_json::Map<String, Json> = aig
    .info
    .metadata
    .iter()
    .map(|(k, v)| (k.clone(), v.clone()))
    .collect();
  metadata
    .entry("source".to_string())
    .or_insert_with(|| json!("AI-Infra-Guard"));

  let info = json!({
    "name": aig.info.name,
    "author": aig.info.author.clone().unwrap_or_else(|| "watcherlab".into()),
    "tags": tags.join(","),
    "description": aig.info.desc,
    "severity": severity,
    "reference": [AIG_ATTRIBUTION],
    "metadata": metadata,
  });

  let template_json = json!({ "id": id, "info": info, "http": http });
  let mut template: Template = serde_json::from_value(template_json)
    .map_err(|e| format!("template deserialize failed: {e}"))?;
  template
    .compile()
    .map_err(|e| format!("template compile failed: {e}"))?;

  Ok(ConvertedTemplate { template, warnings })
}

// ---------------------------------------------------------------------------
// 批量入口：多文档 YAML 与目录
// ---------------------------------------------------------------------------

/// 解析可能包含多个 YAML 文档的字符串，逐个转换。
pub fn convert_yaml_documents(yaml: &str) -> Vec<ConversionReport> {
  let mut reports = Vec::new();
  for (n, doc) in serde_yaml::Deserializer::from_str(yaml).enumerate() {
    let source = format!("document #{}", n + 1);
    match AigFingerprint::deserialize(doc) {
      Ok(aig) => reports.push(ConversionReport {
        source,
        outcome: convert_aig(&aig),
      }),
      Err(e) => reports.push(ConversionReport {
        source,
        outcome: Err(format!("yaml parse failed: {e}")),
      }),
    }
  }
  if reports.is_empty() {
    reports.push(ConversionReport {
      source: "input".into(),
      outcome: Err("no YAML document found".into()),
    });
  }
  reports
}

/// 收集一个文件或目录（递归）下的全部 AIG 指纹并转换。
pub fn collect_from_path(path: &Path) -> std::io::Result<Vec<ConversionReport>> {
  let mut reports = Vec::new();
  collect_into(path, &mut reports)?;
  Ok(reports)
}

fn collect_into(path: &Path, reports: &mut Vec<ConversionReport>) -> std::io::Result<()> {
  if path.is_dir() {
    let mut entries: Vec<_> = std::fs::read_dir(path)?
      .flatten()
      .map(|e| e.path())
      .collect();
    entries.sort();
    for entry in entries {
      collect_into(&entry, reports)?;
    }
    return Ok(());
  }
  let ext = path
    .extension()
    .and_then(|x| x.to_str())
    .unwrap_or_default();
  if ext != "yaml" && ext != "yml" {
    return Ok(());
  }
  let name = path
    .file_name()
    .and_then(|x| x.to_str())
    .unwrap_or("unknown")
    .to_string();
  let content = std::fs::read_to_string(path)?;
  match serde_yaml::from_str::<AigFingerprint>(&content) {
    Ok(aig) => reports.push(ConversionReport {
      source: name,
      outcome: convert_aig(&aig),
    }),
    Err(e) => reports.push(ConversionReport {
      source: name,
      outcome: Err(format!("yaml parse failed: {e}")),
    }),
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sanitize_id_handles_spaces_and_case() {
    assert_eq!(sanitize_id("mcp sse"), "mcp-sse");
    assert_eq!(sanitize_id("Ollama"), "ollama");
    assert_eq!(sanitize_id("a  / b"), "a-b");
    assert_eq!(sanitize_id("Next.js Chatbot"), "next.js-chatbot");
  }

  #[test]
  fn parse_dsl_single_term() {
    let p = parse_dsl(r#"body="Ollama is running""#).unwrap();
    assert_eq!(p.body, vec!["Ollama is running"]);
    assert_eq!(p.logic, Logic::Or);
  }

  #[test]
  fn parse_dsl_and_across_parts() {
    let p =
      parse_dsl(r#"body="An LM Studio API token is required" && header="x-powered-by: Express""#)
        .unwrap();
    assert_eq!(p.logic, Logic::And);
    assert_eq!(p.body.len(), 1);
    assert_eq!(p.header.len(), 1);
  }

  #[test]
  fn parse_dsl_or_with_escaped_quotes() {
    let p =
      parse_dsl(r#"title="Dify" || icon="97378986" || body="\"public-edition\":\"SELF_HOSTED\"""#)
        .unwrap();
    assert_eq!(p.logic, Logic::Or);
    assert_eq!(p.title, vec!["Dify"]);
    assert_eq!(p.icon, vec!["97378986"]);
    assert_eq!(p.body, vec![r#""public-edition":"SELF_HOSTED""#]);
  }

  #[test]
  fn parse_dsl_rejects_mixed_logic() {
    assert!(parse_dsl(r#"body="a" && body="b" || body="c""#).is_err());
  }

  #[test]
  fn convert_ollama_like_fingerprint() {
    let yaml = r#"
info:
  name: ollama
  author: watcherlab
  severity: info
  desc: run LLMs locally
  metadata:
    product: ollama
    vendor: ollama
http:
  - method: GET
    path: '/'
    matchers:
      - body="Ollama is running"
version:
  - method: GET
    path: '/api/version'
    extractor:
      part: body
      group: 1
      regex: '{"version":"(\d+\.\d+\.?\d+?)"}'
"#;
    let aig: AigFingerprint = serde_yaml::from_str(yaml).unwrap();
    let converted = convert_aig(&aig).unwrap();
    let t = &converted.template;
    assert_eq!(t.id, "ollama");
    assert!(t.info.tags.contains(&"ai".to_string()));
    assert!(t.info.tags.contains(&"ollama".to_string()));
    // 1 条检测规则 + 1 条版本规则
    assert_eq!(t.requests.http.len(), 2);
  }

  #[test]
  fn convert_and_matchers_set_condition() {
    let yaml = r#"
info:
  name: llmstudio
  severity: info
http:
  - method: GET
    path: '/'
    matchers:
      - 'body="token required" && header="x-powered-by: Express"'
"#;
    let aig: AigFingerprint = serde_yaml::from_str(yaml).unwrap();
    let converted = convert_aig(&aig).unwrap();
    let json = serde_json::to_value(&converted.template).unwrap();
    assert_eq!(json["http"][0]["matchers-condition"], "and");
  }
}
