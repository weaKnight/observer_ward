# observer_ward 私有 Fork 维护流程

本文档面向 `weaKnight/observer_ward` 私有仓的维护者，描述日常开发、与上游
`emo-crab/observer_ward` 的同步、发布、回滚等流程。

## 1. 仓库拓扑

```
upstream  https://github.com/emo-crab/observer_ward.git   (read-only 上游)
origin    https://github.com/weaKnight/observer_ward.git  (私有仓，主要工作区)
```

- 默认分支：`main`
- 长期分支：仅 `main`
- 功能分支命名：`feat/<topic>`、`fix/<topic>`、`chore/<topic>`、`upstream-sync-YYYYMMDD`

## 2. 本地环境

| 组件 | 最低版本 | 安装命令 |
| --- | --- | --- |
| Rust | stable (>= 1.95) | `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh -s -- -y --profile minimal` |
| nuclei | v3.x | 见 [projectdiscovery/nuclei](https://github.com/projectdiscovery/nuclei) |
| jq | 任意 | `apt install jq` |
| protobuf | 3.x | Linux: `apt install protobuf-compiler`，macOS: `brew install protobuf` |

首次克隆：

```bash
git clone https://github.com/weaKnight/observer_ward.git
cd observer_ward
git remote add upstream https://github.com/emo-crab/observer_ward.git
git fetch upstream
```

## 3. 日常开发流程

```bash
# 1. 同步最新 main
git checkout main && git pull origin main

# 2. 切功能分支
git checkout -b feat/my-feature

# 3. 写代码 + 单元测试
#    api_fingerprint 相关测试运行示例：
cargo test -p observer_ward --lib api_fingerprint::

# 4. 本地静态检查
cargo fmt --all
cargo clippy --all-features -p observer_ward --lib -- -D warnings

# 5. 提交（约定式提交）
git add -A
git commit -m "feat(scope): <一句话描述>"

# 6. 推送 + 在 GitHub 开 PR 到 main
git push -u origin feat/my-feature
gh pr create --base main --fill
```

约定式提交类型：`feat | fix | refactor | perf | docs | test | chore | ci`。

## 4. CI 工作流总览

| 文件 | 触发 | 用途 |
| --- | --- | --- |
| `private-ci.yml` | push main / PR | rustfmt + clippy + 单测 + debug build（Ubuntu only） |
| `private-release.yml` | push tag `v*.*.*` 或手工 dispatch | 构建 Linux x86_64-musl 与 aarch64-gnu 二进制并发布到对应 Release |
| `test.yml`（上游） | PR | 受 `emo-crab/` 守卫，私有 fork 不会执行 |
| `default-release.yml`（上游） | workflow_call | 上游用于覆盖 `defaultv4` tag，私有仓不直接使用 |
| `codeql-analysis.yml`（上游） | schedule | GitHub 安全扫描，私有仓需启用 GHAS 才生效 |
| `docker-publish.yml`（上游） | tag | Docker Hub 发布，私有仓默认未配置 secrets，跳过 |

支持的 release 目标平台（仅 Linux）：

- `x86_64-unknown-linux-musl`（静态链接，可在大多数发行版直接运行）
- `aarch64-unknown-linux-gnu`（ARM64 Linux，依赖 glibc）

## 5. 发布版本

打版本格式 `v<YEAR>.<MONTH>.<DAY>`（沿用上游日期版本风格）或语义化 `v0.1.0`。

```bash
# 1. 主干 CI 全绿
gh run list --workflow=private-ci.yml --limit 1

# 2. 同步本地 main
git checkout main && git pull

# 3. 打 tag
git tag -a v2026.05.15 -m "release: ollama fingerprint + nuclei targeted scan"
git push origin v2026.05.15

# 4. 等 GitHub Actions 完成
gh run watch
```

发布完成后 `gh release view v2026.05.15` 可以看到两个 Linux tar.gz 产物以及自动生成的 release notes。

手工触发（不打 tag 也能跑发布）：

```bash
gh workflow run private-release.yml -f tag=v2026.05.15-manual
```

## 5.1 部署与开机自启

### 手动启动命令

```bash
observer_ward \
  --api-server 0.0.0.0:18443 \
  --config-dir /root/.config/observer_ward \
  --token "$(cat /root/.config/observer_ward/.api_token)"
```

- `--api-server 0.0.0.0:18443`：监听所有网卡的 18443 端口；仅本机访问改为 `127.0.0.1:18443`。
- `--config-dir`：指纹与自定义指纹（`custom_fingerprints/`）所在目录。
- `--token`：Bearer 鉴权令牌，此处从权限 600 的 `.api_token` 文件读取。
- `--no-builtin-fingerprint`（可选）：匹配引擎只装载 AI 自定义指纹、跳过内置指纹库。
  用 `deploy.sh` 部署时传 `NO_BUILTIN_FP=1` 即可自动写入该参数。

后台运行（非 systemd 场景）：

```bash
nohup observer_ward --api-server 0.0.0.0:18443 \
  --config-dir /root/.config/observer_ward \
  --token "$(cat /root/.config/observer_ward/.api_token)" \
  > /var/log/observer_ward.log 2>&1 &
```

### systemd 开机自启

unit 模板见 `dev-script/observer_ward.service`。安装步骤：

```bash
# 1. 安装二进制（release 产物）
sudo install -m 0755 target/release/observer_ward /usr/local/bin/observer_ward

# 2. 准备配置目录与 token
mkdir -p /root/.config/observer_ward/custom_fingerprints
cat /proc/sys/kernel/random/uuid > /root/.config/observer_ward/.api_token
chmod 600 /root/.config/observer_ward/.api_token
# 首次需要内置指纹库：
curl -sSL -o /root/.config/observer_ward/web_fingerprint_v4.json \
  https://0x727.github.io/FingerprintHub/web_fingerprint_v4.json

# 3. 安装并启用 service
sudo cp dev-script/observer_ward.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now observer_ward
```

常用运维命令：

```bash
systemctl status observer_ward      # 查看状态
systemctl restart observer_ward     # 重启
systemctl stop observer_ward        # 停止
systemctl disable observer_ward     # 取消开机自启
journalctl -u observer_ward -f      # 实时日志
cat /root/.config/observer_ward/.api_token   # 查看当前 token
```

> nuclei 定向扫描端点 `/v1/scan/nuclei` 需要 `nuclei` 二进制在 PATH 中。
> systemd 默认 PATH 较窄，若 nuclei 装在非标准路径，可在 unit 的 `[Service]`
> 段加 `Environment=PATH=/usr/local/bin:/usr/bin:/bin:<nuclei 所在目录>`。

## 6. 与上游同步

每月或上游有重要变更时执行：

```bash
# 1. 拉上游
git fetch upstream

# 2. 切同步分支
git checkout -b upstream-sync-$(date +%Y%m%d) main

# 3. 合并上游 main
git merge upstream/main

# 4. 解决冲突（重点关注 observer_ward/src/api.rs 和 src/lib.rs，
#    因为我们 fork 加了 api_fingerprint 模块）
#    冲突解决后：
cargo test -p observer_ward --lib
cargo clippy --all-features -p observer_ward --lib -- -D warnings

# 5. 推送并开 PR
git push -u origin upstream-sync-$(date +%Y%m%d)
gh pr create --base main --title "chore: sync with upstream $(date +%Y-%m-%d)" --fill
```

合并 PR 后建议同步打一次发布 tag（如 `v2026.05.16-sync`）便于回滚定位。

## 7. 私有功能与上游对比

私有仓在上游基础上新增了以下接口（详见 `README.md` 中文章节）：

| 端点 | 用途 |
| --- | --- |
| `GET /v1/fingerprints` | 分页列出指纹 |
| `GET /v1/fingerprints/{id}` | 详情 |
| `POST /v1/fingerprints` | 新建自定义指纹 |
| `PUT /v1/fingerprints/{id}` | 更新自定义指纹 |
| `DELETE /v1/fingerprints/{id}` | 删除自定义指纹 |
| `POST /v1/fingerprints/reload` | 重建 ClusterType |
| `POST /v1/fingerprints/upload` | 上传原生 `Template` YAML（支持多文档） |
| `POST /v1/scan/nuclei` | 基于指纹触发 nuclei 定向扫描 |

运行时自定义指纹存放在 `<config_dir>/custom_fingerprints/<id>.yaml`，内置指纹来自
`web_fingerprint_v4.json` / `service_fingerprint_v4.json`。

## 7.1 自定义 AI 指纹维护流程

自定义 AI 指纹的**真源是仓库 `fingerprints/` 目录**（observer_ward `Template` 格式，
每文件一个指纹）。维护即直接编辑这些 YAML：

```bash
# 1. 改/增 fingerprints/<id>.yaml（Template 格式：info.tags 带 ai、metadata.vendor/product 等）
# 2. 重新部署：deploy.sh 把 fingerprints/ 同步到 <config_dir>/custom_fingerprints/，
#    并自动从内置 JSON 剔除与之同名的 id（prune_builtin_custom_collisions）
sudo ./dev-script/deploy.sh
```

写指纹可参照官方 [FingerprintHub](https://github.com/0x727/FingerprintHub) 的规则格式
（matchers/extractors、metadata 的 vendor/product 用于 CPE→CVE 关联）。

> 历史：这些指纹早期由腾讯 AI-Infra-Guard(AIG) 快照经 `--import-aig` 转换而来；现已
> 固化为仓库内原生 `Template`，AIG 转换链路（`aig.rs` / `--import-aig` / `/v1/fingerprints/import`
> 端点）已整体移除，不再参与部署。

## 8. 故障排查与回滚

- **CI 失败**：先看 `private-ci.yml` 日志，必要时本地复现 `cargo clippy --all-features -p observer_ward --lib -- -D warnings`。
- **release 失败**：Tag 已推送但产物缺失时，删除远端 tag 重试：
  ```bash
  git push --delete origin v2026.05.15
  git tag -d v2026.05.15
  gh release delete v2026.05.15 -y
  ```
- **运行时回滚**：在生产机上回退到上一版本：
  ```bash
  gh release download v2026.05.14 -p '*linux-musl*'
  ```

## 9. Secrets 与权限

- 仓库 secrets：默认不需要任何额外 secrets，`GITHUB_TOKEN` 自动注入。
- 若要启用 Docker 镜像发布（可选）：在仓库 Settings → Secrets 配置 `DOCKER_USERNAME`、`DOCKER_TOKEN`，并启用 `docker-publish.yml`。
- 私有仓中 CodeQL 需要 GitHub Advanced Security 订阅。

## 10. 维护检查清单

每次发布前：

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --all-features -p observer_ward --lib -- -D warnings`
- [ ] `cargo test -p observer_ward --lib api_fingerprint::`
- [ ] 手工跑一次 `/v1/scan/nuclei` 端到端测试（参见 README 示例）
- [ ] 版本号 tag 单调递增
- [ ] Release notes 检查无敏感信息
