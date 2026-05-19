//! Fingerprint management endpoints and nuclei-targeted scanning.
//!
//! Custom fingerprints are persisted as individual YAML files under
//! `<config_dir>/custom_fingerprints/<id>.yaml`. Built-in fingerprints loaded
//! from the bundled JSON files remain read-only.

use crate::api::{TokenAuth, validator};
use crate::cli::ObserverWardConfig;
use crate::nuclei::{NucleiRunner, gen_nuclei_tags};
use crate::runner::ObserverWardRunner;
use crate::{FingerprintResult, parse_yaml};
use actix_web::{HttpResponse, Responder, delete, get, post, put, web};
use actix_web_httpauth::extractors::bearer::BearerAuth;
use engine::execute::ClusterType;
use engine::results::NameNuclei;
use engine::slinger::http::uri::Uri;
use engine::template::Template;
use engine::template::cluster::cluster_templates;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, RwLock};

#[cfg(feature = "asynq_task")]
use crate::worker::AsynqClient;

pub const CUSTOM_DIR_NAME: &str = "custom_fingerprints";
const DEFAULT_PAGE_SIZE: usize = 50;
const MAX_PAGE_SIZE: usize = 200;
/// 由 AIG 适配导入的 AI 指纹统一携带该标签，用于在指纹管理接口中按 AI 维度过滤。
const AI_TAG: &str = "ai";

/// 判断一条指纹是否为 AI 指纹（携带 `ai` 标签）。
fn is_ai_template(t: &Template) -> bool {
  t.info.tags.iter().any(|tag| tag == AI_TAG)
}

/// 内置指纹（web/service JSON，约 3000+ 条、1MB+）在进程内只解析一次后缓存。
/// 这些文件在服务运行期间不变；唯一会改写它们的 `update_fingerprint` 操作
/// 会通过 [`invalidate_builtin_cache`] 主动失效缓存。
///
/// 此前每个指纹管理请求都会调用 `config.templates()` 重新读盘并反序列化
/// 整个指纹库，单请求耗时数秒——缓存后降为一次性成本。
static BUILTIN_CACHE: RwLock<Option<Arc<Vec<Template>>>> = RwLock::new(None);

/// 返回内置指纹列表，首次调用时加载并缓存，后续命中缓存零解析开销。
fn builtin_templates(config: &ObserverWardConfig) -> Arc<Vec<Template>> {
  if let Ok(guard) = BUILTIN_CACHE.read()
    && let Some(cached) = guard.as_ref()
  {
    return cached.clone();
  }
  let loaded = Arc::new(config.templates());
  if let Ok(mut guard) = BUILTIN_CACHE.write() {
    *guard = Some(loaded.clone());
  }
  loaded
}

/// 在内置指纹文件被 `update_fingerprint` 改写后清空缓存，
/// 使下一次请求重新加载最新指纹库。
pub fn invalidate_builtin_cache() {
  if let Ok(mut guard) = BUILTIN_CACHE.write() {
    *guard = None;
  }
}

/// Returns the directory that holds user-managed fingerprint YAML files,
/// creating it if missing.
pub fn ensure_custom_dir(config_dir: &Path) -> std::io::Result<PathBuf> {
  let dir = config_dir.join(CUSTOM_DIR_NAME);
  if !dir.exists() {
    fs::create_dir_all(&dir)?;
  }
  Ok(dir)
}

fn validate_id(id: &str) -> Result<(), String> {
  if id.is_empty() || id.len() > 128 {
    return Err("id must be 1..=128 characters".into());
  }
  if !id
    .chars()
    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':')
  {
    return Err("id may only contain [A-Za-z0-9_.:-]".into());
  }
  if id.contains("..") || id.starts_with('.') {
    return Err("id must not contain '..' or leading '.'".into());
  }
  Ok(())
}

fn id_to_filename(id: &str) -> String {
  format!("{}.yaml", id.replace(':', "_"))
}

fn custom_path(config_dir: &Path, id: &str) -> Result<PathBuf, String> {
  validate_id(id)?;
  Ok(
    ensure_custom_dir(config_dir)
      .map_err(|e| format!("custom dir: {e}"))?
      .join(id_to_filename(id)),
  )
}

/// Loads every fingerprint stored under the custom directory.
pub fn load_custom_templates(config_dir: &Path) -> Vec<Template> {
  let dir = match ensure_custom_dir(config_dir) {
    Ok(d) => d,
    Err(err) => {
      warn!("custom fingerprints dir unavailable: {err}");
      return Vec::new();
    }
  };
  let entries = match fs::read_dir(&dir) {
    Ok(e) => e,
    Err(err) => {
      warn!("read custom dir failed: {err}");
      return Vec::new();
    }
  };
  let mut out = Vec::new();
  for entry in entries.flatten() {
    let path = entry.path();
    let ext = path
      .extension()
      .and_then(|x| x.to_str())
      .unwrap_or_default();
    if ext != "yaml" && ext != "yml" {
      continue;
    }
    match parse_yaml(&path) {
      Ok(t) => out.push(t),
      Err(err) => warn!("skip {}: {err}", path.display()),
    }
  }
  out
}

fn all_templates(config: &ObserverWardConfig) -> Vec<Template> {
  let mut t: Vec<Template> = builtin_templates(config).as_ref().clone();
  t.extend(load_custom_templates(&config.config_dir));
  t
}

/// 装入匹配引擎（ClusterType）的模板集合，是引擎装载的唯一来源。
///
/// `--no-builtin-fingerprint` 开启时跳过内置指纹库，引擎只装载自定义指纹
/// （即 AIG 适配导入的 AI 指纹）；关闭时为内置 + 自定义，与原行为一致。
pub fn engine_templates(config: &ObserverWardConfig) -> Vec<Template> {
  let mut t: Vec<Template> = if config.no_builtin_fingerprint {
    Vec::new()
  } else {
    builtin_templates(config).as_ref().clone()
  };
  t.extend(load_custom_templates(&config.config_dir));
  t
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FingerprintSource {
  Builtin,
  Custom,
}

/// 指纹列表的查询范围。默认 [`ListScope::Ai`]，即只返回 AI 指纹。
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ListScope {
  /// 只返回携带 `ai` 标签的 AI 指纹。
  #[default]
  Ai,
  /// 返回全部指纹（内置 + 自定义，含非 AI 指纹）。
  All,
}

#[derive(Debug, Serialize)]
pub struct FingerprintBrief {
  pub id: String,
  pub name: String,
  pub author: Vec<String>,
  pub tags: Vec<String>,
  pub severity: String,
  pub description: Option<String>,
  pub source: FingerprintSource,
}

impl From<(&Template, FingerprintSource)> for FingerprintBrief {
  fn from((t, source): (&Template, FingerprintSource)) -> Self {
    Self {
      id: t.id.clone(),
      name: t.info.name.clone(),
      author: t.info.author.clone(),
      tags: t.info.tags.clone(),
      severity: serde_json::to_value(&t.info.severity)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into()),
      description: t.info.description.clone(),
      source,
    }
  }
}

#[derive(Debug, Serialize)]
pub struct PaginatedFingerprints {
  pub total: usize,
  pub page: usize,
  pub size: usize,
  pub items: Vec<FingerprintBrief>,
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
  pub name: Option<String>,
  pub tag: Option<String>,
  pub severity: Option<String>,
  pub source: Option<FingerprintSource>,
  /// 查询范围，`ai`（默认，仅 AI 指纹）或 `all`（全部指纹）。
  pub scope: Option<ListScope>,
  pub page: Option<usize>,
  pub size: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct FingerprintDetail {
  pub source: FingerprintSource,
  #[serde(flatten)]
  pub template: Template,
}

#[derive(Debug, Serialize)]
struct ApiError {
  message: String,
}

fn err_json(status: actix_web::http::StatusCode, message: impl Into<String>) -> HttpResponse {
  HttpResponse::build(status).json(ApiError {
    message: message.into(),
  })
}

fn collect_with_source(
  config: &ObserverWardConfig,
) -> (Vec<(Template, FingerprintSource)>, HashSet<String>) {
  let custom = load_custom_templates(&config.config_dir);
  let custom_ids: HashSet<String> = custom.iter().map(|t| t.id.clone()).collect();
  let mut all: Vec<(Template, FingerprintSource)> = builtin_templates(config)
    .iter()
    .map(|t| {
      let src = if custom_ids.contains(&t.id) {
        FingerprintSource::Custom
      } else {
        FingerprintSource::Builtin
      };
      (t.clone(), src)
    })
    .collect();
  let known: HashSet<String> = all.iter().map(|(t, _)| t.id.clone()).collect();
  for t in custom {
    if !known.contains(&t.id) {
      all.push((t, FingerprintSource::Custom));
    }
  }
  (all, custom_ids)
}

/// 扫描指纹范围：`ai` = 仅携带 `ai` 标签的 AI 指纹，`all` = 引擎装载的全部指纹。
/// 作为 `POST /v1/observer_ward` 的可选 query 参数 `scope`，缺省为 `ai`（默认只扫 AI 指纹）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScanScope {
  /// 仅 AI 指纹（携带 `ai` 标签）。默认值。
  #[default]
  Ai,
  /// 全部指纹（内置 + 自定义）。
  All,
}

/// API Server 持有的双指纹聚类集：扫描请求按 [`ScanScope`] 选其一。
/// `ai` 为 `all` 中携带 `ai` 标签指纹的子集，二者在指纹热更新时一并重建。
pub struct ScanClusters {
  pub all: RwLock<ClusterType>,
  pub ai: RwLock<ClusterType>,
}

/// 由模板集分别构建「全部」与「仅 AI」两份聚类。
fn cluster_pair(templates: &[Template]) -> (ClusterType, ClusterType) {
  let ai: Vec<Template> = templates
    .iter()
    .filter(|t| is_ai_template(t))
    .cloned()
    .collect();
  (cluster_templates(templates), cluster_templates(&ai))
}

impl ScanClusters {
  /// 由引擎模板集构建双聚类。
  pub fn build(templates: &[Template]) -> Self {
    let (all, ai) = cluster_pair(templates);
    Self {
      all: RwLock::new(all),
      ai: RwLock::new(ai),
    }
  }
  /// 取指定范围聚类的克隆快照，供单次扫描使用。锁中毒时退化为空聚类。
  pub fn snapshot(&self, scope: ScanScope) -> ClusterType {
    let lock = match scope {
      ScanScope::All => &self.all,
      ScanScope::Ai => &self.ai,
    };
    lock.read().map(|g| g.clone()).unwrap_or_default()
  }
  /// 「全部」/「仅 AI」聚类的优化探针数，用于启动与重载日志。
  pub fn counts(&self) -> (usize, usize) {
    (
      self.all.read().map(|g| g.count()).unwrap_or(0),
      self.ai.read().map(|g| g.count()).unwrap_or(0),
    )
  }
}

/// 重建双聚类（指纹热更新后调用），返回「全部」聚类的优化探针数。
pub(crate) fn rebuild_cluster(
  config: &ObserverWardConfig,
  cl: &web::Data<ScanClusters>,
) -> Result<usize, String> {
  let (new_all, new_ai) = cluster_pair(&engine_templates(config));
  let count = new_all.count();
  *cl
    .all
    .write()
    .map_err(|_| "cluster lock poisoned".to_string())? = new_all;
  *cl
    .ai
    .write()
    .map_err(|_| "cluster lock poisoned".to_string())? = new_ai;
  Ok(count)
}

// ---------------------------------------------------------------------------
// CRUD endpoints
// ---------------------------------------------------------------------------

#[get("/v1/fingerprints")]
pub async fn list_fingerprints(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  query: web::Query<ListQuery>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let q = query.into_inner();
  let scope = q.scope.unwrap_or_default();
  let (all, _) = collect_with_source(cli_config.get_ref());
  let needle = q.name.as_deref().map(str::to_ascii_lowercase);
  let filtered: Vec<FingerprintBrief> = all
    .iter()
    .filter(|(t, source)| {
      // 默认只查询 AI 指纹；scope=all 时放开该限制。
      if scope == ListScope::Ai && !is_ai_template(t) {
        return false;
      }
      if let Some(s) = &q.source
        && s != source
      {
        return false;
      }
      if let Some(name) = &needle {
        let id_l = t.id.to_ascii_lowercase();
        let name_l = t.info.name.to_ascii_lowercase();
        if !id_l.contains(name) && !name_l.contains(name) {
          return false;
        }
      }
      if let Some(tag) = &q.tag
        && !t.info.tags.iter().any(|x| x == tag)
      {
        return false;
      }
      if let Some(sev) = &q.severity {
        let actual = serde_json::to_value(&t.info.severity)
          .ok()
          .and_then(|v| v.as_str().map(str::to_string))
          .unwrap_or_default();
        if actual != *sev {
          return false;
        }
      }
      true
    })
    .map(|(t, s)| FingerprintBrief::from((t, *s)))
    .collect();
  let total = filtered.len();
  let size = q.size.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE);
  let page = q.page.unwrap_or(1).max(1);
  let start = (page - 1) * size;
  let items: Vec<FingerprintBrief> = filtered.into_iter().skip(start).take(size).collect();
  HttpResponse::Ok().json(PaginatedFingerprints {
    total,
    page,
    size,
    items,
  })
}

#[derive(Debug, Serialize)]
pub struct TagSet {
  /// 去重后的标签数量。
  pub total: usize,
  /// 升序排列、去重后的标签集合。
  pub tags: Vec<String>,
}

/// Returns the deduplicated, sorted set of tags carried by all AI fingerprints
/// (those tagged `ai`). Useful for driving tag filters in management UIs.
///
/// 注册顺序须先于 `GET /v1/fingerprints/{id}`，否则 `tags` 会被动态段捕获。
#[get("/v1/fingerprints/tags")]
pub async fn list_fingerprint_tags(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let (all, _) = collect_with_source(cli_config.get_ref());
  let tags: BTreeSet<String> = all
    .iter()
    .filter(|(t, _)| is_ai_template(t))
    .flat_map(|(t, _)| t.info.tags.iter().cloned())
    .collect();
  let tags: Vec<String> = tags.into_iter().collect();
  HttpResponse::Ok().json(TagSet {
    total: tags.len(),
    tags,
  })
}

#[derive(Debug, Serialize)]
pub struct FingerprintName {
  pub id: String,
  pub name: String,
}

#[derive(Debug, Serialize)]
pub struct FingerprintNameSet {
  /// AI 指纹条目数量。
  pub total: usize,
  /// 按名称（再按 id）升序排列的 id+name 配对列表。
  pub items: Vec<FingerprintName>,
}

/// Returns the id+name pairs of every AI fingerprint (those tagged `ai`),
/// deduplicated by id and sorted by name. Useful for driving name pickers /
/// dropdowns in management UIs without paging through `/v1/fingerprints`.
///
/// 注册顺序须先于 `GET /v1/fingerprints/{id}`，否则 `names` 会被动态段捕获。
#[get("/v1/fingerprints/names")]
pub async fn list_fingerprint_names(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  // collect_with_source 已按 id 去重，每个指纹只出现一次。
  let (all, _) = collect_with_source(cli_config.get_ref());
  let mut items: Vec<FingerprintName> = all
    .iter()
    .filter(|(t, _)| is_ai_template(t))
    .map(|(t, _)| FingerprintName {
      id: t.id.clone(),
      name: t.info.name.clone(),
    })
    .collect();
  items.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
  HttpResponse::Ok().json(FingerprintNameSet {
    total: items.len(),
    items,
  })
}

#[get("/v1/fingerprints/{id}")]
pub async fn get_fingerprint(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  path: web::Path<String>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let id = path.into_inner();
  if let Err(err) = validate_id(&id) {
    return err_json(actix_web::http::StatusCode::BAD_REQUEST, err);
  }
  let (all, _) = collect_with_source(cli_config.get_ref());
  match all.into_iter().find(|(t, _)| t.id == id) {
    Some((template, source)) => HttpResponse::Ok().json(FingerprintDetail { source, template }),
    None => err_json(
      actix_web::http::StatusCode::NOT_FOUND,
      "fingerprint not found",
    ),
  }
}

fn write_custom_template(
  config: &ObserverWardConfig,
  template: &mut Template,
  expected_id: Option<&str>,
) -> Result<PathBuf, HttpResponse> {
  if let Some(eid) = expected_id
    && eid != template.id
  {
    return Err(err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      "path id does not match body id",
    ));
  }
  if let Err(err) = validate_id(&template.id) {
    return Err(err_json(actix_web::http::StatusCode::BAD_REQUEST, err));
  }
  if let Err(err) = template.compile() {
    return Err(err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      format!("invalid template: {err}"),
    ));
  }
  let path = custom_path(&config.config_dir, &template.id)
    .map_err(|e| err_json(actix_web::http::StatusCode::BAD_REQUEST, e))?;
  let yaml = serde_yaml::to_string(template).map_err(|e| {
    err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      format!("serialize yaml: {e}"),
    )
  })?;
  fs::write(&path, yaml).map_err(|e| {
    err_json(
      actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
      format!("write file: {e}"),
    )
  })?;
  Ok(path)
}

/// 校验并将模板落盘为自定义指纹，错误以文本返回。
///
/// 供批量上传逐条上报失败原因——与 [`write_custom_template`] 不同，后者直接
/// 产出 `HttpResponse`，只适用于单条 CRUD 接口。
fn store_custom_template(config_dir: &Path, template: &mut Template) -> Result<PathBuf, String> {
  validate_id(&template.id)?;
  template
    .compile()
    .map_err(|e| format!("invalid template: {e}"))?;
  let path = custom_path(config_dir, &template.id)?;
  let yaml = serde_yaml::to_string(template).map_err(|e| format!("serialize yaml: {e}"))?;
  fs::write(&path, yaml).map_err(|e| format!("write file: {e}"))?;
  Ok(path)
}

#[post("/v1/fingerprints")]
pub async fn create_fingerprint(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  body: web::Json<Template>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let mut template = body.into_inner();
  let (existing, _) = collect_with_source(cli_config.get_ref());
  if existing.iter().any(|(t, _)| t.id == template.id) {
    return err_json(
      actix_web::http::StatusCode::CONFLICT,
      format!("fingerprint '{}' already exists", template.id),
    );
  }
  let path = match write_custom_template(cli_config.get_ref(), &mut template, None) {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  match rebuild_cluster(cli_config.get_ref(), &cl) {
    Ok(count) => {
      info!(
        "custom fingerprint added: {} -> {}",
        template.id,
        path.display()
      );
      HttpResponse::Created().json(serde_json::json!({
        "id": template.id,
        "path": path.to_string_lossy(),
        "optimized_probes": count,
      }))
    }
    Err(e) => err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
  }
}

#[put("/v1/fingerprints/{id}")]
pub async fn update_fingerprint(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  path: web::Path<String>,
  body: web::Json<Template>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let id = path.into_inner();
  if let Err(err) = validate_id(&id) {
    return err_json(actix_web::http::StatusCode::BAD_REQUEST, err);
  }
  let mut template = body.into_inner();
  let (existing, custom_ids) = collect_with_source(cli_config.get_ref());
  let exists_builtin = existing
    .iter()
    .any(|(t, s)| t.id == id && *s == FingerprintSource::Builtin);
  if exists_builtin && !custom_ids.contains(&id) {
    return err_json(
      actix_web::http::StatusCode::FORBIDDEN,
      "built-in fingerprints are read-only",
    );
  }
  let stored_path = match write_custom_template(cli_config.get_ref(), &mut template, Some(&id)) {
    Ok(p) => p,
    Err(resp) => return resp,
  };
  match rebuild_cluster(cli_config.get_ref(), &cl) {
    Ok(count) => {
      info!(
        "custom fingerprint updated: {id} -> {}",
        stored_path.display()
      );
      HttpResponse::Ok().json(serde_json::json!({
        "id": id,
        "path": stored_path.to_string_lossy(),
        "optimized_probes": count,
      }))
    }
    Err(e) => err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
  }
}

#[delete("/v1/fingerprints/{id}")]
pub async fn delete_fingerprint(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  path: web::Path<String>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let id = path.into_inner();
  let file = match custom_path(&cli_config.config_dir, &id) {
    Ok(p) => p,
    Err(e) => return err_json(actix_web::http::StatusCode::BAD_REQUEST, e),
  };
  if !file.exists() {
    return err_json(
      actix_web::http::StatusCode::NOT_FOUND,
      "no custom fingerprint with that id",
    );
  }
  if let Err(e) = fs::remove_file(&file) {
    return err_json(
      actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
      format!("delete file: {e}"),
    );
  }
  match rebuild_cluster(cli_config.get_ref(), &cl) {
    Ok(count) => {
      info!("custom fingerprint deleted: {id}");
      HttpResponse::Ok().json(serde_json::json!({
        "id": id,
        "optimized_probes": count,
      }))
    }
    Err(e) => err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
  }
}

#[post("/v1/fingerprints/reload")]
pub async fn reload_fingerprints(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  match rebuild_cluster(cli_config.get_ref(), &cl) {
    Ok(count) => HttpResponse::Ok().json(serde_json::json!({"optimized_probes": count})),
    Err(e) => err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
  }
}

// ---------------------------------------------------------------------------
// AIG fingerprint import
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ImportRequest {
  /// Raw AI-Infra-Guard fingerprint YAML; multiple documents are supported.
  pub content: String,
  /// Overwrite an existing custom fingerprint with the same id. Default false.
  #[serde(default)]
  pub overwrite: bool,
}

#[derive(Debug, Serialize)]
struct ImportItem {
  source: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  id: Option<String>,
  /// One of `imported` / `skipped` / `failed`.
  status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  path: Option<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  warnings: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  message: Option<String>,
}

/// Imports AI-Infra-Guard fingerprints, adapting their matcher DSL to the
/// structured `Template` format and persisting them as custom fingerprints.
#[post("/v1/fingerprints/import")]
pub async fn import_fingerprints(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  body: web::Json<ImportRequest>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let req = body.into_inner();
  let config = cli_config.get_ref();
  let (existing, custom_ids) = collect_with_source(config);
  let builtin_ids: HashSet<String> = existing
    .iter()
    .filter(|(_, s)| *s == FingerprintSource::Builtin)
    .map(|(t, _)| t.id.clone())
    .collect();

  let reports = crate::aig::convert_yaml_documents(&req.content);
  let mut items: Vec<ImportItem> = Vec::new();
  let (mut imported, mut skipped, mut failed) = (0usize, 0usize, 0usize);

  for report in reports {
    match report.outcome {
      Ok(converted) => {
        let id = converted.template.id.clone();
        // 内置指纹只读，不允许被 AIG 导入覆盖。
        if builtin_ids.contains(&id) && !custom_ids.contains(&id) {
          skipped += 1;
          items.push(ImportItem {
            source: report.source,
            id: Some(id),
            status: "skipped",
            path: None,
            warnings: converted.warnings,
            message: Some("id collides with a built-in fingerprint".into()),
          });
          continue;
        }
        if custom_ids.contains(&id) && !req.overwrite {
          skipped += 1;
          items.push(ImportItem {
            source: report.source,
            id: Some(id),
            status: "skipped",
            path: None,
            warnings: converted.warnings,
            message: Some("custom fingerprint already exists (set overwrite=true)".into()),
          });
          continue;
        }
        let mut template = converted.template;
        match write_custom_template(config, &mut template, None) {
          Ok(path) => {
            imported += 1;
            items.push(ImportItem {
              source: report.source,
              id: Some(template.id),
              status: "imported",
              path: Some(path.to_string_lossy().into_owned()),
              warnings: converted.warnings,
              message: None,
            });
          }
          Err(_) => {
            failed += 1;
            items.push(ImportItem {
              source: report.source,
              id: Some(template.id),
              status: "failed",
              path: None,
              warnings: converted.warnings,
              message: Some("failed to persist template".into()),
            });
          }
        }
      }
      Err(err) => {
        failed += 1;
        items.push(ImportItem {
          source: report.source,
          id: None,
          status: "failed",
          path: None,
          warnings: Vec::new(),
          message: Some(err),
        });
      }
    }
  }

  let optimized_probes = if imported > 0 {
    match rebuild_cluster(config, &cl) {
      Ok(count) => Some(count),
      Err(e) => return err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
    }
  } else {
    None
  };
  info!("AIG import: {imported} imported, {skipped} skipped, {failed} failed");

  HttpResponse::Ok().json(serde_json::json!({
    "imported": imported,
    "skipped": skipped,
    "failed": failed,
    "optimized_probes": optimized_probes,
    "results": items,
  }))
}

// ---------------------------------------------------------------------------
// Native template YAML upload
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
  /// 是否覆盖同名的已有自定义指纹，默认 false。
  #[serde(default)]
  pub overwrite: bool,
}

/// Uploads observer_ward-native `Template` YAML and persists each document as a
/// custom fingerprint, then rebuilds the matching engine.
///
/// 与 [`import_fingerprints`] 的区别：本接口**不做 DSL 适配**，请求体必须已是
/// 本工具结构化的 `Template` 格式。请求体直接是 YAML 原文（支持 `---` 分隔的
/// 多文档），便于 `curl --data-binary @file.yaml` 直传指纹文件。
#[post("/v1/fingerprints/upload")]
pub async fn upload_fingerprints(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  query: web::Query<UploadQuery>,
  body: web::Bytes,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let overwrite = query.into_inner().overwrite;
  let content = match std::str::from_utf8(&body) {
    Ok(s) => s,
    Err(_) => {
      return err_json(
        actix_web::http::StatusCode::BAD_REQUEST,
        "request body is not valid UTF-8",
      );
    }
  };
  if content.trim().is_empty() {
    return err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      "request body is empty",
    );
  }
  let config = cli_config.get_ref();
  let (existing, custom_ids) = collect_with_source(config);
  let builtin_ids: HashSet<String> = existing
    .iter()
    .filter(|(_, s)| *s == FingerprintSource::Builtin)
    .map(|(t, _)| t.id.clone())
    .collect();

  let mut items: Vec<ImportItem> = Vec::new();
  let (mut imported, mut skipped, mut failed) = (0usize, 0usize, 0usize);
  // 同一请求内已写盘的 id，防止多文档间互相静默覆盖。
  let mut written: HashSet<String> = HashSet::new();

  for (idx, doc) in serde_yaml::Deserializer::from_str(content).enumerate() {
    let source = format!("document #{}", idx + 1);
    let value = match serde_yaml::Value::deserialize(doc) {
      Ok(v) => v,
      Err(e) => {
        failed += 1;
        items.push(ImportItem {
          source,
          id: None,
          status: "failed",
          path: None,
          warnings: Vec::new(),
          message: Some(format!("yaml parse failed: {e}")),
        });
        continue;
      }
    };
    // `---` 结尾或纯注释会产出空文档，静默跳过、不计入任何计数。
    if value.is_null() {
      continue;
    }
    let mut template: Template = match serde_yaml::from_value(value) {
      Ok(t) => t,
      Err(e) => {
        failed += 1;
        items.push(ImportItem {
          source,
          id: None,
          status: "failed",
          path: None,
          warnings: Vec::new(),
          message: Some(format!("not a valid template: {e}")),
        });
        continue;
      }
    };
    let id = template.id.clone();
    // 内置指纹只读，不允许被上传覆盖。
    if builtin_ids.contains(&id) && !custom_ids.contains(&id) {
      skipped += 1;
      items.push(ImportItem {
        source,
        id: Some(id),
        status: "skipped",
        path: None,
        warnings: Vec::new(),
        message: Some("id collides with a built-in fingerprint".into()),
      });
      continue;
    }
    if (custom_ids.contains(&id) || written.contains(&id)) && !overwrite {
      skipped += 1;
      items.push(ImportItem {
        source,
        id: Some(id),
        status: "skipped",
        path: None,
        warnings: Vec::new(),
        message: Some("custom fingerprint already exists (set overwrite=true)".into()),
      });
      continue;
    }
    match store_custom_template(&config.config_dir, &mut template) {
      Ok(path) => {
        imported += 1;
        written.insert(template.id.clone());
        items.push(ImportItem {
          source,
          id: Some(template.id),
          status: "imported",
          path: Some(path.to_string_lossy().into_owned()),
          warnings: Vec::new(),
          message: None,
        });
      }
      Err(e) => {
        failed += 1;
        items.push(ImportItem {
          source,
          id: Some(template.id),
          status: "failed",
          path: None,
          warnings: Vec::new(),
          message: Some(e),
        });
      }
    }
  }

  if items.is_empty() {
    return err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      "no fingerprint document found in request body",
    );
  }

  let optimized_probes = if imported > 0 {
    match rebuild_cluster(config, &cl) {
      Ok(count) => Some(count),
      Err(e) => return err_json(actix_web::http::StatusCode::INTERNAL_SERVER_ERROR, e),
    }
  } else {
    None
  };
  info!("YAML upload: {imported} imported, {skipped} skipped, {failed} failed");

  HttpResponse::Ok().json(serde_json::json!({
    "imported": imported,
    "skipped": skipped,
    "failed": failed,
    "optimized_probes": optimized_probes,
    "results": items,
  }))
}

// ---------------------------------------------------------------------------
// Nuclei-targeted scan
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct NucleiScanRequest {
  pub targets: Vec<String>,
  #[serde(default)]
  pub fingerprint_ids: Vec<String>,
  #[serde(default)]
  pub fingerprint_names: Vec<String>,
  #[serde(default)]
  pub extra_tags: Vec<String>,
  #[serde(default)]
  pub nuclei_args: Vec<String>,
  #[serde(default)]
  pub auto_detect: bool,
  #[serde(default)]
  pub plugins: Vec<PathBuf>,
}

#[derive(Serialize)]
pub struct NucleiScanResponse {
  pub targets: Vec<String>,
  pub matched_fingerprints: Vec<String>,
  pub fingerprint_results: Vec<FingerprintResult>,
  pub nuclei: Vec<NameNuclei>,
}

fn templates_for_request(
  config: &ObserverWardConfig,
  ids: &[String],
  names: &[String],
) -> Vec<Template> {
  if ids.is_empty() && names.is_empty() {
    return Vec::new();
  }
  let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
  let name_set: HashSet<&str> = names.iter().map(String::as_str).collect();
  all_templates(config)
    .into_iter()
    .filter(|t| id_set.contains(t.id.as_str()) || name_set.contains(t.info.name.as_str()))
    .collect()
}

fn templates_by_match_names(
  config: &ObserverWardConfig,
  matched: &HashSet<String>,
) -> Vec<Template> {
  if matched.is_empty() {
    return Vec::new();
  }
  all_templates(config)
    .into_iter()
    .filter(|t| matched.contains(&t.id) || matched.contains(&t.info.name))
    .collect()
}

fn nuclei_runners(
  templates: &[Template],
  targets: &HashSet<String>,
  extra_tags: &[String],
  plugins: &[PathBuf],
) -> Vec<NucleiRunner> {
  let mut buckets: HashMap<String, NucleiRunner> = HashMap::new();
  for t in templates {
    let product = if t.info.tags.is_empty() {
      t.info.name.clone()
    } else {
      t.info.tags[0].clone()
    };
    let mut tags = t.info.tags.clone();
    tags.extend_from_slice(extra_tags);
    let mut conditions = gen_nuclei_tags(&product, &tags);
    let runner = buckets
      .entry(t.info.name.clone())
      .or_insert_with(|| NucleiRunner::new(t.info.name.clone()));
    runner.condition.append(&mut conditions);
    runner.targets.extend(targets.iter().cloned());
    for p in plugins {
      runner.plugins.insert(p.clone());
    }
  }
  for runner in buckets.values_mut() {
    let mut seen = HashSet::new();
    runner.condition.retain(|c| seen.insert(c.clone()));
  }
  buckets.into_values().collect()
}

#[post("/v1/scan/nuclei")]
pub async fn nuclei_scan(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<ScanClusters>,
  #[cfg(feature = "asynq_task")] asynq_client: web::Data<Option<AsynqClient>>,
  body: web::Json<NucleiScanRequest>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let req = body.into_inner();
  if req.targets.is_empty() {
    return err_json(actix_web::http::StatusCode::BAD_REQUEST, "targets is empty");
  }
  if !crate::cli::has_nuclei_app() {
    return err_json(
      actix_web::http::StatusCode::SERVICE_UNAVAILABLE,
      "nuclei binary not found in PATH",
    );
  }
  let target_set: HashSet<String> = req
    .targets
    .iter()
    .filter_map(|t| Uri::from_str(t.trim()).ok().map(|_| t.clone()))
    .collect();
  if target_set.is_empty() {
    return err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      "no valid target URI provided",
    );
  }

  let mut matched_names: HashSet<String> = HashSet::new();
  let mut fingerprint_results: Vec<FingerprintResult> = Vec::new();

  let cli_cfg_ref = cli_config.get_ref().clone();
  let mut scan_config = cli_cfg_ref.clone();
  scan_config.target = req.targets.clone();
  if !req.nuclei_args.is_empty() {
    scan_config.nuclei_args = req.nuclei_args.clone();
  }

  if req.auto_detect {
    // nuclei 自动识别始终使用全量指纹聚类，确保产品命中尽可能完整。
    let snapshot = cl.snapshot(ScanScope::All);
    #[cfg(feature = "asynq_task")]
    let runner = ObserverWardRunner::new(
      scan_config.clone(),
      snapshot,
      asynq_client.get_ref().clone(),
    );
    #[cfg(not(feature = "asynq_task"))]
    let runner = ObserverWardRunner::new(scan_config.clone(), snapshot);
    fingerprint_results = runner.run_and_collect().await;
    for fr in &fingerprint_results {
      for entry in &fr.matched {
        for name in entry.result.names().iter() {
          matched_names.insert(name.clone());
        }
        for ev in entry.result.fingerprint() {
          for mr in ev.matcher_result() {
            matched_names.insert(mr.template.clone());
            matched_names.insert(mr.info.name.clone());
          }
        }
      }
    }
  }

  let mut selected =
    templates_for_request(&cli_cfg_ref, &req.fingerprint_ids, &req.fingerprint_names);
  if req.auto_detect {
    selected.extend(templates_by_match_names(&cli_cfg_ref, &matched_names));
  }
  selected.sort_by(|a, b| a.id.cmp(&b.id));
  selected.dedup_by(|a, b| a.id == b.id);

  if selected.is_empty() && req.extra_tags.is_empty() && req.plugins.is_empty() {
    return err_json(
      actix_web::http::StatusCode::BAD_REQUEST,
      "no matching fingerprints and no extra_tags/plugins provided",
    );
  }

  let runners = if selected.is_empty() {
    let mut r = NucleiRunner::new("custom".into());
    r.targets = target_set.clone();
    r.condition = gen_nuclei_tags("custom", &req.extra_tags);
    for p in &req.plugins {
      r.plugins.insert(p.clone());
    }
    vec![r]
  } else {
    nuclei_runners(&selected, &target_set, &req.extra_tags, &req.plugins)
  };

  let scan_config_arc = Arc::new(scan_config);
  let nuclei_results = match tokio::task::spawn_blocking(move || {
    runners
      .into_iter()
      .map(|r| r.run(scan_config_arc.as_ref()))
      .collect::<Vec<_>>()
  })
  .await
  {
    Ok(v) => v,
    Err(e) => {
      return err_json(
        actix_web::http::StatusCode::INTERNAL_SERVER_ERROR,
        format!("nuclei task: {e}"),
      );
    }
  };

  let mut matched_fingerprints: Vec<String> = selected.iter().map(|t| t.id.clone()).collect();
  matched_fingerprints.sort();
  matched_fingerprints.dedup();

  HttpResponse::Ok().json(NucleiScanResponse {
    targets: req.targets,
    matched_fingerprints,
    fingerprint_results,
    nuclei: nuclei_results,
  })
}

#[cfg(test)]
mod tests {
  use super::*;
  use engine::info::Info;
  use engine::request::Requests;
  use std::sync::Arc;

  fn fake_template(id: &str, name: &str, tags: &[&str]) -> Template {
    Template {
      id: id.into(),
      info: Arc::new(Info {
        name: name.into(),
        author: vec!["tester".into()],
        tags: tags.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
      }),
      flow: None,
      requests: Arc::new(Requests::default()),
      self_contained: false,
      stop_at_first_match: false,
      variables: Default::default(),
    }
  }

  #[test]
  fn id_validation_accepts_typical_template_ids() {
    assert!(validate_id("wordpress").is_ok());
    assert!(validate_id("cve-2024-1234").is_ok());
    assert!(validate_id("apache_tomcat:1.0").is_ok());
  }

  #[test]
  fn id_validation_rejects_path_traversal() {
    assert!(validate_id("../etc/passwd").is_err());
    assert!(validate_id("a/b").is_err());
    assert!(validate_id(".hidden").is_err());
    assert!(validate_id("").is_err());
  }

  #[test]
  fn filename_replaces_colon() {
    assert_eq!(id_to_filename("apache:tomcat"), "apache_tomcat.yaml");
  }

  #[test]
  fn load_custom_templates_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path();
    let target = ensure_custom_dir(config_dir).unwrap();
    let template = fake_template("demo-product", "Demo Product", &["cms", "demo"]);
    let yaml = serde_yaml::to_string(&template).unwrap();
    std::fs::write(target.join("demo-product.yaml"), yaml).unwrap();
    let loaded = load_custom_templates(config_dir);
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "demo-product");
    assert_eq!(
      loaded[0].info.tags,
      vec!["cms".to_string(), "demo".to_string()]
    );
  }

  #[test]
  fn nuclei_runners_buckets_by_name_and_dedups_conditions() {
    let targets: HashSet<String> = ["http://example.test/".into()].into_iter().collect();
    let plugins: Vec<PathBuf> = Vec::new();
    let templates = vec![
      fake_template("wp-1", "WordPress", &["wordpress", "cms"]),
      fake_template("wp-2", "WordPress", &["wordpress", "auth"]),
      fake_template("nginx-1", "nginx", &["nginx"]),
    ];
    let mut runners = nuclei_runners(&templates, &targets, &[], &plugins);
    runners.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(runners.len(), 2);
    let wp = runners.iter().find(|r| r.name == "WordPress").unwrap();
    assert!(wp.condition.iter().any(|c| c.contains("'wordpress'")));
    assert!(wp.condition.iter().any(|c| c.contains("'auth'")));
    assert!(wp.condition.iter().any(|c| c.contains("'cms'")));
    let unique: HashSet<_> = wp.condition.iter().collect();
    assert_eq!(unique.len(), wp.condition.len());
    assert_eq!(wp.targets, targets);
  }

  #[test]
  fn is_ai_template_detects_ai_tag() {
    let ai = fake_template("dify", "Dify", &["detect", "tech", "dify", "ai"]);
    let non_ai = fake_template("wp", "WordPress", &["cms", "wordpress"]);
    assert!(is_ai_template(&ai));
    assert!(!is_ai_template(&non_ai));
  }

  #[test]
  fn list_scope_defaults_to_ai() {
    assert_eq!(ListScope::default(), ListScope::Ai);
  }

  #[test]
  fn ai_tag_set_dedups_and_excludes_non_ai() {
    let templates = [
      fake_template("dify", "Dify", &["detect", "tech", "dify", "ai"]),
      fake_template("ollama", "Ollama", &["detect", "tech", "ollama", "ai"]),
      fake_template("wp", "WordPress", &["cms", "wordpress"]),
    ];
    let tags: BTreeSet<String> = templates
      .iter()
      .filter(|t| is_ai_template(t))
      .flat_map(|t| t.info.tags.iter().cloned())
      .collect();
    let tags: Vec<String> = tags.into_iter().collect();
    assert_eq!(tags, vec!["ai", "detect", "dify", "ollama", "tech"]);
    assert!(!tags.contains(&"wordpress".to_string()));
  }

  #[test]
  fn ai_name_set_sorts_by_name_and_excludes_non_ai() {
    let templates = [
      fake_template("ollama", "Ollama", &["detect", "tech", "ollama", "ai"]),
      fake_template("dify", "Dify", &["detect", "tech", "dify", "ai"]),
      fake_template("wp", "WordPress", &["cms", "wordpress"]),
    ];
    let mut items: Vec<FingerprintName> = templates
      .iter()
      .filter(|t| is_ai_template(t))
      .map(|t| FingerprintName {
        id: t.id.clone(),
        name: t.info.name.clone(),
      })
      .collect();
    items.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, vec!["Dify", "Ollama"]);
    assert!(!names.contains(&"WordPress"));
  }

  #[test]
  fn store_custom_template_round_trips_and_rejects_bad_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut ok = fake_template("upload-demo", "Upload Demo", &["demo"]);
    let path = store_custom_template(dir.path(), &mut ok).unwrap();
    assert!(path.starts_with(dir.path()));
    let loaded = load_custom_templates(dir.path());
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].id, "upload-demo");

    let mut bad = fake_template("../escape", "Bad", &[]);
    assert!(store_custom_template(dir.path(), &mut bad).is_err());
  }

  #[test]
  fn upload_yaml_splits_multiple_documents() {
    let yaml = format!(
      "{}\n---\n{}\n---\n",
      serde_yaml::to_string(&fake_template("doc-a", "Doc A", &["ai"])).unwrap(),
      serde_yaml::to_string(&fake_template("doc-b", "Doc B", &["ai"])).unwrap(),
    );
    let docs: Vec<_> = serde_yaml::Deserializer::from_str(&yaml)
      .filter_map(|d| serde_yaml::Value::deserialize(d).ok())
      .filter(|v| !v.is_null())
      .collect();
    assert_eq!(docs.len(), 2, "trailing '---' must not yield an extra doc");
  }

  #[test]
  fn custom_path_rejects_traversal() {
    let dir = tempfile::tempdir().unwrap();
    assert!(custom_path(dir.path(), "../escape").is_err());
    let ok = custom_path(dir.path(), "ok-id").unwrap();
    assert!(ok.starts_with(dir.path()));
  }
}
