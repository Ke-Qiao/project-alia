# Project Alia Phase 3A 退回整改方案

> 文档版本：0.3（2026-07-28）  
> 状态：已按产品批注实施并完成技术验证，待产品所有者手动验收  
> 适用范围：Phase 3A Observation-driven Web 主动关怀  
> 前置技术书：[Phase 3A MVP 技术书](affective-personality-loop-phase3a-mvp-technical-book.md)

## 1. 文档目的

本方案记录退回整改的目标、行为合同、实现边界、子代理分工、测试与验收标准，以及产品批注获批后的实施结果。产品所有者尚未完成最终手动验收，因此本文的“技术完成”不等于 Phase 3A MVP 已被产品签收。

本轮不推翻 Phase 3A 已经成立的核心链路：

```text
新 Observation
  -> DeepSeek semantic inference
  -> Cognition / Thought
  -> deterministic Arbiter
  -> 即时 Web Chat 投递或即时保持沉默
```

整改目标是让 Alia 在连续观察到相近情绪时表现得克制、连贯且可审计，而不是机械地重复同一句关怀。

## 2. 已确认的产品决定

### 2.1 DeepSeek 混合情绪不是缺陷

产品所有者已经明确确认：

- DeepSeek 对“什么都学不会了。”同时返回较高置信 frustration 与较低置信 sadness，是可以接受的语义结果；
- 2026-07-28 产品所有者重新运行 14 条回归，实际结果为 `14/14 PASS`；
- 此前一次 `13/14` 是模型输出波动，不再作为 Phase 3A 整改阻断项；
- 不得为了固定单标签而收紧 DeepSeek prompt、重复采样挑结果、添加关键词 fallback 或删除合理次级情绪。

本方案只建议校准验收器的“通过/提示”口径，不修改语义推断本身。

### 2.2 保持纯事件驱动

任何整改都必须满足：

- 只有新的 Observation 可以启动一次新判断；
- 时间只能在处理新 Observation 时充当负向抑制证据；
- 抑制窗口结束不能创建 Event、Candidate、Decision、receipt 或消息；
- 被抑制的 Observation 必须立即成为 terminal processed，不得进入 deferred、scheduled、queued 或等待补发状态；
- 五秒 reconcile 仍只能恢复已经提交的 pending Observation；
- Web polling、页面 reload、Server restart 都不能成为人格行为原因。

## 3. 退回原因与定级

| 项目 | 定级 | 整改结论 |
| --- | --- | --- |
| 不同 Observation 在短时间内写入相同主动关怀 | 阻断 | 必须增加跨 Observation 的近期关怀覆盖门，不能只轮换文案 |
| 抑制原因不能关联到先前 completed delivery | 阻断 | Decision 必须持久化匹配 receipt/event/message 的审计证据 |
| 历史 Thought `expressed_at` 被后续事件覆盖 | 阻断 | 改为首次真实表达时间只写一次，并修复可唯一关联的历史记录 |
| Observation 提交意图在 reload/remount 后丢失 | 加固项 | 明确“同一请求重试”与“新建 Observation”，避免无意轮换 key |
| Chat 无法直接标识主动消息来源 | 加固项 | 用精确 message/receipt ID 映射，不得按文案或时间猜测 |
| DeepSeek 低置信混合情绪 | 已接受、非阻断 | 记录产品决定，不修改推断逻辑 |
| 已存在的两条历史重复消息 | 保留 | 不删除、不改写 receipt，作为整改前审计证据 |

## 4. 根因

### 4.1 重复关怀

- 当前 `episode_id` 包含 event ID；不同 Observation 天然形成不同 episode。
- 现有 `duplicate_episode` 只检查完全相同 episode 的 completed receipt，无法识别两个独立但相近的 Observation。
- 生产 Observation 的 `InitiativeContext.repetition` 当前没有从 completed delivery 历史构建。
- 确定性表达器对同一 affect label、action 与 intensity 使用固定文案，因此相同 frustration Decision 会得到相同句子。

### 4.2 Thought 时间被覆盖

`persist_thoughts` 会重复遍历 runtime 中仍为 `Expressed` 的历史 Thought，并把 `expressed_at` 更新为当前事件处理时间。该字段因此表达成“最近一次持久化时间”，而不是“首次真实表达时间”。

### 4.3 前端提交意图不明确

- Personality Lab 的 idempotency key 只保存在组件 `useRef`；reload/remount 后丢失。
- 编辑文本会同时清除 key 与 receipt，用户不容易区分旧请求重试和新 Observation。
- 成功后仍显示同一个提交动作；只有 response 返回后才知道它是 replay。
- 401 retry 和同一组件内重试会复用原 body/key，因此它们不是本次重复消息的根因；整改前端的目的是让未来提交意图和证据更清楚。

## 5. 整改范围

### R1：验收口径校准

只调整 Personality Lab semantic regression reviewer 的判定展示：

- subject、speech act、polarity、authority、required label 与 explicitly excluded label 继续严格检查；
- 第三方、引用、否定、无情绪与普通任务仍必须保持沉默；
- required actionable label 和两条 proactive trigger 仍必须达到现有 `C >= 0.620`；
- 额外次级情绪若 `C < 0.620`、没有违反 exclude、没有改变 subject，也没有使本应沉默的场景开口，则显示 informational warning，不判 semantic fail；
- 明确混合情绪用例仍要求 `mixed=true`；其他用例的合理低置信 mixed 不作为阻断；
- 不修改 DeepSeek prompt、schema、Provider、阈值或 retry 策略。

### R2：近期主动关怀覆盖门

保留每条 Observation 的独立 event、Estimate、episode、Thought、Candidate 与 Decision，不合并 episode。

对原本会产生 spoken Decision 的新 Phase 3A Observation，在同一 per-user transaction 中执行：

1. 取得当前 dominant actionable affect 与拟选择 spoken action；
2. 生成确定性 expression 和 content fingerprint；
3. 查询同一用户、`affective_automatic`、Web channel 的最近 completed receipt，并关联其 source event、Decision 与 Thought；
4. 使用两条 source event 的服务端 `received_at` 计算年龄，不使用客户端时间，也不使用 reconcile 实际运行时间；
5. 在推荐的 120 分钟窗口内，若 care family 相同或 content fingerprint 相同，则立即 hard stop；
6. 没有匹配记录时，继续现有原子投递事务。

步骤 1–5 只产生内存中的 tentative evaluation 和只读历史证据，不得先持久化一条 selected Decision 再覆盖它。每个 source event 最终仍只写入一条 Candidate set 和一条 final Decision。

推荐行为：

```text
chosen_action = remain_silent
outcome = blocked
reason_code = hard_stop:recent_affective_care
delivery_attempted = false
delivery_status = not_attempted
delivery = null
```

新 event 仍必须 processed，保留完整语义与 Decision 审计；它的 Thought 不得标记为 expressed。

#### R2.1 推荐匹配口径

推荐把 sadness、anxiety、frustration、fatigue 等推断型负面支持统一归入：

```text
care_family = inferred_negative_affective_support
```

原因是 DeepSeek 可能在相近语义上合理地输出不同 dominant label；只按精确 label 判断会使节奏门被模型波动绕过。`same_content=true` 作为第二条兜底规则，覆盖通用低强度文案跨 label 重复。

产品所有者的限制条件：统一 `care_family` 只允许用于重复关怀 gate 和对应审计字段。当前 Observation 的具体 `UserAffectLabel` 必须原样保留给 Estimate、Thought、Decision、Inspector 与确定性 expression renderer；主动关怀提示或文案不得只使用泛化的 `negative`，也不得因此丢失 sadness/anxiety/frustration/fatigue 的差异。

#### R2.2 推荐时间口径

- 默认窗口：`120 分钟`；沿用总体设计已有“同类 inferred care 建议间隔至少一百二十分钟”的基线；
- 区间：`0 <= age < 120 分钟` 时抑制；
- 负年龄或时钟回拨：按 `age=0` 保守抑制；
- 恰好达到窗口后：只有新的 Observation 才能重新判断；旧 blocked event 永不补发；
- 第一版不实现 daily budget、普通主动总量、已读 ACK 或用户回应解除。

### R3：重复抑制审计

在向后兼容的 `InitiativeContext` / Decision `context_snapshot` 中增加：

```json
{
  "recent_affective_care": true,
  "repetition": 1.0,
  "repetition_basis": {
    "policy_version": "recent-affective-care-v1",
    "window_seconds": 7200,
    "care_family": "inferred_negative_affective_support",
    "matched_delivery_id": "...",
    "matched_source_event_seq": 2,
    "matched_decision_id": "...",
    "matched_thought_id": "...",
    "matched_message_id": "...",
    "prior_source_event_received_at": "...",
    "prior_completed_at": "...",
    "current_event_received_at": "...",
    "age_seconds": 44,
    "same_care_family": true,
    "same_content": true,
    "deferred_delivery": false
  }
}
```

要求：

- 新字段使用 `serde(default)`，旧 snapshot 与 pending event 必须继续可恢复；
- `age_seconds` 必须由 `prior_source_event_received_at` 与 `current_event_received_at` 复算；`prior_completed_at` 只证明 receipt 生命周期，不能替代 source event 时间；
- `repetition=1.0` 保留评分可见性，但真正禁止说话由显式 hard stop 保证；
- Inspector 必须明确显示：本次新 Observation 已被既有主动关怀覆盖、当前已经 terminal、窗口结束后不会补发；
- 关联查询或 snapshot 解析失败时 fail closed：当前 transaction 回滚、event 保持 pending，不产生半状态或消息。

### R4：Thought 首次表达时间

修复后的合同：

- 只有当前 transaction 真正完成 receipt 的 Thought 才能首次写 `expressed_at`；
- `expressed_at` 必须等于该 Thought 最早 completed receipt 的 `completed_at`；
- 已非空的 `expressed_at` 永久保留，后续 Observation、feedback、reconcile、restart 不得覆盖；
- suppressed / silent Thought 的 `expressed_at=null`；
- Cognition API 加法式返回 nullable `expressed_at`，Inspector 显示“首次表达时间”。

建议增加一条幂等 DML migration：

- 通过 `initiative_deliveries -> initiative_decisions.thought_id -> cognitive_thoughts` 唯一关联；
- 对每个 Thought 使用 `MIN(completed_at)` 修正已有错误值；
- 无 completed receipt 或无法唯一关联的历史记录不猜测、不修改；
- 不删除、合并或改写历史 Chat message/receipt。

该数据修复必须在实施前获得产品所有者明确批准。

### R5：Personality Lab Submission Intent

一次 intent 固定为：

```text
authenticated user
+ effective server
+ exact normalized text
+ client-generated idempotency key
```

状态机：

| 状态 | 允许动作 |
| --- | --- |
| `idle` | 显式“提交新的 Observation” |
| `submitting` | 同步 in-flight guard，禁止再次触发 |
| `processing` | 409 后只允许使用原 text/key 继续同一提交 |
| `resolved` | 检查同一请求，或显式“相同文本，新建 Observation” |
| `retryable_error` | 只用原 key 重试 |
| `conflict` | 不自动换 key；显式放弃后才能新建 |
| `draft_changed` | 保留旧 receipt，当前文本只能显式新建 |
| `recovered` | reload/remount 后只恢复显示，不自动 POST |

Web 使用作用域受限的 `sessionStorage` 保存当前 intent 与上一条 terminal intent；Native 第一版只使用模块内存。不得存 token、Authorization、DeepSeek key、prompt、原始 Provider payload 或无限历史。

页面动作明确拆成：

- `提交新的 Observation`
- `继续/检查同一提交`
- `相同文本，新建 Observation`

idempotency key 默认只显示 masked request reference，不显示完整值。

### R6：Web 关联体验

- Personality Lab receipt 同时显示“新 Observation / 同一请求重放”和“已投递 / 被抑制 / 保持沉默 / 处理中 / 不可信”；
- Cognition Inspector 用 event sequence 串起 Event -> Decision -> episode -> delivery -> message，并显示 repetition basis；
- `affective_automatic_opening` conversation event payload 加入既有 `message_id` 与 `delivery_id`；不新增 endpoint 或数据库列；
- Chat 只按 exact message ID 显示“Alia 主动关怀 · Observation #N”来源标识；缺失或不可信时不显示；
- 禁止通过相同文案或近似时间猜测消息来源；
- 现有严格 receipt trust matrix 保持不变。

## 6. 明确非目标

- 不增加 timer、cron、scheduled follow-up、延迟队列或到期回调；
- 不在窗口到期后重新执行旧 Candidate；
- 不修改、合并或复用现有 event/episode ID；
- 不增加 Embedding、向量库、语义聚类或第二次 LLM 判断；
- 不靠随机换文案掩盖连续 outreach；
- 不修改 DeepSeek prompt 来强迫单标签；
- 不增加关键词 fallback；
- 不实现 daily budget、普通主动总量、已读 ACK、用户回复解除或紧急升级旁路；
- 不删除现有两条重复消息或 receipt；
- 不合并 legacy `ProactiveService`；
- 不扩展 Embedded、TTS、Avatar、Tools、Skills 或 Memory；
- 不新增生产依赖；
- 不建设通用浏览器 Network Initiator 追踪系统。

## 7. 数据库、API 与兼容性

| 项目 | 计划 |
| --- | --- |
| Observation request | 不变，仍只接受 `text + idempotency_key` |
| Observation response | 主结构不变；Decision 加法式增加 `recent_affective_care`、`repetition` 与 nullable typed `repetition_basis`，不暴露整个自由 context |
| 数据库表/列 | 不新增 |
| 数据迁移 | 新增一条幂等 DML migration，只修可唯一关联的 `expressed_at` |
| Decision | 新增 `hard_stop:recent_affective_care`，context JSON 增加 repetition evidence |
| Thought API | 加法式增加 nullable `expressed_at` |
| Conversation event | payload 加入既有 `message_id`、`delivery_id` |
| Runtime/evaluator version | 建议升级为 `affective-observation-v2-semantic`，读取端同时识别历史 v1/v2 |
| 历史数据 | 保留所有 event、Decision、receipt 与 Chat message |

如果实施中发现必须新增数据库列、修改 Observation 请求体或增加生产依赖，应立即停止并重新向产品所有者确认，不得把它夹带进本整改。

## 8. 实际修改文件

### Server

- `packages/alia-server/src/initiative/types.rs`
- `packages/alia-server/src/initiative/arbiter.rs`
- `packages/alia-server/src/initiative/mod.rs`
- `packages/alia-server/src/initiative/simulation.rs`
- `packages/alia-server/src/affective_shadow/mod.rs`
- `packages/alia-server/src/api/cognition.rs`
- `packages/alia-server/src/openapi.rs`
- `packages/alia-server/tests/affective_shadow.rs`
- `packages/alia-server/migrations/m20260729_000001_repair_affective_thought_expressed_at.sql`

### Frontend

- `packages/alia-frontend/app/(app)/personality-lab.tsx`
- `packages/alia-frontend/app/(app)/cognition.tsx`
- `packages/alia-frontend/app/(app)/chat.tsx`
- `packages/alia-frontend/lib/api/hooks.ts`
- `packages/alia-frontend/lib/api/types.ts`
- `packages/alia-frontend/lib/cognition-inspector/view-model.ts`
- `packages/alia-frontend/lib/i18n/index.ts`
- `packages/alia-frontend/lib/personality-lab/observation-intent.ts`
- `packages/alia-frontend/lib/personality-lab/semantic-regressions.ts`
- `packages/alia-frontend/lib/chat/initiative-message.ts`
- `packages/alia-frontend/tests/*.test.cjs` 中与本整改相关的回归

### 文档

- 本整改方案
- `docs/affective-personality-loop-phase3a-mvp-technical-book.md`
- `.agents/project-manager-memory.md`

没有新增生产依赖、数据库列或 Observation 请求字段，也没有修改 Embedded、TTS、Avatar、Tools、Skills、Memory 或 legacy `ProactiveService`。

## 9. 子代理实施分工

产品所有者批准后，由主代理统一冻结接口并集成，子代理并行执行：

| 角色 | 工作包 | 禁止事项 |
| --- | --- | --- |
| Backend Core Agent | R2/R3、Arbiter reason、事务查询、并发与 PostgreSQL 测试 | 不改前端、不改 LLM prompt、不引入 scheduler |
| Thought Audit Agent | R4、幂等 DML migration、历史数据与 restart/replay 测试 | 不删除历史消息、不猜测无 receipt 记录 |
| Frontend Agent | R1/R5/R6、Intent 状态机、Inspector/Chat 映射、前端测试 | 不放宽 receipt trust、不保存 secret、不自动 POST |
| 主代理 | 接口冻结、交叉审查、冲突集成、完整测试、浏览器验收、技术书 | 不在用户审核前实施或签收 |

数据库 migration 与公开 API 加法字段必须由主代理先完成交叉审查，再允许各分支衔接。

## 10. 自动测试矩阵

### 10.1 语义验收器

- 低于 `C=0.620` 的合理次级情绪只提示，不导致 required label 用例失败；
- excluded label、subject、polarity、第三方、引用、否定与无情绪边界仍严格失败；
- Proactive trigger 继续要求 `2/2`；
- 无 lexical fallback、重复抽样或强制单标签。

### 10.2 Arbiter 与数据库

1. 第一条强负面 Observation：一个 completed receipt/message。
2. 同 key replay：复用原 event/receipt，业务计数不变。
3. 窗口内不同 text/key：新 event/episode/Thought/Decision，但 `hard_stop:recent_affective_care`，receipt/message 增量为 0。
4. 窗口内 dominant label 波动：不能绕过统一 care family。
5. 相同 content fingerprint、不同 label：仍命中。
6. 恰好 119:59 抑制，120:00 只有新 Observation 才可重新判断。
7. 系统时钟回拨：保守抑制。
8. 两条并发 Observation：现有 per-user stream lock 下最多一个 completed receipt。
9. 第一条 delivery 回滚或未 completed：不能错误抑制第二条。
10. 抑制查询故障：transaction 回滚、event pending；恢复后仍按 source received time 判断。
11. blocked event 经 polling/reconcile/restart 和窗口到期后永不复活。
12. 普通 Chat 继续 `hard_stop:episode_already_addressed`。
13. 无情绪、否定、第三方输入仍使用自身准确 reason，不伪装成 repetition stop。

### 10.3 Thought 时间

- 首次 `expressed_at == receipt.completed_at`；
- 后续 event、feedback、reconcile、reload、restart 后逐位不变；
- suppressed Thought 保持 null；
- DML migration 可重复运行且结果不变；
- 无 receipt 的历史 Thought 不被修改。

### 10.4 Frontend

- 首次提交只生成一个 key；快速双击只有一个网络调用；
- 401、409 与 retryable error 保留原 body/key；
- reload/remount 恢复 intent，但不自动 POST；
- 修改文本保留旧 receipt，新文本必须显式新建；
- 相同文本只有显式“新建 Observation”才轮换 key；
- suppressed response 无 Chat 链接，并显示 matched prior delivery 与“不补发”；
- Inspector/Chat 只信任 exact ID 关联；不可信响应 fail closed；
- storage 损坏、账号或 Server scope 变化时安全丢弃；
- UI 不显示 secret 或完整 idempotency key。

## 11. 必跑检查

实施完成后必须运行：

```bash
pnpm test
pnpm run test:postgres
pnpm run fmt:check
pnpm run lint
pnpm --filter alia-frontend test
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
git diff --check
```

任何 ignored PostgreSQL 测试都不能被当作通过；必须使用隔离测试数据库实际运行。

## 12. Web 手动验收

1. 首条隐含负面 Observation 正常产生主动消息与 completed receipt。
2. 同 key 再检查，显示 replay，event/message 不增加。
3. 窗口内输入另一条不同文本但相近情绪的新 Observation：
   - 新 event/Decision 可见；
   - reason=`hard_stop:recent_affective_care`；
   - UI 指向第一条 completed receipt；
   - Chat 不增加消息。
4. 导航到 Settings 后返回，intent/receipt 仍在；页面不得自动 POST。
5. reload 后只恢复 intent；显式继续时复用原 key。
6. 修改文本时旧 receipt 仍可审查，新文本只能显式创建新 Observation。
7. Inspector 可从 Event 定位 Decision，显示 matched prior delivery 和“不补发”。
8. Chat 主动消息只按 exact message ID 显示来源标记。
9. 普通 Chat 的情感求助只有正常 assistant 回复，没有第二条主动关怀。
10. pending=0 后等待多个 polling/reconcile 周期，业务计数保持不变。
11. 浏览器回归记录产品所有者最新 `14/14 PASS`；合理低置信 mixed 不再被误报为阻断。

120 分钟边界由固定时钟单元/PostgreSQL 测试验证，不要求产品所有者真实等待两小时。

## 13. Go / No-Go

### Go

- 窗口内重复关怀成为可审计的 terminal hard stop；
- 没有 deferred 或到期补发路径；
- 并发、重试与 restart 后最多一个 completed receipt/message；
- Inspector 可追溯 prior delivery、策略版本和“不补发”；
- Thought 首次表达时间稳定，批准的历史修复已完成；
- Submission Intent 不会因 reload/remount 静默轮换 key；
- 用户的 mixed 情绪产品决定已写入 reviewer 与技术书；
- 完整自动闭环与浏览器验收通过。

### No-Go

- blocked event 保持 pending、queued 或 scheduled；
- 窗口结束自行创建 Candidate、Decision 或消息；
- reconcile 运行时间改变旧 event 的投递资格；
- 只换文案但仍连续主动 outreach；
- 抑制无法关联到 prior completed receipt；
- `expressed_at` 仍会被后续处理覆盖；
- 为固定 14/14 引入关键词 fallback、重复抽样或强制单标签；
- 通过删除历史消息来伪造修复结果。

## 14. 产品所有者批准记录

2026-07-28，产品所有者在确认项中逐项批注并要求按批注实施：

- [x] 采用推荐的 120 分钟近期关怀覆盖窗口；
- [x] sadness/anxiety/frustration/fatigue 统一视为同一 inferred negative care family，但统一分类只用于 gate；实际主动关怀不得只使用 `negative` 作为提示或文案依据，必须保留具体情绪；
- [x] 窗口内命中后立即 `blocked + not_attempted`，不改成换文案继续发送；
- [x] 允许新增幂等 DML migration 修正可唯一关联的历史 `expressed_at`；
- [x] 允许 Cognition Thought response 加法式增加 `expressed_at`；
- [x] 允许 Web 使用 sessionStorage 保存无 secret 的当前/上一条 Observation intent；
- [x] 同意低于行动阈值、未违反 exclude 的次级 mixed 只提示、不判 fail；
- [x] 同意本方案的非目标与文件范围。

批准只授权本方案列明的整改，不代表 Phase 3A MVP 已通过产品验收。实现、自动闭环、数据库验证和主代理 Web 技术验收已经完成；最终证据与手动检查表见 [Phase 3A MVP 技术书](affective-personality-loop-phase3a-mvp-technical-book.md)。仍须等待产品所有者最终签字。

## 15. 整改完成记录

2026-07-28，主代理与子代理按第 9 节分工完成实现、交叉审查和真实 Web 技术验收：

- 120 分钟 gate 是处理新 Observation 时执行的事务内负向门，不存在 timer、deferred、scheduled 或窗口到期补发路径；
- 窗口内匹配会形成唯一 final Decision：`remain_silent / blocked / hard_stop:recent_affective_care / not_attempted`；
- `repetition_basis` 可精确关联先前 completed delivery、source event、Decision、Thought 与 message，并记录 source-event 年龄、窗口、匹配依据及 `deferred_delivery=false`；
- 统一 `inferred_negative_affective_support` 只出现在 cadence gate 与审计字段；实际 sadness 等具体标签在本次 Estimate、Thought、Decision、Inspector 和 renderer 中保留；
- 历史 `expressed_at` 已由幂等 DML 按最早 completed receipt 修复；新写入只记录首次真实表达，suppressed Thought 保持 null；
- Web intent 在当前用户与 effective server 范围内保存当前及上一条 terminal intent，reload 只恢复显示、不自动 POST，且只展示 masked key；
- Inspector 和 Chat 使用精确 ID 关联；真实数据暴露出的长确定性 ID 上限和 Decision 列表/详情信任状态矛盾均已修复并加入回归；
- 产品所有者的 DeepSeek `14/14 PASS` 与“合理低置信 mixed 可接受”结论保持不变，没有修改 prompt、阈值、Provider 或添加关键词 fallback。

主代理的合成验收数据保留为审计记录，没有删除或改写历史 message/receipt。完整自动测试结果、浏览器证据、已知限制和产品签字区统一维护在技术书第 16–22 节。
