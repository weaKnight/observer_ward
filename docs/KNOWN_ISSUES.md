# 已知问题 / 技术债

本仓库的**系统级真源**：待修 bug、待回填内容、已知风险，都记在这里，不要只留在
个人笔记或聊天里。修复或回填后，把对应条目移到「已解决」或直接删除。

最近核对：2026-05-22。

## 跟踪表

| # | 标题 | 类型 | 严重度 | 状态 |
| --- | --- | --- | --- | --- |
| 1 | AI 指纹版本号扫描看不到 | bug（engine） | 中 | ✅ 已解决（2026-05-22） |
| 2 | 11 个 AI 指纹缺 `description` | 内容待回填 | 低 | ✅ 已解决（2026-05-22） |
| 3 | `api_fingerprint.rs` 体量偏大（~1.3k 行） | 技术债 | 低 | 观察中 |
| 4 | 纯 title 匹配易被蜜罐误命中 | 指纹质量 | 中 | 观察中 |
| 5 | triton 探针 `{"error":"` 过宽，跨产品误命中 | 指纹质量 | 低 | 观察中 |
| 6 | favicon 命中会产生重复 `base_url` 条目 | engine/输出 | 低 | 观察中 |
| 7 | openclaw 把 Vite 构建哈希误当 version | 指纹质量 | 低 | ✅ 已解决（2026-05-22） |

---

## 3. `api_fingerprint.rs` 体量偏大

`observer_ward/src/api_fingerprint.rs` 是 fork 核心，已约 1.3k 行（仓库最大文件）。
属高频改动面，暂未拆分。若后续继续增长，考虑按职责（CRUD / upload / nuclei 扫描 /
engine_templates 装载）拆分子模块，降低单文件认知负担与上游同步冲突面。暂列观察项，不急于动。

## 4. 纯 title 匹配易被蜜罐误命中

仅靠 `(?mi)<title[^>]*>X.*?</title>` 检测的指纹（comfyui、langflow、dify、librechat、
nextchat、lobechat 等）会被「蜜罐」误命中：互联网上大量蜜罐把多个产品的 title/标记
塞进同一首页，一次扫描即同时命中多个无关产品（实测一个 :3000 目标同时命中
openwebui+litellm+dify+langflow，均为真实 title 命中）。这不是 engine bug——都是 block0
matcher 的真实命中。改进方向：title 之外叠加更强信号（favicon hash、特定 body token、
版本端点 JSON），向官方 FingerprintHub 的多信号写法对齐。暂列观察项。

## 5. triton 探针 `{"error":"` 过宽

`triton-inference-server` 用 POST `/v2/repository/models/simple/load` 响应含 `{"error":"`
判定，但大量服务对未知 POST 都回 `{"error":"..."}`（实测命中 marimo 实例）。建议收紧为
Triton 专有字段（如 KServe/Triton 的特定错误结构或 `/v2/health/ready`、`Server` 头）。

## 6. favicon 命中产生重复 `base_url` 条目

带 favicon matcher 的指纹（dify、marimo、dask、kubeflow、ray）在首页重定向/favicon
独立响应时，会在结果里出现同一产品的两条 `base_url` 记录（一条 title+favicon、一条仅
favicon）。两条均为真实命中，版本也会正确并入两条，仅为输出冗余。属 engine 子路径分桶 +
favicon 路径的既有行为，非本次改动引入。

---

## 已解决

### 1. AI 指纹版本号扫描看不到（engine bug）✅ 2026-05-22

**原现象：** 带 version 提取的 AI 指纹结果里 `extractor` 恒为空——`ClusteredOperator::matcher`
在 `operator_request=false`（扫描路径恒为 false）时只评估第一个 http 块就 `return`，后续单列的
version 提取块从不执行。

**修复（三处协同）：**
- `engine/src/operators/mod.rs`：新增 `OperatorResult::into_extract_only()`，仅留提取结果、清空匹配状态。
- `engine/src/execute.rs::ClusteredOperator::matcher`：`return`→`continue` 评估全部块；**首块**保留
  原「匹配+提取」语义，**后续块只贡献提取**（`into_extract_only`，绝不引入新匹配），避免后续块
  matcher 误命中无关响应。
- `observer_ward/src/lib.rs`：子路径去重保留带提取器的结果；`run()` 末尾新增纯函数
  `reconcile_extractions`——把跨路径/非首块的纯提取（空 `matcher_name`）按模板合并进真实命中，
  并抑制从未真实命中的纯提取（误报）。配套单测见 `reconcile_tests`、`operator_result_tests`。

**实测验证（fofamap 真实目标）：** 同路径与跨路径多种风格均正确出版本——ollama 0.5.10、
open-webui 0.6.9、gradio 6.2.0、mlflow 3.4.0/3.11.1、langfuse 3.114.0/3.155.1、
new-api v0.12.0-alpha.2、langflow 1.7.0、xinference 1.4.1/2.1.0、kubeflow（字面 `unknown`）、
marimo 0.20.4；且扫一个 ollama 不再误报 openwebui/marimo/librechat（纯提取被正确抑制）。
注：dify/comfyui/jupyter-server/kubepi 等出现 version 为空，是目标未暴露版本端点（404/需鉴权）
或命中蜜罐，非机制问题。

### 2. 11 个 AI 指纹缺 `info.description` ✅ 2026-05-22

ai-chatbot、chuanhugpt、clawdbot-gateway、dify、fastchat-webui、feast、lobechat、n8n、
nextchat、simstudioai、tensorboard 已全部补齐中文 description。当前 56 个指纹 0 缺失。
同批做了**官方格式对齐**：name/tags/product/vendor 统一小写无空格，并按官方 FingerprintHub
修正 product/vendor（comfyui、dask、ai-chatbot、mcp-sse、fastchat、feast、litellm、lobechat、
n8n、xinference、triton 等）。

### 7. openclaw 把 Vite 构建哈希误当 version ✅ 2026-05-22

engine 修复（#1）让后续 http 块的提取器真正执行后暴露：openclaw 的第 3 个提取器
`assets/index-([A-Za-z0-9_-]{6,})\.js`（标 `name: version`）抓的是 Vite 构建哈希（实测 fofamap
真实资产扫出 `ckUmEo1l`），并非版本。**已删除该块**，openclaw 保留两个正经 JSON 版本提取器
（`/__openclaw/control-ui-config.json` 的 `serverVersion`、`/__openclaw/build-info.json` 的 `version`）。
