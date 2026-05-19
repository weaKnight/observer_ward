# observer_ward 指纹管理与 Nuclei 扫描接口文档

本文档描述 observer_ward API server 中**指纹管理**、**指纹识别扫描**与
**基于指纹的 Nuclei 定向扫描**相关接口，供前端与第三方系统对接使用。

## 通用说明

### 服务启动

```bash
observer_ward --api-server 127.0.0.1:8080 --token <your-token> --config-dir <dir>
```

- `--api-server`：监听地址，形如 `127.0.0.1:8080`，也支持 unix socket 路径。
- `--token`：Bearer 鉴权令牌；不传时启动会自动生成一个随机 token。
- `--config-dir`：配置目录，自定义指纹存放于其下 `custom_fingerprints/` 子目录。
- `--no-builtin-fingerprint`：可选开关。开启后**匹配引擎只装载自定义指纹**
  （即 AIG 适配导入的 AI 指纹），跳过 3000+ 条内置指纹库——识别只针对 AI 资产、
  速度更快。不传时行为不变（内置 + 自定义）。

> `--no-builtin-fingerprint` 只影响指纹**匹配引擎**（识别接口与 Nuclei 自动识别）。
> 指纹管理接口不受影响：`GET /v1/fingerprints?scope=all` 仍可查看内置指纹。

### 请求地址

所有接口的基础地址为：`http://<host>:<port>`，以下文档统一以
`http://127.0.0.1:8080` 为示例。

### 鉴权

所有接口均需在请求头携带 Bearer Token：

```
Authorization: Bearer <your-token>
```

鉴权失败返回 `401 Unauthorized`（无响应体）。

### 通用错误响应

除 `401` 外，错误以统一信封返回：

```json
{ "message": "错误原因描述" }
```

### 状态码约定

| 状态码 | 含义 |
| --- | --- |
| 200 | 请求成功 |
| 201 | 资源创建成功 |
| 400 | 请求参数非法（id 不合法、模板格式错误、targets 为空等） |
| 401 | 鉴权失败（缺失或错误的 token） |
| 403 | 禁止操作（试图修改内置只读指纹） |
| 404 | 资源不存在 |
| 409 | 资源冲突（指纹 id 已存在） |
| 503 | 依赖不可用（`nuclei` 二进制不在 PATH 中） |

### 指纹来源（source）

| 取值 | 含义 |
| --- | --- |
| `builtin` | 内置指纹，来自 `web_fingerprint_v4.json` / `service_fingerprint_v4.json`，**只读** |
| `custom` | 自定义指纹，存于 `<config_dir>/custom_fingerprints/<id>.yaml`，可增删改 |

---

## 1. 指纹列表查询

### 功能接口说明

分页查询已加载的指纹，支持按名称、标签、严重度、来源过滤。

> **默认只返回 AI 指纹**（携带 `ai` 标签、由 AI-Infra-Guard 适配导入的指纹）。
> 如需查询全部指纹（含内置非 AI 指纹），传 `scope=all`。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints`

### 请求方式

`GET`

### 请求示例

```bash
# 默认只返回 AI 指纹
curl -sS 'http://127.0.0.1:8080/v1/fingerprints?name=anythingllm&page=1&size=2' \
  -H 'Authorization: Bearer your-token'

# 查询全部指纹（含内置非 AI 指纹）
curl -sS 'http://127.0.0.1:8080/v1/fingerprints?scope=all&page=1&size=50' \
  -H 'Authorization: Bearer your-token'
```

### 请求参数说明

参数均为 URL Query 参数，全部可选。

| 参数 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- |
| `name` | string | 否 | - | 按 id 或名称做不区分大小写的子串匹配 |
| `tag` | string | 否 | - | 按标签精确匹配（指纹的某个 tag 等于该值） |
| `severity` | string | 否 | - | 按严重度过滤，取值 `unknown`/`info`/`low`/`medium`/`high`/`critical` |
| `source` | string | 否 | - | 按来源过滤，取值 `builtin` 或 `custom` |
| `scope` | string | 否 | `ai` | 查询范围，`ai` 仅返回 AI 指纹，`all` 返回全部指纹 |
| `page` | integer | 否 | 1 | 页码，从 1 开始 |
| `size` | integer | 否 | 50 | 每页条数，范围 1–200，超出自动截断 |

### 响应示例

`200 OK`

```json
{
  "total": 1,
  "page": 1,
  "size": 2,
  "items": [
    {
      "id": "anythingllm",
      "name": "anythingllm",
      "author": ["watcherlab"],
      "tags": ["detect", "tech", "anythingllm", "ai"],
      "severity": "info",
      "description": "用于使用任何大语言模型（LLM）与文档对话的AI应用，确保隐私和易用性。",
      "source": "custom"
    }
  ]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `total` | integer | 过滤后命中的指纹总数（非当前页条数） |
| `page` | integer | 当前页码 |
| `size` | integer | 当前每页条数 |
| `items` | array | 当前页指纹简要列表 |
| `items[].id` | string | 指纹唯一标识 |
| `items[].name` | string | 指纹名称 |
| `items[].author` | string[] | 作者列表 |
| `items[].tags` | string[] | 标签列表 |
| `items[].severity` | string | 严重度 |
| `items[].description` | string \| null | AI 描述内容，AI 指纹取自 AIG 原始 `desc` 字段；个别指纹源数据缺失时为 `null` |
| `items[].source` | string | 来源，`builtin` 或 `custom` |

---

## 2. 指纹详情查询

### 功能接口说明

按 id 查询单个指纹的完整定义（含匹配规则）。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/{id}`

### 请求方式

`GET`

### 请求示例

```bash
curl -sS http://127.0.0.1:8080/v1/fingerprints/ollama \
  -H 'Authorization: Bearer your-token'
```

### 请求参数说明

| 参数 | 位置 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | 路径 | string | 是 | 指纹 id，仅允许 `[A-Za-z0-9_.:-]`，长度 1–128，不得包含 `..` 或以 `.` 开头 |

### 响应示例

`200 OK`

```json
{
  "source": "builtin",
  "id": "ollama",
  "info": {
    "name": "ollama",
    "author": "cn-kali-team",
    "tags": "detect,tech,ollama",
    "severity": "info",
    "metadata": {
      "product": "ollama",
      "shodan-query": ["ollama"],
      "vendor": "ollama",
      "verified": true
    }
  },
  "http": [
    {
      "method": "GET",
      "path": ["{{BaseURL}}/"],
      "matchers": [
        { "type": "word", "words": ["ollama"], "case-insensitive": true }
      ]
    }
  ]
}
```

### 响应结果说明

响应是完整的指纹模板（Template）结构，并在顶层附加 `source` 字段。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `source` | string | 来源，`builtin` 或 `custom` |
| `id` | string | 指纹 id |
| `info` | object | 元数据：`name`、`author`、`tags`（逗号分隔字符串）、`severity`、`description`、`metadata` 等 |
| `http` / `tcp` | array | 匹配规则块，含 `method`、`path`、`matchers`、`extractors` 等 |
| `flow` | string | 可选，多请求执行流程 |
| `variables` | object | 可选，模板变量 |

> 注意：详情接口的 `info.tags` 为逗号分隔字符串（模板原始格式），而列表接口
> 的 `items[].tags` 为字符串数组，两者结构不同。

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | id 不合法 | `{"message":"id must not contain '..' or leading '.'"}` |
| 404 | 指纹不存在 | `{"message":"fingerprint not found"}` |

---

## 3. AI 指纹标签查询

### 功能接口说明

返回全部 AI 指纹（携带 `ai` 标签）的标签去重集合，升序排列。可用于前端构造
标签筛选下拉框。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/tags`

### 请求方式

`GET`

### 请求示例

```bash
curl -sS http://127.0.0.1:8080/v1/fingerprints/tags \
  -H 'Authorization: Bearer your-token'
```

### 响应示例

`200 OK`

```json
{
  "total": 5,
  "tags": ["ai", "anythingllm", "detect", "dify", "tech"]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `total` | integer | 去重后的标签数量 |
| `tags` | string[] | 升序、去重后的标签集合 |

> 集合包含 AIG 适配统一附加的结构性标签（`detect`、`tech`、`ai`）以及各指纹的
> product 标签。

---

## 4. AI 指纹名称查询

### 功能接口说明

返回全部 AI 指纹（携带 `ai` 标签）的 id+name 配对列表，按名称（再按 id）升序
排列、按 id 去重。可用于前端构造指纹名称下拉框 / 选择器：以 `id` 作为 value、
`name` 作为展示文案，再用 `id` 调用详情接口。

相比 `GET /v1/fingerprints`，本接口不分页、不返回匹配规则，仅供选名场景使用。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/names`

### 请求方式

`GET`

### 请求示例

```bash
curl -sS http://127.0.0.1:8080/v1/fingerprints/names \
  -H 'Authorization: Bearer your-token'
```

### 请求参数说明

无请求参数，无请求体。

### 响应示例

`200 OK`

```json
{
  "total": 3,
  "items": [
    { "id": "dify", "name": "Dify" },
    { "id": "ollama", "name": "Ollama" },
    { "id": "vllm", "name": "vLLM" }
  ]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `total` | integer | AI 指纹条目数量 |
| `items` | array | 按名称升序排列的 id+name 配对列表 |
| `items[].id` | string | 指纹唯一标识，可作下拉框 value、并用于调用详情接口 |
| `items[].name` | string | 指纹名称，可作下拉框展示文案 |

---

## 5. 创建自定义指纹

### 功能接口说明

新增一条自定义指纹，落盘为 `<config_dir>/custom_fingerprints/<id>.yaml`，并触发
匹配引擎（ClusterType）重建。指纹 id 不得与已有指纹（内置或自定义）重复。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints`

### 请求方式

`POST`

### 请求示例

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/fingerprints \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{
    "id": "demo-api-doc",
    "info": {
      "name": "demo-api-doc",
      "author": "tester",
      "tags": "detect,demo",
      "severity": "info"
    },
    "http": [
      {
        "method": "GET",
        "path": ["{{BaseURL}}/"],
        "matchers": [{ "type": "word", "words": ["Demo"] }]
      }
    ]
  }'
```

### 请求参数说明

请求体为完整的指纹模板（Template）JSON。

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | 指纹 id，仅允许 `[A-Za-z0-9_.:-]`，长度 1–128 |
| `info` | object | 是 | 元数据对象 |
| `info.name` | string | 是 | 指纹名称 |
| `info.author` | string | 否 | 作者，多个用逗号分隔 |
| `info.tags` | string | 否 | 标签，多个用逗号分隔 |
| `info.severity` | string | 是 | 严重度，取值见状态码约定上方 |
| `info.description` | string | 否 | 描述 |
| `http` / `tcp` | array | 是 | 至少一个匹配规则块 |

> 请求体须严格符合模板结构（`deny_unknown_fields`），多余字段或缺失 `severity`
> 等必填字段会被反序列化拦截并返回 `400`。

### 响应示例

`201 Created`

```json
{
  "id": "demo-api-doc",
  "path": "/root/.config/observer_ward/custom_fingerprints/demo-api-doc.yaml",
  "optimized_probes": 9
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 创建的指纹 id |
| `path` | string | 落盘的 YAML 文件绝对路径 |
| `optimized_probes` | integer | 重建后匹配引擎的优化探针数量 |

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | id 不合法 / 模板编译失败 / JSON 反序列化失败 | `{"message":"..."}` |
| 409 | 指纹 id 已存在 | `{"message":"fingerprint 'ollama' already exists"}` |

---

## 6. 更新自定义指纹

### 功能接口说明

覆盖更新一条自定义指纹。**内置指纹只读**，对内置 id 调用本接口返回 `403`。
若 id 在磁盘上尚不存在，本接口等价于创建（upsert）。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/{id}`

### 请求方式

`PUT`

### 请求示例

```bash
curl -sS -X PUT http://127.0.0.1:8080/v1/fingerprints/demo-api-doc \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{
    "id": "demo-api-doc",
    "info": {
      "name": "demo-api-doc",
      "author": "tester",
      "tags": "detect,demo,updated",
      "severity": "low"
    },
    "http": [
      {
        "method": "GET",
        "path": ["{{BaseURL}}/"],
        "matchers": [{ "type": "word", "words": ["Demo v2"] }]
      }
    ]
  }'
```

### 请求参数说明

| 参数 | 位置 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | 路径 | string | 是 | 目标指纹 id |
| 请求体 | body | object | 是 | 完整 Template JSON，结构同「创建」接口 |

> 路径中的 `id` 必须与请求体内的 `id` 一致，否则返回 `400`。

### 响应示例

`200 OK`

```json
{
  "id": "demo-api-doc",
  "path": "/root/.config/observer_ward/custom_fingerprints/demo-api-doc.yaml",
  "optimized_probes": 9
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 更新的指纹 id |
| `path` | string | 落盘的 YAML 文件绝对路径 |
| `optimized_probes` | integer | 重建后匹配引擎的优化探针数量 |

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | id 不合法 / 路径与 body id 不一致 / 模板非法 | `{"message":"..."}` |
| 403 | 试图修改内置指纹 | `{"message":"built-in fingerprints are read-only"}` |

---

## 7. 删除自定义指纹

### 功能接口说明

删除一条自定义指纹文件并重建匹配引擎。仅能删除 `custom` 来源的指纹。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/{id}`

### 请求方式

`DELETE`

### 请求示例

```bash
curl -sS -X DELETE http://127.0.0.1:8080/v1/fingerprints/demo-api-doc \
  -H 'Authorization: Bearer your-token'
```

### 请求参数说明

| 参数 | 位置 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- | --- |
| `id` | 路径 | string | 是 | 待删除的自定义指纹 id |

### 响应示例

`200 OK`

```json
{
  "id": "demo-api-doc",
  "optimized_probes": 9
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 已删除的指纹 id |
| `optimized_probes` | integer | 重建后匹配引擎的优化探针数量 |

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | id 不合法 | `{"message":"..."}` |
| 404 | 该 id 没有对应的自定义指纹（内置指纹同样返回 404） | `{"message":"no custom fingerprint with that id"}` |

---

## 8. 重新加载指纹

### 功能接口说明

从磁盘重新读取内置指纹与全部自定义指纹，重建匹配引擎。适用于在 API 外手工
修改了指纹文件后，需要让 server 生效的场景。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/reload`

### 请求方式

`POST`

### 请求示例

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/fingerprints/reload \
  -H 'Authorization: Bearer your-token'
```

### 请求参数说明

无请求参数，无请求体。

### 响应示例

`200 OK`

```json
{ "optimized_probes": 9 }
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `optimized_probes` | integer | 重建后匹配引擎的优化探针数量 |

---

## 9. 导入 AI 指纹（AI-Infra-Guard 适配）

### 功能接口说明

接收 [AI-Infra-Guard](https://github.com/Tencent/AI-Infra-Guard)（AIG）格式的 AI
基础设施指纹，**自动适配为本工具的 `Template` 格式**并落盘为自定义指纹，随后重建
匹配引擎。AIG 指纹按 Apache-2.0 许可证使用，转换产物会在 `info.reference` 与
`info.metadata.source` 中保留归属声明。

导入后的指纹来源为 `custom`，并统一带有 `ai` 标签，可用
`GET /v1/fingerprints?tag=ai` 过滤。

> 命令行也提供等价能力：`observer_ward --import-aig <文件或目录> --config-dir <dir>`。

### 适配规则

AIG 与本工具 `Template` 的格式差异由服务端自动转换：

| AIG 写法 | 转换结果 |
| --- | --- |
| `info.desc` | `info.description` |
| 无 `id` | 由 `info.name` 规范化生成（小写、空白转 `-`） |
| 无 `tags` | 合成 `detect,tech,<product>,ai` |
| `path: '/'` | `path: ["{{BaseURL}}/"]` |
| `body="X"` | `{type: word, part: body, words: ["X"]}` |
| `header="X"` | `{type: word, part: header, words: ["X"]}` |
| `title="X"` | `{type: regex, regex: ["(?mi)<title[^>]*>X.*?</title>"]}` |
| `icon="H"` | `{type: favicon, hash: ["H"]}` |
| `A && B` | 多个 matcher + `matchers-condition: and` |
| `A \|\| B` | 多个 matcher（默认 OR） |
| `version` 块 + `extractor` | 追加一条带 regex `extractors` 的 `http` 请求 |

> 单条 matcher DSL 中不支持 `&&` 与 `\|\|` 混用；遇到无法解析的 matcher 会跳过
> 并在响应的 `warnings` 中说明，不影响该指纹其余规则的转换。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/import`

### 请求方式

`POST`

### 请求示例

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/fingerprints/import \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{
    "content": "info:\n  name: ollama\n  severity: info\nhttp:\n  - method: GET\n    path: \"/\"\n    matchers:\n      - body=\"Ollama is running\"\n",
    "overwrite": false
  }'
```

### 请求参数说明

请求体为 JSON 对象。

| 字段 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- |
| `content` | string | 是 | - | AIG 格式指纹 YAML 原文；支持以 `---` 分隔的多文档 |
| `overwrite` | boolean | 否 | `false` | 是否覆盖同名的已有自定义指纹 |

### 响应示例

`200 OK`

```json
{
  "imported": 2,
  "skipped": 1,
  "failed": 1,
  "optimized_probes": 35,
  "results": [
    {
      "source": "document #1",
      "id": "ollama",
      "status": "imported",
      "path": "/root/.config/observer_ward/custom_fingerprints/ollama.yaml"
    },
    {
      "source": "document #2",
      "id": "dify",
      "status": "imported",
      "path": "/root/.config/observer_ward/custom_fingerprints/dify.yaml",
      "warnings": ["rule[0]: skip matcher (mixed '&&' and '||' in one matcher is not supported): ..."]
    },
    {
      "source": "document #3",
      "id": "vllm",
      "status": "skipped",
      "message": "custom fingerprint already exists (set overwrite=true)"
    },
    {
      "source": "document #4",
      "status": "failed",
      "message": "yaml parse failed: ..."
    }
  ]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `imported` | integer | 成功导入并落盘的指纹数 |
| `skipped` | integer | 因 id 冲突而跳过的指纹数 |
| `failed` | integer | 解析或转换失败的指纹数 |
| `optimized_probes` | integer \| null | 有指纹导入时为重建后的优化探针数，否则为 `null` |
| `results` | array | 每个文档的处理结果 |
| `results[].source` | string | 来源标识，多文档时为 `document #N` |
| `results[].id` | string | 转换得到的指纹 id（失败且未解析出指纹时缺省） |
| `results[].status` | string | `imported` / `skipped` / `failed` |
| `results[].path` | string | 落盘路径，仅 `imported` 时存在 |
| `results[].warnings` | string[] | 转换过程中的非致命告警，可能缺省 |
| `results[].message` | string | `skipped` / `failed` 的原因说明 |

> 本接口为批量部分成功语义：只要请求体本身是合法 JSON，即返回 `200`，逐条结果
> 见 `results`。`skipped` 包含两种情况：与**内置指纹** id 冲突（内置只读，不可覆盖），
> 或与已有**自定义指纹**冲突且未设 `overwrite`。

---

## 10. 上传指纹 YAML（原生格式）

### 功能接口说明

直接上传 **observer_ward 原生 `Template` 格式**的指纹 YAML 文件，逐条校验后落盘
为自定义指纹，随后重建匹配引擎。

与 `POST /v1/fingerprints/import` 的区别：

- `import` 接收 **AI-Infra-Guard 格式**并自动适配，请求体是包裹了 `content`
  字段的 JSON；
- 本接口**不做任何 DSL 适配**，请求体即 YAML 原文，方便用
  `curl --data-binary @file.yaml` 直传文件。支持以 `---` 分隔的多文档。

落盘后的指纹来源为 `custom`。是否携带 `ai` 标签取决于 YAML 自身的 `info.tags`。

### 请求地址

`http://127.0.0.1:8080/v1/fingerprints/upload`

### 请求方式

`POST`

### 请求示例

```bash
# 直传单个指纹文件
curl -sS -X POST 'http://127.0.0.1:8080/v1/fingerprints/upload' \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/x-yaml' \
  --data-binary @ollama.yaml

# 覆盖同名的已有自定义指纹
curl -sS -X POST 'http://127.0.0.1:8080/v1/fingerprints/upload?overwrite=true' \
  -H 'Authorization: Bearer your-token' \
  --data-binary @ollama.yaml
```

### 请求参数说明

请求体为 YAML 原文（`Content-Type` 不限）。

| 参数 | 位置 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- | --- |
| `overwrite` | query | boolean | 否 | `false` | 是否覆盖同名的已有自定义指纹 |
| 请求体 | body | yaml | 是 | - | 原生 `Template` 指纹 YAML，支持 `---` 分隔的多文档，上限 1MB |

### 响应示例

`200 OK`

```json
{
  "imported": 1,
  "skipped": 1,
  "failed": 1,
  "optimized_probes": 35,
  "results": [
    {
      "source": "document #1",
      "id": "ollama",
      "status": "imported",
      "path": "/root/.config/observer_ward/custom_fingerprints/ollama.yaml"
    },
    {
      "source": "document #2",
      "id": "wordpress",
      "status": "skipped",
      "message": "id collides with a built-in fingerprint"
    },
    {
      "source": "document #3",
      "status": "failed",
      "message": "not a valid template: missing field `info`"
    }
  ]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `imported` | integer | 成功落盘的指纹数 |
| `skipped` | integer | 因 id 冲突而跳过的指纹数 |
| `failed` | integer | 解析或校验失败的指纹数 |
| `optimized_probes` | integer \| null | 有指纹落盘时为重建后的优化探针数，否则为 `null` |
| `results` | array | 每个 YAML 文档的处理结果 |
| `results[].source` | string | 来源标识，为 `document #N` |
| `results[].id` | string | 指纹 id（解析失败时缺省） |
| `results[].status` | string | `imported` / `skipped` / `failed` |
| `results[].path` | string | 落盘路径，仅 `imported` 时存在 |
| `results[].message` | string | `skipped` / `failed` 的原因说明 |

> 本接口为批量部分成功语义：只要请求体非空且至少包含一个 YAML 文档，即返回
> `200`，逐条结果见 `results`。`skipped` 包含两种情况：与**内置指纹** id 冲突
> （内置只读，不可覆盖），或与已有**自定义指纹**冲突且未设 `overwrite=true`。

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | 请求体为空 / 非 UTF-8 / 不含任何 YAML 文档 | `{"message":"..."}` |

---

## 11. 基于指纹的 Nuclei 定向扫描

### 功能接口说明

对目标发起 Nuclei 漏洞扫描。可以两种方式选定扫描范围：

- **显式模式**：直接给出 `fingerprint_ids` / `fingerprint_names`，系统取这些指纹
  的标签生成 Nuclei 的 `-tc` 标签条件。
- **自动识别模式**（`auto_detect=true`）：先对目标执行常规指纹识别，再用命中的
  指纹标签触发 Nuclei。

两种方式可叠加。还可通过 `extra_tags` 追加标签、`plugins` 指定本地模板路径。
该接口为同步调用，会阻塞至 Nuclei 执行完成。

### 请求地址

`http://127.0.0.1:8080/v1/scan/nuclei`

### 请求方式

`POST`

### 请求示例

显式指定指纹：

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/scan/nuclei \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{
    "targets": ["http://192.168.1.70:11434/"],
    "fingerprint_ids": ["ollama"]
  }'
```

自动识别模式：

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/scan/nuclei \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{
    "targets": ["http://192.168.1.70:11434/"],
    "auto_detect": true,
    "nuclei_args": ["-severity", "high,critical"]
  }'
```

### 请求参数说明

请求体为 JSON 对象。

| 字段 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- |
| `targets` | string[] | 是 | - | 扫描目标 URL 列表，非法 URI 会被过滤；全部非法返回 400 |
| `fingerprint_ids` | string[] | 否 | `[]` | 按指纹 id 选取，取其标签生成 Nuclei 条件 |
| `fingerprint_names` | string[] | 否 | `[]` | 按指纹名称选取 |
| `extra_tags` | string[] | 否 | `[]` | 追加的 Nuclei 标签 |
| `nuclei_args` | string[] | 否 | `[]` | 透传给 Nuclei 的额外命令行参数；非空时覆盖 server 启动时的 `--nuclei-args` |
| `auto_detect` | boolean | 否 | `false` | 为 `true` 时先做指纹识别再扫描 |
| `plugins` | string[] | 否 | `[]` | 本地 Nuclei 模板文件路径，经 `-t` 传入 |

> 当 `fingerprint_ids` / `fingerprint_names` 未命中任何指纹，且 `extra_tags` 与
> `plugins` 也为空时，返回 `400`。

### 响应示例

`200 OK`

```json
{
  "targets": ["http://192.168.1.70:11434/"],
  "matched_fingerprints": ["ollama"],
  "fingerprint_results": [],
  "nuclei": [
    {
      "name": "ollama",
      "nuclei": [
        {
          "template-id": "CVE-2024-37032",
          "matched-at": "http://192.168.1.70:11434/api/push",
          "timestamp": "2026-05-15T14:00:26.135827596+08:00",
          "info": {
            "name": "Ollama - Remote Code Execution",
            "severity": "critical",
            "tags": "cve,cve2024,ollama,rce,ai,vkev,vuln"
          },
          "curl-command": "curl -X 'POST' ..."
        },
        {
          "template-id": "ollama-improper-authorization",
          "matched-at": "http://192.168.1.70:11434/api/tags",
          "info": { "name": "Ollama - Improper Authorization", "severity": "medium" }
        },
        {
          "template-id": "ollama-llm-panel",
          "matched-at": "http://192.168.1.70:11434/",
          "info": { "name": "Ollama LLM Panel - Detect", "severity": "info" }
        }
      ]
    }
  ]
}
```

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `targets` | string[] | 本次请求的目标列表（原样回显） |
| `matched_fingerprints` | string[] | 实际用于生成 Nuclei 条件的指纹 id 列表 |
| `fingerprint_results` | array | `auto_detect=true` 时的指纹识别结果；显式模式下为空数组 |
| `nuclei` | array | 按指纹名分组的扫描结果 |
| `nuclei[].name` | string | 触发该组的指纹名称 |
| `nuclei[].nuclei` | array | 该组命中的 Nuclei 结果列表 |

单条 Nuclei 结果字段（字段名为 kebab-case，沿用 Nuclei 原始输出）：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `template-id` | string | Nuclei 模板 id |
| `matched-at` | string | 命中的具体 URL |
| `timestamp` | string | 命中时间（RFC3339） |
| `info` | object | 模板元信息：`name`、`severity`、`tags`、`description`、`reference` 等 |
| `curl-command` | string | 可复现该命中的 curl 命令 |
| `meta` | object | 提取到的额外元数据 |

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | `targets` 为空 / 全部 URI 非法 / 未命中任何指纹且无 tag/plugin | `{"message":"..."}` |
| 503 | 服务器未安装 `nuclei` 二进制 | `{"message":"nuclei binary not found in PATH"}` |

---

## 12. 指纹识别扫描

### 功能接口说明

对目标主动发起请求并做技术栈 / 产品指纹识别，是 observer_ward 的核心扫描接口。

可通过**可选 query 参数 `scope`** 选择匹配引擎使用的指纹范围：

- `scope=ai`（**默认**）：只使用携带 `ai` 标签的 AI 指纹，扫描更快、聚焦 AI 资产。
- `scope=all`：使用全部指纹（内置 + 自定义）。

> 不带 `scope` 参数时按默认值 `ai` 处理；请求体 schema 不变。
> 服务端启动若带 `--no-builtin-fingerprint`，引擎本就只装载 AI 指纹，
> 此时 `scope=all` 与 `scope=ai` 等价。

支持两种结果返回方式：

- **同步模式**（默认）：阻塞至扫描完成，结果在响应体中返回。
- **Webhook 异步模式**：请求体带 `webhook` 字段时立即返回 `200`，
  扫描完成后将结果 POST 到该回调地址。

### 请求地址

`http://127.0.0.1:8080/v1/observer_ward`

### 请求方式

`POST`

### 请求示例

默认（只扫 AI 指纹）：

```bash
curl -sS -X POST http://127.0.0.1:8080/v1/observer_ward \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{"target": ["http://192.168.1.70:11434/"]}'
```

显式使用全部指纹：

```bash
curl -sS -X POST 'http://127.0.0.1:8080/v1/observer_ward?scope=all' \
  -H 'Authorization: Bearer your-token' \
  -H 'Content-Type: application/json' \
  -d '{"target": ["http://192.168.1.70:11434/"], "timeout": 10}'
```

### 请求参数说明

**Query 参数**

| 参数 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- |
| `scope` | string | 否 | `ai` | 指纹范围，`ai` 或 `all`；非法值返回 `400` |

**请求体**为 JSON 对象，常用字段如下（其余字段不在 API 模式下生效）：

| 字段 | 类型 | 必填 | 默认 | 说明 |
| --- | --- | --- | --- | --- |
| `target` | string[] | 是 | - | 扫描目标，支持 `http(s)://host`、`host:port`、`tcp://host:port` |
| `timeout` | number | 否 | `10` | 单请求超时（秒） |
| `thread` | number | 否 | CPU 核数×4 | 并发数（跨目标 worker，同时也是单目标内子路径探测的并发上限） |
| `ir` | boolean | 否 | `false` | 响应中附带请求 / 响应原文 |
| `ic` | boolean | 否 | `false` | 响应中附带证书信息 |
| `webhook` | string | 否 | - | 结果回调地址；提供时转为异步模式 |
| `webhook-auth` | string | 否 | - | 回调请求的 `Authorization` 头 |

> `mode`、`proxy`、`plugin`、`nuclei-args` 以服务端启动配置为准，请求体内传入会被忽略。

### 响应示例

同步模式 `200 OK`：

```json
{
  "results": [
    {
      "task_id": null,
      "target": "http://192.168.1.70:11434/",
      "matched": [
        {
          "base_url": "http://192.168.1.70:11434/",
          "result": {
            "title": ["Ollama"],
            "length": 17,
            "status": 200,
            "favicon": [],
            "name": ["ollama"],
            "fingerprints": [
              { "name": "ollama", "version": "", "confidence": 100 }
            ]
          }
        }
      ],
      "success": true
    }
  ]
}
```

Webhook 异步模式：立即返回 `200 OK`（空响应体），扫描结果随后 POST 到 `webhook`。

### 响应结果说明

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `results` | array | 每个目标一条 `FingerprintResult` |
| `results[].task_id` | string\|null | 任务 id（队列模式下有值，HTTP 同步调用为 `null`） |
| `results[].target` | string | 被扫描的目标 |
| `results[].matched` | array | 按 `base_url`（含子路径）分组的识别结果 |
| `results[].matched[].base_url` | string | 该组结果对应的 URL |
| `results[].matched[].result.title` | string[] | 页面标题集合 |
| `results[].matched[].result.status` | number | HTTP 状态码 |
| `results[].matched[].result.name` | string[] | 命中的指纹名称简表 |
| `results[].matched[].result.fingerprints` | array | 详细指纹匹配结果 |
| `results[].matched[].result.favicon` | array | favicon 哈希（mmh3 / md5） |
| `results[].success` | boolean | 该目标是否扫描成功 |
| `results[].error` | string | 失败原因（成功时不返回） |

### 错误响应

| 状态码 | 场景 | 响应体 |
| --- | --- | --- |
| 400 | `scope` 取值非法（非 `ai` / `all`） | actix 提取错误文本 |
| 401 | token 校验失败 | 空 |

---

## 附录：端点速查

| # | 方法 | 路径 | 用途 |
| --- | --- | --- | --- |
| 1 | GET | `/v1/fingerprints` | 指纹分页列表（默认仅 AI 指纹，`scope=all` 查全部） |
| 2 | GET | `/v1/fingerprints/tags` | AI 指纹标签去重集合 |
| 3 | GET | `/v1/fingerprints/names` | AI 指纹 id+name 配对列表 |
| 4 | GET | `/v1/fingerprints/{id}` | 指纹详情 |
| 5 | POST | `/v1/fingerprints` | 创建自定义指纹 |
| 6 | PUT | `/v1/fingerprints/{id}` | 更新自定义指纹 |
| 7 | DELETE | `/v1/fingerprints/{id}` | 删除自定义指纹 |
| 8 | POST | `/v1/fingerprints/reload` | 重新加载指纹并重建引擎 |
| 9 | POST | `/v1/fingerprints/import` | 导入 AI 指纹（AI-Infra-Guard 适配） |
| 10 | POST | `/v1/fingerprints/upload` | 上传原生格式指纹 YAML（支持多文档） |
| 11 | POST | `/v1/scan/nuclei` | 基于指纹的 Nuclei 定向扫描 |
| 12 | POST | `/v1/observer_ward` | 指纹识别扫描（`scope=ai` 默认 / `all`） |
