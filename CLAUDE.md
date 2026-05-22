# CLAUDE.md

面向 AI agent 的**导航地图**。这里只放"是什么 / 在哪 / 怎么验证 / 别乱动什么"，
细节一律指向 `docs/`，不复制。

## 这个仓库是什么

`observer_ward` 的**私有 fork**（`weaKnight` ← 上游 `emo-crab/observer_ward`）。
一个 Web/服务指纹扫描工具，指纹采用 Nuclei 风格的 YAML `Template`。

Fork 在上游基础上新增：
- 自定义指纹 **CRUD REST API**（`/v1/fingerprints/*`）+ YAML 上传（`/v1/fingerprints/upload`）
- **AI 指纹** scan scope（`tag=ai`），扫描默认 scope 已改为 `ai`
- **自定义 AI 指纹直接维护在仓库 `fingerprints/`**（`Template` 格式，56 个），由 `deploy.sh` 同步到运行目录
- nuclei 定向扫描、MCP server、Asynq 分布式队列

## Workspace 布局

Rust workspace（edition 2024），3 个 member：

- `engine/` — **核心匹配引擎**（基本是上游代码）：template 解析、request 生成、
  matchers/extractors/operators、`execute`(ClusterType/ClusterExecute)、results。
  改这里要**谨慎**，优先在 `observer_ward` crate 里加东西。
- `observer_ward/` — **主二进制 + fork 的全部新增**（见下方模块地图）。
- `bindings/python/` — Python 绑定。

仓库根的 `fingerprints/` 是**自定义 AI 指纹的真源**（observer_ward `Template` 格式 YAML，
每文件一个指纹）；`deploy.sh` 部署时同步到 `<config_dir>/custom_fingerprints/`。

features：`default = ["mcp", "mitm", "asynq_task"]`。

## 模块地图（`observer_ward/src/`）

| 文件 | 职责 |
| --- | --- |
| `lib.rs` | 扫描核心 `ObserverWard`、编排、结果类型 |
| `main.rs` | 入口，按 `Mode`/子命令分发 |
| `cli.rs` | `argh` 配置 + 枚举（`Mode` = HTTP/ALL/TCP、`AsynqMode`、`OutputFormat`） |
| `api.rs` | **actix-web** HTTP API server + Bearer 鉴权 + daemonize |
| `api_fingerprint.rs` | **fork 核心**（最大文件）：指纹 CRUD + YAML 上传 + nuclei 定向扫描；自定义指纹落盘为 `<config_dir>/custom_fingerprints/<id>.yaml` |
| `worker.rs` | Asynq/Redis 分布式队列 worker（`observer_ward:task` → `:result`） |
| `runner.rs` | CLI 与 API 共用的结果处理 runner |
| `nuclei.rs` | nuclei 二进制集成（需 PATH 中有 `nuclei`） |
| `mcp.rs` | MCP server（feature `mcp`） |
| `mitm.rs` | 中间人代理抓包指纹（feature `mitm`） |
| `helper.rs` | 内置指纹下载/更新（`--update-fingerprint`，见下方雷区） |
| `tls.rs` | TLS 后端 / fallback HTTP client |
| `output.rs` `input.rs` `build.rs` `error.rs` | 输出格式化 / 目标输入 / 构建脚本 / 错误类型 |

## 怎么验证（提交前必跑）

```bash
cargo fmt --all
cargo clippy --all-features -p observer_ward --lib -- -D warnings
cargo test -p observer_ward --lib                 # 全量单测
cargo test -p observer_ward --lib api_fingerprint:: # 仅 fork 指纹模块
```

API 端到端：见 `docs/MAINTENANCE.md` §5.1（启动命令）与 §10（发布检查清单），
以及 `docs/API.md` 的请求示例。

## 文档索引

| 文档 | 内容 |
| --- | --- |
| `docs/MAINTENANCE.md` | **维护 runbook**：环境、开发流程、CI、发布、部署/systemd、上游同步、回滚 |
| `docs/API.md` | HTTP API 完整文档（端点、参数、scope、示例） |
| `README.md` | 面向用户的中文使用手册（安装、入门、各功能） |
| `FAQ.md` / `CHANGELOG.md` | 常见问题 / 变更记录 |
| `docs/KNOWN_ISSUES.md` | **已知问题 / 技术债** 跟踪表（待修 bug、待回填内容、风险项） |
| `dev-script/` | `deploy.sh`、`package.sh`、`observer_ward.service`、`perf-scan.sh` |
| `fingerprints/` | **自定义 AI 指纹真源**（`Template` YAML），维护即直接改这里，再 `deploy.sh` 同步 |

## 改动雷区（别随手动）

- **上游同步高冲突文件**：`observer_ward/src/api.rs` 和 `observer_ward/src/lib.rs`
  —— fork 在这里接入了 `api_fingerprint`。合并上游时重点核对，流程见 MAINTENANCE §6。
- **内置指纹裁剪**：与 `fingerprints/` 自定义指纹同名的内置条目，会被 `deploy.sh` 的
  `prune_builtin_custom_collisions` 自动从 `web_fingerprint_v4.json` 剔除（让带 `ai`
  标签的自定义版生效）。`--update-fingerprint` 会从 FingerprintHub **重新下载并还原**
  全量内置——更新后需重跑 `deploy.sh` 重新裁剪。
- **release profile**（`Cargo.toml`：`opt-level="z"` / `lto` / `panic="abort"` /
  `strip`）是刻意的体积优化，改动会显著影响产物大小与 backtrace。
- **`engine/` 基本是上游代码**，优先在 `observer_ward` crate 内扩展，减少同步冲突面。

## 约定

- 约定式提交：`feat | fix | refactor | perf | docs | test | chore | ci`，PR base = `main`。
- 功能分支：`feat/<topic>`、`fix/<topic>`、`upstream-sync-YYYYMMDD`。
- 默认且唯一长期分支：`main`。
