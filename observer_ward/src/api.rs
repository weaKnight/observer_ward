use crate::api_fingerprint;
use crate::cli::{ObserverWardConfig, UnixSocketAddr};
use crate::helper::Helper;
use crate::runner::ObserverWardRunner;
use crate::FingerprintResult;
use actix_web::{App, HttpResponse, HttpServer, Responder, get, middleware, post, rt, web};
use actix_web_httpauth::extractors::bearer::BearerAuth;
use console::Emoji;
#[cfg(not(target_os = "windows"))]
use daemonize::Daemonize;
use log::{error, info};

#[cfg(feature = "asynq_task")]
use crate::worker::AsynqClient;

#[derive(Clone, Debug)]
pub(crate) struct TokenAuth {
  pub(crate) token: Option<String>,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct APIFingerprintResult {
  pub results: Vec<FingerprintResult>,
}

/// `POST /v1/observer_ward` 的可选 query 参数。不传时全部取默认值，
/// 等价于原接口行为，故对既有调用方完全兼容。
#[derive(serde::Deserialize)]
struct ScanQuery {
  /// 指纹范围：`all`（默认，内置 + 自定义全部指纹）或 `ai`（仅 `ai` 标签指纹）。
  #[serde(default)]
  scope: api_fingerprint::ScanScope,
}

pub(crate) fn validator(token_auth: web::Data<TokenAuth>, credentials: BearerAuth) -> bool {
  if let Some(token) = &token_auth.token {
    token == credentials.token()
  } else {
    true
  }
}

#[post("/v1/observer_ward")]
async fn what_web_api(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  config: web::Json<ObserverWardConfig>,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<api_fingerprint::ScanClusters>,
  query: web::Query<ScanQuery>,
  #[cfg(feature = "asynq_task")] asynq_client: web::Data<Option<AsynqClient>>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let mut config = config.clone();
  if config.plugin.is_some() {
    config.plugin = cli_config.plugin.clone();
  }
  config.config_dir = cli_config.config_dir.clone();
  config.mode = cli_config.mode.clone();
  config.proxy = cli_config.proxy.clone();
  config.nuclei_args = cli_config.nuclei_args.clone();
  let webhook = config.webhook.is_some();
  // 按可选 query 参数 scope 选择指纹范围；缺省 all，与原行为一致。
  let cl = cl.snapshot(query.scope);

  // Create runner with unified interface
  #[cfg(feature = "asynq_task")]
  let runner = ObserverWardRunner::new(config, cl, asynq_client.get_ref().clone());
  #[cfg(not(feature = "asynq_task"))]
  let runner = ObserverWardRunner::new(config, cl);

  if webhook {
    // Async identification task, return results via webhook
    rt::spawn(async move {
      runner.run_with_webhook().await;
    });
    HttpResponse::Ok().finish()
  } else {
    let results: Vec<FingerprintResult> = runner.run_and_collect().await;
    HttpResponse::Ok().json(APIFingerprintResult { results })
  }
}

#[post("/v1/config")]
async fn set_config_api(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  config: web::Json<ObserverWardConfig>,
  cli_config: web::Data<ObserverWardConfig>,
  cl: web::Data<api_fingerprint::ScanClusters>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  let helper = Helper::new(&config);
  if config.update_fingerprint {
    helper.update_fingerprint().await;
    // 内置指纹 JSON 已被改写，清空进程内缓存以便重新加载。
    api_fingerprint::invalidate_builtin_cache();
  }
  if config.update_plugin {
    helper.update_plugins().await;
  }
  // 重建「全部」/「仅 AI」双聚类；经 engine_templates 统一装载，遵循 --no-builtin-fingerprint。
  match api_fingerprint::rebuild_cluster(cli_config.get_ref(), &cl) {
    Ok(count) => info!("{}optimized probes: {}", Emoji("🚀", ""), count),
    Err(e) => error!("{}rebuild cluster failed: {}", Emoji("💢", ""), e),
  }
  HttpResponse::Ok().json(config)
}

#[get("/v1/config")]
async fn get_config_api(
  token: web::Data<TokenAuth>,
  auth: BearerAuth,
  config: web::Data<ObserverWardConfig>,
) -> impl Responder {
  if !validator(token, auth) {
    return HttpResponse::Unauthorized().finish();
  }
  HttpResponse::Ok().json(config.clone())
}

/// Registers every HTTP endpoint on the application. Shared by both the
/// `asynq_task` and default builds so the route set has a single source of
/// truth — adding an endpoint here covers both server variants.
fn configure_routes(cfg: &mut web::ServiceConfig) {
  cfg
    .service(what_web_api)
    .service(get_config_api)
    .service(set_config_api)
    .service(api_fingerprint::list_fingerprints)
    // `/tags`、`/names` 必须先于动态段 `/{id}` 注册，否则会被其捕获。
    .service(api_fingerprint::list_fingerprint_tags)
    .service(api_fingerprint::list_fingerprint_names)
    .service(api_fingerprint::get_fingerprint)
    .service(api_fingerprint::create_fingerprint)
    .service(api_fingerprint::update_fingerprint)
    .service(api_fingerprint::delete_fingerprint)
    .service(api_fingerprint::reload_fingerprints)
    .service(api_fingerprint::import_fingerprints)
    .service(api_fingerprint::upload_fingerprints)
    .service(api_fingerprint::nuclei_scan);
}

#[cfg(feature = "asynq_task")]
pub async fn api_server(
  listening_address: &UnixSocketAddr,
  config: ObserverWardConfig,
  asynq_client: Option<AsynqClient>,
) -> std::io::Result<()> {
  if let Err(e) = api_fingerprint::ensure_custom_dir(&config.config_dir) {
    error!("custom fingerprints dir init failed: {e}");
  }
  let templates = api_fingerprint::engine_templates(&config);
  info!("{}probes loaded: {}", Emoji("📇", ""), templates.len());
  let scan_clusters = api_fingerprint::ScanClusters::build(&templates);
  let (all_count, ai_count) = scan_clusters.counts();
  info!(
    "{}optimized probes: all={} ai={}",
    Emoji("🚀", ""),
    all_count,
    ai_count
  );
  let cluster_templates = web::Data::new(scan_clusters);
  let web_config = web::Data::new(config.clone());
  let token_auth = web::Data::new(TokenAuth {
    token: config.token.clone(),
  });
  let asynq_client_data = web::Data::new(asynq_client);
  let token = config.token.clone();
  let http_server = HttpServer::new(move || {
    App::new()
      .wrap(middleware::Logger::default())
      .app_data(token_auth.clone())
      .app_data(web_config.clone())
      .app_data(web::JsonConfig::default().limit(1024 * 1024))
      // `web::Bytes` 默认上限仅 256KB，指纹 YAML 上传放宽到与 JSON 一致。
      .app_data(web::PayloadConfig::default().limit(1024 * 1024))
      .app_data(cluster_templates.clone())
      .app_data(asynq_client_data.clone())
      .configure(configure_routes)
  });
  let (http_server, url) = match &listening_address {
    #[cfg(unix)]
    UnixSocketAddr::Unix(u) => (
      http_server.bind_uds(u)?,
      "http://localhost/v1/observer_ward".to_string(),
    ),
    UnixSocketAddr::SocketAddr(sa) => (
      http_server.bind(sa)?,
      format!("http://{listening_address}/v1/observer_ward"),
    ),
  };
  print_help(&url, token, listening_address);
  http_server.workers(config.thread).run().await
}

#[cfg(not(feature = "asynq_task"))]
pub async fn api_server(
  listening_address: &UnixSocketAddr,
  config: ObserverWardConfig,
) -> std::io::Result<()> {
  if let Err(e) = api_fingerprint::ensure_custom_dir(&config.config_dir) {
    error!("custom fingerprints dir init failed: {e}");
  }
  let templates = api_fingerprint::engine_templates(&config);
  info!("{}probes loaded: {}", Emoji("📇", ""), templates.len());
  let scan_clusters = api_fingerprint::ScanClusters::build(&templates);
  let (all_count, ai_count) = scan_clusters.counts();
  info!(
    "{}optimized probes: all={} ai={}",
    Emoji("🚀", ""),
    all_count,
    ai_count
  );
  let cluster_templates = web::Data::new(scan_clusters);
  let web_config = web::Data::new(config.clone());
  let token_auth = web::Data::new(TokenAuth {
    token: config.token.clone(),
  });
  let token = config.token.clone();
  let http_server = HttpServer::new(move || {
    App::new()
      .wrap(middleware::Logger::default())
      .app_data(token_auth.clone())
      .app_data(web_config.clone())
      .app_data(web::JsonConfig::default().limit(1024 * 1024))
      // `web::Bytes` 默认上限仅 256KB，指纹 YAML 上传放宽到与 JSON 一致。
      .app_data(web::PayloadConfig::default().limit(1024 * 1024))
      .app_data(cluster_templates.clone())
      .configure(configure_routes)
  });
  let (http_server, url) = match &listening_address {
    #[cfg(unix)]
    UnixSocketAddr::Unix(u) => (
      http_server.bind_uds(u)?,
      "http://localhost/v1/observer_ward".to_string(),
    ),
    UnixSocketAddr::SocketAddr(sa) => (
      http_server.bind(sa)?,
      format!("http://{listening_address}/v1/observer_ward"),
    ),
  };
  print_help(&url, token, listening_address);
  http_server.workers(config.thread).run().await
}

fn print_help(url: &str, t: Option<String>, listening_address: &UnixSocketAddr) {
  let api_doc = match listening_address {
    #[cfg(unix)]
    UnixSocketAddr::Unix(p) => {
      info!(
        "{}API service has been started: {}",
        Emoji("🌐", ""),
        p.to_string_lossy()
      );
      format!(
        r#"curl --request POST \
--unix-socket {} \
--url {} \
--header 'Authorization: Bearer {}' \
--json '{{"target":["https://httpbin.org/"]}}'"#,
        listening_address,
        url,
        t.unwrap_or_default()
      )
    }
    UnixSocketAddr::SocketAddr(_) => {
      info!("{}API service has been started: {}", Emoji("🌐", ""), url);
      format!(
        r#"curl --request POST \
--url {} \
--header 'Authorization: Bearer {}' \
--json '{{"target":["https://httpbin.org/"]}}'"#,
        url,
        t.unwrap_or_default()
      )
    }
  };
  let result = r#"[result...]"#;
  info!("{}:{}", Emoji("📔", ""), api_doc);
  info!("{}:{}", Emoji("🗳", ""), result);
}

#[cfg(not(target_os = "windows"))]
pub fn background() {
  let stdout = std::fs::File::create("/tmp/observer_ward.out").unwrap();
  let stderr = std::fs::File::create("/tmp/observer_ward.err").unwrap();

  let daemonize = Daemonize::new()
    .pid_file("/tmp/observer_ward.pid") // Every method except `new` and `start`
    .chown_pid_file(false) // is optional, see `Daemonize` documentation
    .working_directory("/tmp") // for default behaviour.
    .user("nobody")
    .group("daemon") // Group name
    .umask(0o777) // Set umask, `0o027` by default.
    .stdout(stdout) // Redirect stdout to `/tmp/observer_ward.out`.
    .stderr(stderr) // Redirect stderr to `/tmp/observer_ward.err`.
    .privileged_action(|| "Executed before drop privileges");
  match daemonize.start() {
    Ok(_) => info!("{}Success, daemonized", Emoji("ℹ️", "")),
    Err(e) => error!("{}Error, {}", Emoji("💢", ""), e),
  }
}

#[cfg(target_os = "windows")]
pub fn background() {
  error!(
    "{}Windows does not support background services",
    Emoji("💢", "")
  );
}
