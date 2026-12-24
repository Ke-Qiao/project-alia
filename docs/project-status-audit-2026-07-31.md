# Project Alia 项目现状审计与 MVP 管理基线

审计日期：2026-07-31  
审计范围：`alia-server`、`alia-embedded`、`alia-frontend`、`crates/proto`、`crates/transport`、配置、迁移、测试、脚本与项目文档。  
状态：等待项目所有者确认。

## 1. 结论摘要

Project Alia 已经不是概念验证项目。中心服务、Embedded 边缘节点、Expo 前端、REST/WebSocket/gRPC 契约、语音链路、认证、设置、Chat/Sandbox、记忆、表达系统和主动关怀均有实际代码与测试基础。

当前最准确的项目阶段是：

> **多个功能 MVP 已落地，情感人格 Phase 3B 处于在研工作区，但项目尚未达到可安全发布的生产状态。**

下一阶段不建议继续扩大功能面。应先完成四件事：

1. 修复生产阻断的安全与资源上限问题。
2. 将当前超大、未提交的跨模块变更切成可审查 checkpoint。
3. 合并旧 Proactive 与新 Cognition/Initiative 双轨系统。
4. 建立真正覆盖 Server、Embedded、Frontend 的默认 CI 质量门。

## 2. 审计口径与限制

- 本报告基于 2026-07-31 的本地工作区，而不是只基于 `HEAD`。
- 审计开始时，本地 `master` 比 `origin/master` 多 19 个提交。
- 审计开始时有 67 个已跟踪文件被修改、54 个未跟踪条目；已跟踪 diff 约为 `+8038/-673`。
- affective/cognition/initiative、Personality Lab、新迁移和多组测试仍包含未跟踪文件。因此“本地可运行”不能等同于“已经形成可复现提交”。
- 硬件、真实局域网攻击路径、恶意 gRPC 客户端、真实模型服务与 Raspberry Pi 外设未在本次静态审计中实机复现。
- 文档中记录的历史通过结果不能替代本次工作区的重新验证；本报告只把本轮实际运行的命令列为当前证据。

## 3. 项目进展

| 子系统 | 当前状态 | 已有成果 | 尚未闭环 |
| --- | --- | --- | --- |
| Server 基础设施 | 已落地 | Axum API、OpenAPI、WebSocket、模块生命周期、Provider、Channel、认证、设置、规则、调度、工具、技能、插件存储、PostgreSQL 迁移 | 安全初始化、迁移原子性、关键 PostgreSQL 测试默认不执行 |
| Embedded | MVP 已落地 | Audio、Binding、Plugin、Settings、Sensor、Expression 六组 gRPC 服务；SQLite 状态；设备/服务端双向签名身份；本地语音与硬件模块 | 流资源上限、播放协议关联、插件安全边界、真机矩阵 |
| Frontend | 功能型 MVP 已落地 | Onboarding/Connect、Chat、Workspace、Runtime、Settings、Cognition Inspector、Personality Lab、LAN/BLE discovery | 内部工具隔离、页面拆分、WebSocket token 生命周期、移动端恢复语义 |
| Text Chat / Sandbox | 已落地 | `docs/chat-sandbox-todo.md` 的 Phase 1-5 已标记完成；Chat、流式事件、受控文件/命令操作和审批 UI 已存在 | PTY、多文件 diff、长任务和容器隔离仍明确延期 |
| Affective / Cognition | 在研 MVP | durable cognitive event、user state、Thought、semantic affect inference、Decision、Feedback、Inspector 已接入 | 当前大量代码未提交；真实传感器尚未形成 contextual observation/opportunity |
| Initiative Phase 3A/3B | 技术实现完成、待产品确认 | Web 主动消息、receipt、幂等、恢复、provider-neutral opening generation、Lab 验收入口 | 人格观感签字未完成；旧 Proactive 尚未退役；真实自然机会生产者未接入 |
| 生产发布 | 未就绪 | 有较丰富单元/集成测试与操作文档 | 存在 P0 安全/资源问题、无 CI、默认测试不覆盖全项目、设备链路仍为明文 gRPC |

### 3.1 已确认的实现证据

- Server API 已注册 affective lab、cognition、initiative、proactive、conversation、settings、skills、tools 等领域：`packages/alia-server/src/api/mod.rs:29`。
- 普通对话已经接入 affective worker：`packages/alia-server/src/channels/pipeline.rs:4017`。
- Cognition/Initiative 有持久化事件、状态、候选、决策、反馈、投递和 opening generation 迁移：`packages/alia-server/migrations/m20260722_000001_create_affective_shadow.sql` 至 `m20260731_000001_add_initiative_opening_output_truncated_failure_code.sql`。
- Embedded 启动时注册六组 gRPC 服务：`packages/alia-embedded/src/module/builder.rs:53`。
- Server→Embedded 与 Embedded→Server 均使用 Ed25519 签名 token：`packages/alia-server/src/channels/embedded/auth.rs:5`、`packages/alia-embedded/src/module/speech/transport.rs:190`。
- Frontend 已将 Cognition Inspector 和 Personality Lab 接入侧栏及 Runtime：`packages/alia-frontend/components/app/app-shell.tsx:40`、`packages/alia-frontend/app/(app)/runtime.tsx:67`。
- Chat 已接入主动消息来源验证、轮询和 access-token 自动刷新：`packages/alia-frontend/app/(app)/chat.tsx:83`、`packages/alia-frontend/lib/api/client.ts:174`。
- 移动端 Connect 已接入 LAN server discovery、BLE discovery 和网络配置：`packages/alia-frontend/app/(public)/connect.tsx:112`。

## 4. 需要 Debug：已证实问题

### P0：发布前必须解决

#### P0-1 OOBE 可被局域网未认证请求写入任意进程可写路径

- OOBE 路由明确为 unauthenticated setup API：`packages/alia-server/src/oobe/routes.rs:1`。
- `save-config` 接受请求方提供的任意 `path`，创建父目录并执行 `std::fs::write`：`packages/alia-server/src/oobe/routes.rs:81`、`:121`、`:132`。
- OOBE 使用 permissive CORS，并通过服务发现广播；监听地址绑定 `0.0.0.0`：`packages/alia-server/src/main.rs:141`、`:147`、`:156`。

影响：首次启动阶段，同网段请求方可能覆盖服务进程有权限写入的文件。

建议验收标准：OOBE 默认只监听 loopback；保存路径由服务端白名单决定；setup 使用一次性 token；加入拒绝绝对路径/越界路径的测试。

#### P0-2 首位管理员存在局域网抢注窗口

- `/api/v1/auth/register` 在用户表为空时把首位注册者设为 admin：`packages/alia-server/src/api/auth.rs:221`、`:241`、`:274`。
- 事务锁能避免两个并发请求同时成为首位管理员，但不能证明发起者是设备所有者。

影响：服务器首次对外可达时，最先调用注册 API 的人可成为管理员。

建议验收标准：首位 owner 创建必须由本机 OOBE 的一次性凭据授权；普通注册接口在初始化后永久关闭。

#### P0-3 Server 音频 ingress 可无限累计内存

- `UploadCapturedAudio` 只在流开始时认证一次。
- 所有 frame 被持续追加到单个无上限 `Vec`，没有总字节、帧数、时长或 idle timeout：`packages/alia-server/src/grpc/audio_ingress.rs:103`。

影响：持有合法起始 token 的客户端可通过不结束的流持续占用服务端内存。

建议验收标准：设置单帧、总 payload、最大持续时间和 idle timeout；超限返回 typed gRPC error；长流定期重验权限。

#### P0-4 Embedded 插件安装路径校验会误判正常 zip

- Builder 使用相对目录 `plugins`：`packages/alia-embedded/src/module/builder.rs:389`。
- 安装逻辑把 `plugin_dir` canonicalize 为绝对路径，却将相对 `out_path` normalize 后直接与绝对 base 比较：`packages/alia-embedded/src/plugin/registry.rs:118`、`:131`、`:139`、`:154`。

影响：正常 zip 的首个条目很可能被误判为 path traversal，导致生产插件安装不可用。

建议验收标准：先增加最小正常 zip/恶意 zip 回归测试，再统一为绝对 canonical base 下的安全 join，并在临时目录完整验证后原子替换。

### P1：下一批可靠性修复

| 问题 | 证据 | 影响 |
| --- | --- | --- |
| Refresh token rotation 非事务 | `packages/alia-server/src/api/auth.rs:327` | 并发 refresh 可重复签发；撤销成功、继任 token 写入失败时会丢会话 |
| SQL migration 非事务 | `packages/alia-server/src/migrations.rs:40`、`:113` | 中途失败会留下部分 schema 且版本未记录；手写分号拆分不支持复杂 SQL |
| gRPC token 实际寿命与声明不符 | `crates/transport/src/lib.rs:13`、`:203` | TTL 为 15 分钟，但 `iat` 必须在 5 分钟 skew 内，长流约 5 分钟即会被拒绝 |
| 下行音频两 RPC 缺少可靠关联 | `crates/proto/proto/audio.proto:48`、`:68` | `AudioChunk` 无 `request_id`，并发 Play/Upload 可能错配 source、采样率或 finished event |
| Embedded settings/volume 非原子 | `packages/alia-embedded/src/settings.rs:60`、`packages/alia-embedded/src/grpc/settings_service.rs:97` | 返回失败时 TOML、内存或 SQLite 中的一部分可能已经改变 |
| Plugin 权限/资源声明未执行 | `packages/alia-embedded/src/plugin/manifest.rs:48`、`plugin/registry.rs:228` | CPU、内存、GPIO、network、USB 字段只是元数据，不是安全边界 |
| JWT 环境变量文档与实现不一致 | `packages/alia-server/README.md:47`、`packages/alia-server/src/config.rs:2212` | 文档写 `JWT_SECRET`，代码只读 `ALIA_JWT_SECRET` |
| 示例 JWT secret 未被启动拒绝 | `config/server.example.toml:37` | 用户复制示例后可能带着 `change-me-in-production` 运行 |
| `memory_capture_llm` 重复应用设置 | `packages/alia-server/src/module/registry.rs:170`、`:188` | 一次热更新对同一模块执行两次，可能产生重复副作用与报告 |
| Web 同源模式手动刷新遗漏 conversation events | `packages/alia-frontend/lib/session/provider.tsx:65`、`app/(app)/chat.tsx:187` | 点击刷新后来源标签仍需等待轮询 |
| 移动端 observation 恢复意图不持久 | `packages/alia-frontend/lib/personality-lab/observation-intent.ts:284` | JS runtime 重启后丢失 idempotency key 与待恢复状态 |

## 5. 需要 Debug：高概率但仍需联调确认

以下问题有明确静态路径，但在修复前应先补最小复现：

1. **Chat access token 刷新后 WebSocket 不重连。** HTTP 能自动 refresh，但已经用旧 token 建立的 socket 不会随 token 变化重建：`packages/alia-frontend/app/(app)/chat.tsx:257`、`:329`。用短 TTL token 验证是否退化为无流式响应。
2. **所有未识别的 HTTP 409 被 Personality Lab 当作 still processing。** `packages/alia-frontend/lib/personality-lab/observation-intent.ts:268` 依赖文本识别 conflict；其他业务冲突可能形成错误恢复循环。应使用结构化错误码。
3. **Embedded settings 可把 direct-response audio dir 改到任意绝对目录。** 远程 patch 未保护该字段，后续上传会创建目录并写文件：`packages/alia-embedded/src/settings.rs:90`、`grpc/settings_service.rs:559`。需要先确认产品对绑定 server 的文件写入授权边界。
4. **Ingress 流内元数据可变化。** Server 使用最后一帧的 sample rate/channels/encoding 解释所有累计 bytes：`packages/alia-server/src/grpc/audio_ingress.rs:123`。需用畸形多帧流验证 STT 影响。

## 6. 需要优化

### 6.1 工程与质量门

1. 根级 `pnpm test` 只运行 `alia-server`、`alia-proto`、`alia-transport`，不运行 Embedded 或 Frontend 测试：`package.json:13`。
2. 根级 `pnpm run lint` 同样排除 Embedded；Frontend 没有 lint/fmt 脚本：`package.json:20`、`packages/alia-frontend/package.json:5`。
3. 未发现 GitHub Actions、GitLab CI 或其他 CI 配置。质量闭环目前依赖人工执行。
4. 关键 PostgreSQL 测试使用 `#[ignore = "requires PostgreSQL"]`，普通 `pnpm test` 不会覆盖；专项入口为 `pnpm run test:postgres`。
5. `package.json` 声明 `pnpm@10.28.1`，`mise.toml` 安装 `pnpm 10.33.4`。本次所有标准 pnpm 检查在执行脚本前即被 pnpm 的 registry signature 校验拒绝，工具链当前不可复现。
6. Server 和 Embedded crate 全局 `#![allow(dead_code)]`：`packages/alia-server/src/lib.rs:1`、`packages/alia-server/src/main.rs:1`、`packages/alia-embedded/src/lib.rs:1`。这会掩盖未接通或过时设计。

建议：新增一个默认 `check` 入口统一执行 Rust、Embedded、Frontend 和协议检查，并在 CI 中使用同一命令；PostgreSQL 与平台硬件测试拆为明确 job。

### 6.2 可维护性

当前已有多个超大文件：

- `packages/alia-server/src/channels/pipeline.rs`：约 4,940 行。
- `packages/alia-server/src/affective_shadow/mod.rs`：约 4,558 行。
- `packages/alia-server/src/api/affective_lab/observation.rs`：约 4,130 行。
- `packages/alia-server/src/api/affective_lab.rs`：约 3,507 行。
- `packages/alia-server/src/cognition/runtime.rs`：约 3,429 行。
- `packages/alia-frontend/lib/i18n/index.ts`：约 3,052 行。
- `packages/alia-frontend/app/(app)/personality-lab.tsx`：约 2,931 行。
- `packages/alia-frontend/app/(app)/cognition.tsx`：约 1,454 行。

建议优先按职责拆分，而不是做抽象重写：

- `affective_shadow`：enqueue、claim/recovery、inference、reducer、delivery、query view。
- Personality Lab：Timeline、Observation、Semantic Regression、Simulation Result、Decision Detail 与 controller hook。
- Cognition Inspector：列表查询、detail validator、view components。
- Pipeline：input preparation、routing、tool loop、persistence、streaming、affective handoff。

### 6.3 性能与容量

- Affective worker 每 5 秒扫描待处理事件/决策/generation，并在处理时读取用户完整事件历史：`packages/alia-server/src/affective_shadow/mod.rs:443`、`:2354`。历史增长后可能形成近似 O(N²) 读取。
- Cognition Inspector 默认 5 秒轮询，Personality Lab 也有多组状态请求。应在生产 UI 中使用事件驱动失效或至少合并刷新。
- 所有网络流应统一 message limit、总 payload limit、idle timeout、最大持续时间和 cancellation 语义。

## 7. 多余、未接入或不应直接暴露的设计

这里的“多余”不表示概念没有价值，而是指当前没有形成可用闭环、被忽略或不应进入正式用户面。

| 设计 | 当前事实 | 建议 |
| --- | --- | --- |
| `BiDirectionalAudio` | Proto 声明 full-duplex；Embedded 只消费输入，返回流不发送 frame，Server 未发现调用方 | 若近期不做实时全双工，标记 deprecated 并移出活跃 API；否则先写端到端契约测试 |
| Plugin sensor/event 声明 | `type=sensor` 未连接 SensorRegistry，publish/subscribe 只解析不路由 | 不应继续扩充 manifest；先实现 bridge 或移除未兑现字段 |
| Plugin resource/permission 字段 | 已声明但启动时未 enforcement | UI/文档必须标注“未隔离”；生产插件前实现真实沙箱 |
| `max_bind_attempts` / `lockout_duration_sec` | 作为兼容字段公开，但 BindingManager 构造器明确忽略 | 标记 deprecated，随后删除或真正实现 |
| Personality Lab / Semantic Regression | 研发与产品验收工具，但所有登录用户都可在侧栏和 Runtime 看到 | 增加 development/admin feature flag |
| `docs/todo.md` | 前 37 行是 TODO，之后混入约 1,350 行 Expression 架构长文 | 把设计稿移到独立历史文档，把 TODO 恢复为可执行清单 |
| 本地生成物 | `.pnpm-store/`、module 内 Android `.gradle/`、`config/.alia-sandbox/` 未被根 ignore 覆盖 | 补 ignore；不要提交运行态和构建缓存 |

## 8. 重复设计

### 8.1 旧 Proactive 与新 Cognition/Initiative 双轨

- 旧 `ProactiveService` 与新 `AffectiveShadowService` 同时注册：`packages/alia-server/src/state.rs:26`、`module/builder.rs:768`。
- 前端 Runtime 仍展示旧 `/api/v1/proactive/*`，同时又有新 cognition/initiative 流程。
- 旧服务使用 no-op 投递，新服务已有 Web delivery receipt。
- Phase 3A 文档明确承认两套链路都可能创建标题为“Alia 主动陪伴”的会话，并且 legacy scheduler 仍可能产生旧审计记录：`docs/affective-personality-loop-phase3a-mvp-technical-book.md:555`。

建议：在新增真实 sensor opportunity 之前冻结旧链路功能；设计一次兼容迁移，将旧 status/feedback 映射为只读历史，正式行为只保留新 Initiative 链。

### 8.2 Sensor push 与 pull 双通道

- Server 可主动调用 `EmbeddedSensor.List/Read/Invoke`。
- `ServerAudioIngress` 又声明 `ReportSensorData` push RPC，但 Embedded 未发现调用方。

建议：确定一个主模型。若保留 pull 作为设备状态同步，push 只用于实时事件并使用同一 reading identity，避免重复入库。

### 8.3 音量双事实源

- 音量同时存在 TOML runtime settings 和 SQLite live state。
- 启动优先 SQLite，更新又尝试写入两边。

建议：选择单一事实源；另一层只作为派生 snapshot。当前双写是非原子 bug 的根因。

### 8.4 Direct response 双字段

- Proto 同时保留 legacy `audio_path` 与新 `audio_variants`。
- Settings service 持续做双向兼容转换。

建议：定义明确兼容窗口与废弃版本，不再让新代码写 legacy 字段。

### 8.5 Frontend 认知契约校验重复

- `lib/cognition-inspector/view-model.ts` 与 `lib/personality-lab/observation-intent.ts` 分别维护 generation terminal 状态、failure code、ID 和 receipt 校验。

建议：抽取共享的 cognition contract validator，并用同一组恶意/边界 payload 测试。

### 8.6 文档重复与状态漂移

- affective/personality 相关 11 份在研文档合计约 7,264 行，包含计划、各阶段审查、整改方案、技术书和触发逻辑复盘。
- `docs/README.md` 同时暴露当前、历史、被取代和整改文档，读者很难快速判断唯一事实源。
- 根 README 说旧文档在 `docs/legacy/`，但该目录不存在。
- Server README 仍包含过时环境变量名称与旧结构描述。

建议：保留审计证据但建立三层文档：`current/` 唯一事实源、`mvp-reviews/` 验收记录、`archive/` 历史/被取代方案。

## 9. 仓库与交付风险

1. 当前工作区把安全设置、Embedded binding/storage、Frontend cognition/Lab、Server affective/initiative、迁移和文档混在同一批改动中，无法进行单一目的 review。
2. 新 SQL migration 仍是未跟踪文件；遗漏任何一个都会让代码与数据库契约不一致。
3. README 已引用未跟踪的 `start-server.sh`、`start-web.sh`、`start-embedded.sh`，交付时必须同批纳入或撤回文档引用。
4. 无 CI 意味着“某位开发者本机通过”不能稳定复制到合并分支。
5. 当前设备 gRPC 仍为明文；现有签名 token 不能替代传输机密性。生产网络仍需 mTLS、device audience 和 proof-of-possession 恢复流程：`docs/architecture/protocols.md:78`。

## 10. 推荐 MVP 顺序

在项目所有者确认前，以下仅为建议，不代表已批准开发。

### MVP-S0：安全初始化与流资源保护

范围：OOBE loopback + 一次性 token + 固定写入路径；owner bootstrap 绑定 OOBE；audio ingress 上限/timeout/重验；插件安装路径最小修复。  
验收：四个 P0 均有失败测试和修复后回归；局域网未授权请求无法写文件/抢注；恶意流不能无限增长。

### MVP-Q1：全项目质量门与工作区切分

范围：统一根级 check；Frontend/Embedded 接入默认测试与 lint；新增 CI；统一 pnpm 版本；清理 ignore；形成可审查 commits。  
验收：一条命令覆盖 Server、Proto、Transport、Embedded、Frontend；CI 与本地使用同一入口。

### MVP-R1：主动系统单轨化

范围：冻结 legacy Proactive 写路径；统一 status/feedback/inbox；迁移或只读保留旧数据；前端只保留一个正式入口。  
验收：同一用户只有一个主动会话事实源；不会双评估、双投递、双反馈。

### MVP-C1：真实 Context → Opportunity

范围：定义真实 sensor/context producers、机会形成规则、权限与隐私边界；接入现有 deterministic arbiter。  
验收：不通过 Personality Lab 注入，也能由真实、可追溯事件形成 Held Thought 和独立 Opportunity；错误/过期事件 fail closed。

### MVP-H1：设备协议与插件硬化

范围：mTLS/device audience；单流 playback 关联；settings 原子性；plugin sandbox；proto breaking-change 检查。  
验收：并发播放、token 轮转、失败写入、恶意插件和协议兼容均有自动测试与真机验证。

## 11. MVP 确认制度

从本报告确认后，每个 MVP 建议在 `docs/mvp-reviews/` 生成一份独立 Markdown，文件名为：

```text
YYYY-MM-DD-<mvp-id>-<short-name>.md
```

每份文档必须包含：

1. 目标、范围与明确非目标。
2. 接口、数据流、边界条件与安全假设。
3. 实际修改文件。
4. 自动测试、集成测试和人工验证结果。
5. 未解决风险与回滚方式。
6. 产品所有者验收清单。
7. `接受 / 有条件接受 / 退回整改` 签字区。

在产品所有者确认前，不把“技术实现完成”写成“MVP 已验收”。

## 12. 本次验证

### 12.1 标准 pnpm 入口：阻断

以下规定命令均已尝试：

```bash
pnpm test
pnpm run fmt:check
pnpm run lint
pnpm --filter alia-frontend test
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
pnpm run test:embedded
pnpm run lint:embedded
```

`pnpm test` 与 `pnpm run fmt:check` 均在项目脚本启动前失败，关键错误为：

```text
Refusing to run pnpm@10.28.1: its npm registry signature could not be verified
```

本机 `mise current pnpm` 为 `10.33.4`，但仓库 `packageManager` 字段会触发切换到 `10.28.1`。本次没有设置 `pmOnFail=ignore` 绕过安全校验。其余 pnpm 入口受同一版本解析阻断，不能作为已通过检查。

`build:web` 没有改用直接 Expo 命令绕过，因为该命令会改写 `packages/alia-frontend/dist/`；在工具链未确认前不应以跳过签名校验的方式生成交付物。

### 12.2 等价的直接验证

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo test -p alia-server -p alia-proto -p alia-transport --all-features` | 通过；所有非 ignored 测试通过，29 个 PostgreSQL 测试因 `requires PostgreSQL` 被忽略 |
| `cargo test -p alia-embedded` | 通过；112 项测试通过 |
| `node --test tests/*.test.cjs`（Frontend 目录） | 通过；70/70 |
| `./node_modules/.bin/tsc --noEmit`（Frontend 目录） | 通过 |
| `cargo build -p alia-proto` | 通过 |
| `cargo clippy -p alia-server -p alia-proto -p alia-transport --all-features` | 退出码 0；Server lib 165 条 warning，binary 1 条 warning |
| `cargo clippy -p alia-embedded` | 退出码 0；26 条 warning |

Clippy warning 主要集中在超大 `AppError`、函数参数过多、复杂类型和可简化控制流，与本报告识别出的模块膨胀一致。当前 lint 没有把 warning 升级为失败，因此“lint 退出码 0”不等于“无 lint 债务”。

### 12.3 未验证

- `pnpm run test:postgres`：未运行；需要可用 PostgreSQL，当前标准 pnpm 入口也被版本校验阻断。
- `pnpm --filter alia-frontend run build:web`：未完成；pnpm 在 Expo 启动前失败。
- OpenCV `vision-opencv` feature、Linux ALSA/BlueZ、真实 Raspberry Pi、摄像头、舵机、麦克风与扬声器：未验证。
- 真实 LLM/STT/TTS 服务、真实局域网攻击、恶意 zip 与恶意 gRPC 长流：未执行动态复现。

## 13. 请求项目所有者确认

请项目所有者确认以下基线：

- [ 接受] 接受“暂停扩功能，先修 P0”的优先级。
- [ 暂时不接受，因为目前这个项目只有我在用，且并没有公开，所以项目效果为首要，其他都可以暂时搁置] 接受下一项 MVP 为 `MVP-S0：安全初始化与流资源保护`。
- [ 接受] 接受旧 Proactive 进入冻结/迁移阶段，新 Initiative 成为唯一正式方向。
- [ 接受] 接受每个 MVP 使用独立 Markdown 进行验收，不以代码合并或自动测试通过代替产品签字。

确认结果：**接受 / 有条件接受 / 退回调整**
