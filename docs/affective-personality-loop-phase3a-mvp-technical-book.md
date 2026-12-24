# Project Alia 情感人格循环 Phase 3A MVP 技术书

> **状态：实现完成 / 待产品手动验收**
>
> 技术书版本：1.4（2026-07-28）
>
> 本文描述已经冻结的 Phase 3A 代码契约、自动验证证据与产品所有者手动验收步骤。自动检查通过不等于产品验收通过；只有完成第 18 节并在第 22 节签字，才能把本 MVP 标记为已验收。

## 1. MVP 结论

Phase 3A 实现的是：

> **由一条新 Observation 事件驱动的自主语义判断，以及确定性 Web Inbox 投递。**

当前唯一 Observation ingress 是 Personality Lab 中的认证验收入口。操作者提交的是一条待观察的用户原话，不是预先批准的回复。服务端收到新事件后，由 DeepSeek 语义推断、Cognition、Thought 与确定性 Arbiter 自主决定 Alia 是否开口；只有 selected spoken Decision 才会原子写入 Web Chat。

因果链固定为：

```text
Personality Lab acceptance injector
  -> POST /api/v1/cognition/observations
  -> durable CognitiveEvent
  -> DeepSeek semantic inference
  -> Cognition / Appraisal / Affect / Drive
  -> grounded Thought
  -> Candidate set
  -> deterministic Arbiter
  -> completed Web Inbox receipt
     或 not_attempted / silence / hard stop
```

Alia 不需要请求“是否允许她判断或安慰”。但是本 MVP 也不会把实验室输入伪装成真实传感器或自然用户行为：所有验收入口记录都明确保留 `operator_simulation` provenance。

## 2. 产品基线

### 2.1 必须成立

- 一次主动判断只能由一条新提交并持久化的 Observation 事件启动。
- LLM 负责解释语义证据；LLM 不负责最终决定是否开口。
- Arbiter 继续使用已审查的 C/U 阈值、来源边界与硬停止。
- selected spoken Decision 使用已经审查的确定性表达，不再调用第二次 LLM 改写。
- 成功必须有数据库 `completed` receipt；前端状态或 WebSocket 不能替代 receipt。
- 普通 Chat 用户轮次已经得到正式 assistant 回复，必须保持 shadow，不得追加第二条自动关怀。
- 同一 event、Decision、episode 和 delivery 在重试与恢复后最多产生一条用户可见消息。
- 时间只用于证据/Thought 有效期、quiet-hours 判断、lease 与故障恢复；时间经过不能成为 Phase 3A Observation、Candidate 或主动消息的独立业务原因。已经提交的 pending Observation 可由周期恢复器继续完成。

### 2.2 明确禁止

以下行为均会直接导致本 MVP 验收失败：

```text
固定时刻 -> 创建关怀 Candidate
Thought TTL 到期 -> 自动重新判断或补发
quiet hours 结束 -> 发送之前未投递的 Decision
五秒 reconcile -> 在没有已提交 pending Observation 时凭空创建人格行为
五秒 Web refresh -> 调用写接口或产生新消息
普通 Chat 情感句 -> 正常回复后再追加一条关怀
DeepSeek 失败 -> 回退关键词判断后自动开口
没有 completed receipt -> UI 标记为已投递
```

## 3. 目标与非目标

### 3.1 已实现目标

- 在 Personality Lab 提供“让 Alia 根据这条观察自主判断”的运行时验收入口。
- 入口只接受文本与幂等键，其余身份、时间、来源和 provenance 由服务端控制。
- 复用 durable semantic inference、Cognition runtime、Thought、Candidate 和 Arbiter。
- 将 eligible spoken Decision 原子写入每用户固定的 `Alia 主动陪伴` 会话。
- 新增应用层只插入、completed-only 的 `initiative_deliveries` receipt 表；数据库用 CHECK/UNIQUE/FK 强制完成态与身份一致，但本 MVP 未额外安装禁止 UPDATE/DELETE 的 trigger 或权限策略。
- 在 Personality Lab 和 Cognition Inspector 展示运行模式、Decision、投递状态与 Chat 链接。
- Chat 会话列表与消息、Cognition state/events/thoughts/decisions 每五秒只读刷新。
- 保留 Lab simulate、Lab manual start-chat、普通 Chat shadow 与 Phase 3A automatic 三条不同路径。

### 3.2 本 MVP 不包含

- 真实 Camera、麦克风、Presence、传感器或其他生产 Observation Provider。
- 把 Lab 的结构化视觉/音频模拟接入自动投递；它们仍只用于 preview。
- 普通 Chat 后续定时关怀或延迟 follow-up。
- daily budget、min gap、`not_now` cooldown、outstanding/unread 限额等新增频控。
- 旧 `ProactiveService` 通用主动消息与本链路的状态合并。
- WebSocket 主动投递通知或 ACK。
- Embedded、TTS、Physical expression、Web Avatar 或硬件动作。
- Tools、Memory write、Reminder 或 Reflection。
- 多用户、跨设备或跨时区产品能力。

## 4. 唯一 Observation ingress

### 4.1 API

认证接口：

```http
POST /api/v1/cognition/observations
Authorization: Bearer <access-token>
Content-Type: application/json
```

请求体只允许：

```json
{
  "text": "什么都学不会了。",
  "idempotency_key": "phase3a-review-001"
}
```

约束：

- `text` trim 后不能为空，最多 4,000 个字符；
- `idempotency_key` trim 后不能为空，最多 200 个字符；
- JSON 使用 `deny_unknown_fields`；调用方不能提供 user、actor、origin、provider、confidence、label、时间或 sensor provenance；
- canonical user ID 来自已认证的 admin 会话；
- `occurred_at` 与 `received_at` 由服务端赋值；
- 相同用户、相同 key、相同 text 返回原事件；
- 相同用户、相同 key、不同 text 明确返回 validation conflict，不覆盖旧事件；
- 服务端时间变化不改变相同 key/text 的幂等复用。

### 4.2 固定 provenance

持久事件使用以下冻结值：

| 字段 | 值 | 说明 |
| --- | --- | --- |
| `kind` | `dialogue.user_text` | 复用文本语义管线 |
| `actor` | `user` | 语义 subject 合同需要当前用户原话 |
| `origin` | `user_input` | 复用现有文本证据权威与 semantic reducer |
| `source_id` | `personality_lab_web` | 明确不是正式 Chat pipeline |
| `channel_id` | `web` | 本 MVP 唯一投递媒介 |
| `session_id` | `null` | 不是既有会话轮次 |
| `turn_id` | `null` | 不是既有会话轮次 |
| payload provenance | `operator_simulation` | 不冒充真实观察 |
| payload trigger | `affective_automatic` | Decision 通过后无需二次授权 |
| semantic context refs | `[]` | 验收 Observation 不读取普通 Chat 历史 |

`actor=user` 和 `origin=user_input` 仅用于复用受约束的当前用户文本语义管线。数据库与服务端审计必须同时核对 `source_id=personality_lab_web` 与 `observation_provenance=operator_simulation`；当前脱敏 Event API 不暴露 `source_id`，Web 只显示由认证 Observation API 固定返回的 top-level provenance/trigger。任何页面或审计报告都不得称其为真实 Camera、音频或自然 Chat 输入。

### 4.3 API 响应

`CognitionObservationResponse` 精确包含：

```text
event_sequence
reused
observation_provenance
delivery_trigger
delivery_status
event
decision?
delivery?
```

其中：

- `observation_provenance = operator_simulation`；
- `delivery_trigger = affective_automatic`；
- `event` 是脱敏审计视图，不返回 payload 或原始 text；
- `decision` 只有处理成功后存在；
- `delivery` 只有 completed receipt 存在时返回；
- 相同幂等请求返回同一 `event_sequence` 与同一 delivery ID，并令 `reused=true`。
- 只有目标 event 已达到 `processing_status=processed` 且 Decision 存在时才返回 HTTP 200；
- 若同一用户更早的语义工作仍持有有效 reservation，目标 event 保持 pending，接口返回 HTTP 409、`error.code=PROCESSING`，并要求用同一 `idempotency_key` 安全重试；该重试复用原 event，不把“尚未判断”伪装成 `not_attempted`。

## 5. 四条必须分开的 Web 路径

| 路径 | 输入 | Cognition 持久化 | 是否写 Chat | 判定方式 |
| --- | --- | --- | --- | --- |
| Lab simulate | 操作者预设/情景 | 否 | 否 | mock preview |
| Lab manual start-chat | 已审查 preview | 否 | 操作者点击后写入 | `automatic_trigger=false` |
| Phase 3A acceptance injector | 当前文本原话 | 是 | Arbiter selected spoken 后自动写入 | `affective_automatic` + `operator_simulation` |
| 普通 Chat pipeline | 正式用户轮次 | 是 | 只有正式 assistant 回复 | shadow + `episode_already_addressed` |

点击“让 Alia 根据这条观察自主判断”只是在验收环境中创建 Observation。该按钮不选择回复、不绕过 Arbiter，也不保证 Alia 会开口。Lab 下面原有的“开始正式对话”仍是独立 manual 路径。

## 6. 纯事件驱动与五秒周期

### 6.1 时间可以做什么

- `occurred_at` / `received_at`：确定事件顺序与新鲜度；
- Estimate / Thought TTL：阻止过期证据参与行动；
- quiet hours 与五分钟 awake evidence：由现有 Arbiter 判断 spoken action 是否适合；
- 30 秒 Candidate lease：支持并发和进程恢复；
- 5 秒 server reconcile：只查找数据库中已经存在的 pending event，并可继续完成该事件此前中断的下游 transaction；
- 5 秒 Web refresh：只读取 state、events、thoughts、decisions、conversation 和 messages。

### 6.2 时间不能做什么

- reconcile 不调用 Observation 写接口，也不能在没有 pending event 时创建 Candidate、Decision、Delivery 或 Chat message；
- 如果 Observation 已经提交为 pending，reconcile 可能在某个周期完成它的 Candidate、Decision 与 delivery；这些写入的唯一业务原因仍是该 Observation，周期只承担故障恢复，不是触发条件；
- Web refresh 不调用 Observation 写接口；
- lease 过期只能接管已有 event，不能创建 event；
- TTL 或 quiet-hours 边界经过后，不会复活旧 Thought 或 Decision；
- 没有已经提交且仍为 pending 的 Phase 3A `cognitive_events` 行，就不会新增 Candidate、Decision、Delivery 或 Chat message；下游写入必须能追溯到既有 Observation。

EventBus 仍只是低延迟唤醒；数据库是事件、Decision 与 receipt 的事实源。Phase 3A 没有新增 scheduler、cron、`eligible_at` 或 follow-up timer。

## 7. 语义、Cognition 与 Arbiter

### 7.1 语义而非关键词

Observation text 使用与 Phase 2 相同的 `cognition-v2-semantic` durable inference：

- DeepSeek 接收当前原话；acceptance injector 不附带普通 Chat context；
- 服务端校验 subject、speech act、polarity、authority、probability、uncertainty 和 evidence span；
- 只有 `current_user + affirmed + explicit_self_report|implicit_inference` 能成为可行动 claim；
- `C = min(raw_probability, source_cap, 1 - uncertainty)`；
- timeout、provider unavailable、invalid JSON 或 schema invalid 都沉默；
- 最多按既有策略尝试两次，仍失败时禁止 lexical fallback。

需要保留的语义边界：

| 输入 | 预期 |
| --- | --- |
| `什么都学不会了。` | 能以语义理解为 current-user implicit frustration，不要求出现情绪词 |
| `我没有难过，只是有点累` | sadness 是 negated；只有 affirmed fatigue 可行动 |
| `我妹妹最近很低落` | third-party claim，不归到 current user |
| `帮我设个闹钟` | no actionable affect，保持沉默 |

### 7.2 Thought

- 只有 estimate 与 care drive 达到现有条件才生成 Thought；
- Thought 是最多 80 字的语义摘要，不是隐藏思维链；
- inferred Thought 保留“可能、好像”等不确定性；
- Thought 默认最长 10 分钟，且不能晚于来源 Estimate；
- source event、estimate、episode、fact status 和状态可追溯；
- completed delivery 后，对应 Thought 在同一事务中标记为 expressed。

### 7.3 阈值

Phase 3A 没有修改 Arbiter 阈值：

| 条件 | Decision |
| --- | --- |
| `C < 0.40` | observe |
| `0.40 <= C < 0.62` | nonverbal 或 silence |
| `C >= 0.62` 但来源不足 | nonverbal 或 silence |
| 用户不可达 | nonverbal 或 silence |
| `C >= 0.62` 且 `U >= 0.58` | 可选择 `comfort_statement` |
| `C >= 0.78`、需要澄清且 `U >= 0.68` | 可选择最多一个 `gentle_question` |
| quiet hours | 只有高置信、五分钟内 awake evidence、用户可达且 U 达标时，才可能选择低强度 spoken action |

`comfort_statement` 和 `gentle_question` 都是本 MVP 可持久化的 spoken action；其他 action 不产生 Web receipt。

### 7.4 硬停止顺序

1. explicit boundary；
2. master mute；
3. active real turn；
4. invalid、ungrounded、episode mismatch 或 expired evidence/Thought；
5. duplicate episode；
6. episode already addressed；
7. channel unavailable；
8. hardware unsafe；
9. NaN、无限值或越界 numeric input。

执行器不重新计算另一套阈值。只有 `record.outcome=selected`、action is spoken、deterministic utterance 非空且 provenance 是冻结的 acceptance Observation 时，才进入原子 Web delivery。

### 7.5 U 的解释

```text
positive =
  0.24 * motive_strength
  + 0.22 * hypothesis_confidence
  + 0.14 * care_drive
  + 0.12 * urgency
  + 0.10 * novelty
  + 0.10 * social_opening
  + 0.08 * relationship_fit

penalty =
  0.28 * interruption_risk
  + 0.20 * repetition
  + 0.18 * recent_correction
  + 0.14 * interaction_load
  + 0.10 * evidence_conflict
  + 0.10 * modality_cost

U = clamp(positive - penalty, 0, 1)
```

## 8. 普通 Chat 不双回复

正式 Chat pipeline 在 assistant 回复完成后才 enqueue 对应 cognition event。该事件仍可接受语义推断和形成审计记录，但 context 固定：

```text
episode_already_addressed = true
```

Arbiter 因此返回：

```text
reason_code = hard_stop:episode_already_addressed
runtime_mode = shadow
delivery_attempted = false
delivery_status = shadow_not_delivered
```

普通 Chat event 的 `source_id=conversation_pipeline`，不会进入 Phase 3A acceptance delivery executor。实现没有通过伪造 `active_real_turn=true` 来掩盖问题，而是明确表达“本轮已回应”的 episode 事实。

## 9. 确定性表达

spoken Decision 复用 `render_deterministic_expression`：

- 不再调用第二次 LLM；
- Decision 与 Chat 内容一一对应；
- 重试不会重新生成不同文案；
- 表达保留概率与不确定性，不把推断说成事实；
- `comfort_statement` 不强迫用户回答；
- `gentle_question` 最多一个问题；
- conversation event 同时记录 expression、`tts=false`、`tools=false`、`memory_write=false`。

典型风格：

```text
我可能猜错了，不过你现在好像有点难受。我在。
这件事听起来挺让人憋闷的。我陪你缓一缓。
```

## 10. 数据库契约

### 10.1 Migration

新增 migration：

```text
packages/alia-server/migrations/m20260727_000001_create_initiative_deliveries.sql
```

它不会修改已执行的 Phase 2 migration 文件，而是：

- 移除 Phase 2 的固定 no-delivery CHECK；
- 新增 `initiative_decisions_delivery_state_check`；
- 允许三种 Decision delivery 组合：

```text
false + shadow_not_delivered
false + not_attempted
true  + web_chat_persisted
```

### 10.2 `initiative_deliveries`

该表只保存已经成功完成的强 receipt；不存在 pending、reserved、suppressed 或 failed receipt 行。

| 字段 | 冻结语义 |
| --- | --- |
| `delivery_id` | deterministic UUID primary key |
| `user_id` | canonical authenticated user |
| `source_event_seq` | 对应 CognitiveEvent |
| `decision_id` | 对应 Initiative Decision |
| `episode_id` | episode exactly-once |
| `action` | `comfort_statement` 或 `gentle_question` |
| `delivery_kind` | 固定 `affective_automatic` |
| `observation_provenance` | 固定 `operator_simulation` |
| `channel` | 固定 `web` |
| `status` | 固定 `completed` |
| `conversation_id` | 固定主动会话 |
| `message_id` | 持久 assistant message |
| `conversation_event_id` | `affective_automatic_opening` trace |
| `turn_id` | deterministic initiative turn |
| `content_fingerprint` | 64 字符 SHA-256 |
| `accepted_at` / `completed_at` | receipt 生命周期，completed 不早于 accepted |
| `created_at` | 数据库创建时间 |

唯一约束：

```text
(user_id, source_event_seq)
(user_id, decision_id)
(user_id, episode_id, channel)
(conversation_id, message_id)
(conversation_id, conversation_event_id)
```

这五组约束分别保护 event、Decision、episode、message 和 trace 的 exactly-once。

### 10.3 不接入频控状态

Phase 3A 不读写旧 `proactive_user_state` 的 daily budget、min gap、cooldown、unread 或 less-often，也没有新增 affective frequency state。未来如需频控，必须单独设计和验收，并继续遵守“时间不能成为 Phase 3A 行为的独立业务原因”。

## 11. 原子性、幂等与恢复

### 11.1 单一投递事务

一次成功处理在同一个 PostgreSQL transaction 中完成：

1. Candidate 与 Decision；
2. 创建或复用每用户固定 `Alia 主动陪伴` conversation；
3. 唯一 assistant message；
4. `affective_automatic_opening` conversation event；
5. completed `initiative_deliveries` receipt；
6. Decision 更新为 `true + web_chat_persisted`；
7. 对应 Thought 标记为 expressed；
8. cognitive event processed、runtime state 与 durable cursor 前进；
9. commit。

任一步失败，上述可见结果整体回滚。语义推断的 durable terminal evidence 保留，source event 仍为 pending；故障解除后可用同一 event 恢复处理。

### 11.2 确定性身份

- Phase 3A conversation UUID 由 user ID 确定，因此本链路对每用户只使用一个固定会话；
- message、conversation event、turn 和 receipt UUID 由 user、event sequence 与 decision ID 确定；
- 同 key/text 重试返回原 event 和 receipt；
- completed 结果被 reconcile 再次看到时只复用，不新增 message；
- 同一事件身份重试时复用原 event/episode/receipt；若恢复路径再次看到该 episode，Arbiter 使用 duplicate episode hard stop。

### 11.3 故障边界

| 故障时刻 | 恢复结果 |
| --- | --- |
| Observation commit 后、worker 处理前 | source event 保持 pending，reconcile 处理已有事件 |
| receipt insert 失败 | Candidate、Decision、Chat、receipt、state/cursor 全部回滚 |
| transaction commit 后、页面 refresh 前 | 数据库已有强 receipt；页面下次读取即可看到 |
| EventBus 丢失/lagged | 五秒 reconcile 从 DB 找到已有 pending event |
| 进程空闲重启 | 没有 pending Observation 就不会创建人格行为 |

WebSocket 没有参与 Phase 3A 投递；因此不存在“无 WS ACK 导致重复发送”的路径。

## 12. API 与状态

### 12.1 写接口

| 接口 | 副作用 |
| --- | --- |
| `POST /api/v1/cognition/observations` | 创建或复用 acceptance Observation；正常路径同步处理到 Decision/receipt，若排在有效 live reservation 后则返回 409 `PROCESSING` 并要求同 key 重试 |
| `POST /api/v1/affective-lab/simulate` | 只预览，不持久化 Cognition/Delivery |
| `POST /api/v1/affective-lab/start-chat` | manual assistant-first Chat，`automatic_trigger=false` |
| `POST /api/v1/initiative/feedback` | 现有精确 `wrong_inference` feedback |

### 12.2 只读审查接口

| 接口 | 用途 |
| --- | --- |
| `GET /api/v1/cognition/state` | runtime mode、自动投递能力与最新 Cognition state |
| `GET /api/v1/cognition/events` | 脱敏 event 与 semantic inference |
| `GET /api/v1/cognition/thoughts` | Thought、source、status 与 TTL |
| `GET /api/v1/initiative/decisions` | Decision 列表，批量关联 receipt |
| `GET /api/v1/initiative/decisions/{id}` | 完整 Decision、表达、版本与 receipt |
| 既有 conversation/messages API | Chat 会话和持久消息 |

没有单独的 deliveries list endpoint；receipt 嵌入 Observation response 和 Decision view。

### 12.3 状态组合

| 场景 | runtime mode | attempted | delivery status | receipt |
| --- | --- | --- | --- | --- |
| Cognition 全局运行边界 | `active_observation_driven` | 不适用 | `web_inbox_enabled` | 不适用 |
| acceptance Decision 未选择 spoken | `active_observation_driven` | `false` | `not_attempted` | `null` |
| acceptance Decision 已成功写 Chat | `active_observation_driven` | `true` | `web_chat_persisted` | `completed` |
| 普通 Chat Decision | `shadow` | `false` | `shadow_not_delivered` | `null` |

当前数据库不存在 failed receipt。事务失败时 source event 保持 pending，并且不会留下 Decision/Chat/receipt 半状态；因此 UI 只能在 completed receipt 存在时显示可打开的 Chat 链接。

## 13. Web 体验

### 13.1 Personality Lab

在用户原话场景中显示独立卡片：

- `运行时事件入口`；
- `观察来源：operator_simulation`；
- `投递触发：affective_automatic`；
- 按钮 `让 Alia 根据这条观察自主判断`；
- 回执显示 event sequence、provenance、trigger、Decision、conversation ID、message ID；
- 只有 Event 已 processed、Event/Decision/receipt 序号与身份全部一致、Decision 为 active selected spoken 且 attempted、receipt 为合法 completed automatic Web receipt 时显示“打开已投递会话”；
- 页面不会自动跳转，是否打开由产品所有者决定；
- 结构化视觉与音频预设不显示运行时提交入口，只用于 preview。

### 13.2 Cognition Inspector

- 全局边界显示 `active_observation_driven` 与 `web_inbox_enabled`；
- event、Thought、Decision 每五秒只读刷新；
- Decision detail 分开显示 action、reason、U、表达预览与投递状态；
- completed receipt 提供到 Chat 的链接；
- shadow、not_attempted 与 web_chat_persisted 使用不同可信组合；
- Inspector 页面本身没有任何创建触发的动作。

### 13.3 Chat

- conversation list 与当前 messages 每五秒读取一次；
- 自动会话名称固定为 `Alia 主动陪伴`；
- 自动 message role 固定为 `assistant`；
- 后台消息不会强制把用户从当前页面切走；
- refresh、reload、重新登录或 Server restart 后仍读取同一条持久消息；
- 五秒 refresh 只读，不触发语义推断或投递。

## 14. Receipt 审计

成功投递必须同时满足：

```text
Decision.delivery_attempted = true
Decision.delivery_status = web_chat_persisted
Delivery.status = completed
Delivery.delivery_kind = affective_automatic
Delivery.observation_provenance = operator_simulation
Delivery.channel = web
chat_messages.id = Delivery.message_id
conversation_events.id = Delivery.conversation_event_id
```

conversation event 还必须包含：

```text
event_type = affective_automatic_opening
actor = initiative
automatic_trigger = true
turn_origin = initiative
cognitive_origin = initiative_assistant
tts = false
tools = false
memory_write = false
```

`delivery_attempted=true` 单独不能作为成功证据。反过来，没有 completed receipt 时，页面不得显示“已投递”或 Chat 链接。

Web 的强信任矩阵还会交叉核对：

```text
outer event_sequence
  = event.sequence
  = receipt.source_event_sequence

decision.id     = receipt.decision_id
decision.action = receipt.action
decision.runtime_mode = active_observation_driven
decision.outcome = selected
decision.delivery_attempted = true
decision.delivery_status = web_chat_persisted
event.processing_status = processed
```

receipt 的 delivery/conversation/message/conversation-event/turn UUID、episode ID 与 accepted/completed 时间也必须完整合法，且 `completed_at >= accepted_at`。任何缺失或矛盾组合都显示为 untrusted，不展示 receipt ID 或 Chat 链接。`shadow` 与 `not_attempted` 只有在 `delivery=null` 时才是可信状态。

## 15. 隐私与来源安全

- API 根据 access token 取得 canonical admin user；调用方不能指定其他 user ID。
- request 不能伪造 actor、origin、provider、sensor、confidence、label 或 occurred-at。
- event list API 不返回原始 payload 或 text。
- 原始 Observation、语义结果、Thought/Decision snapshot 与 Chat message 仍会按现有 PostgreSQL 策略持久化。
- DeepSeek key 只来自进程环境或既有 secret 配置，不能进入代码、migration、fixture、技术书或截图。
- 普通日志不应输出完整原话、完整模型响应、token 或 API key。
- 本功能是单机单用户产品能力，不宣称数据库静态加密、多租户隔离或跨设备隐私保证。
- 本功能不是心理诊断或危机救援系统，不能把概率推断包装成医疗结论。

## 16. 已知限制

- 当前自动链路只接受 Personality Lab 的 operator-simulated user utterance；真实传感器/Provider 尚未接入。
- 结构化 ObservationBundle、视觉和音频只在 simulate preview 中可审查，不会自动投递。
- DeepSeek 仍可能误判；C 是概率而不是事实。
- 普通 Chat 不双回复，所以其中形成的情感 Thought 只保留 shadow 审计。
- 已实现仅针对 inferred negative affective care 的 120 分钟 recent-care 覆盖门；仍没有 daily budget、通用主动消息配额、已读 ACK、用户回复解除或 outstanding 限额，这些能力如需加入应另立 MVP。
- 新的 idempotency key 会形成新的 event 与 episode；当前没有跨 Observation 的语义 episode 聚合。语义相近但 key 不同的输入仍各自留下独立审计链，但窗口内原本会开口的负面关怀会由 recent-care gate 终止。
- 没有延时 follow-up；长时间没有新 Observation 时不会仅因时间经过主动关怀。
- 旧 `ProactiveService` 尚未与 Phase 3A 合并，并且也使用 `Alia 主动陪伴` 标题；旧状态接口若曾创建自己的 conversation，Chat 中可能出现两个同名会话。验收时应以 completed receipt 的 conversation ID 为准，不以标题猜测；统一 inbox 属于后续整合范围。
- 通用 Scheduler 仍可按既有配置执行 legacy `proactive_check` 并创建旧 `proactive_attempt` 审计记录；该旧链路不写 Phase 3A 的 cognitive event/candidate/decision/delivery，也不持久化本 MVP 的 Chat message。本文所有“非计时器”断言限定于 Phase 3A 情感 Observation 链，不宣称已删除全项目旧 Proactive 功能。
- nonverbal Decision 没有 Web/Embedded 实体执行媒介，因此只可审查。
- deterministic expression 覆盖面有限，尚未按长期关系偏好个性化。
- 正常无争用时 API response 同步返回本次 Decision/receipt；若目标 event 暂时排在有效 live reservation 后，页面会看到 409 `PROCESSING`，需以同一 key 重试。后台恢复完成后，Inspector/Chat 最长可能再经过约五秒只读刷新才显示最终事实。
- 当前使用 Server 本地时间解释 quiet-hours；跨时区不在范围。

## 17. 自动验证记录

以下结果来自本 MVP 冻结代码的实际执行，不代表产品所有者已经完成观感验收。

| 检查 | 结果 | 覆盖重点 |
| --- | --- | --- |
| `pnpm test` | PASS，454 passed / 0 failed / 23 ignored | alia-server、alia-proto、alia-transport 全量非 ignored 测试；Server lib 303/303 |
| `pnpm run test:postgres` | PASS，23/23 | affective 16、auth 2、settings 1、skills 4；包含窗口边界、并发、回滚、restart 与 DML 幂等 |
| `pnpm --filter alia-frontend test` | PASS，54/54 | Lab intent、合理 mixed warning、recent-care receipt、Inspector/Chat 精确关联、长确定性 ID 与既有回归 |
| `pnpm --filter alia-frontend run typecheck` | PASS | TypeScript strict contract |
| `pnpm --filter alia-frontend run build:web` | PASS | Expo Web export |
| `pnpm run fmt:check` | PASS | Rust formatting |
| `pnpm run lint` | PASS，exit 0 | 无 lint error；alia-server lib 保留 162 条既有/非阻断 Clippy warning，bin 1 条 |
| `git diff --check` | PASS | 当前未提交工作区无 whitespace error |

PostgreSQL 核心测试使用隔离测试数据库；其中故障测试安装临时 trigger 强制 receipt insert 失败，确认 source event 保持 pending 且 Candidate、Decision、Chat、receipt、state/cursor 全部回滚，移除 trigger 后恢复为一条 completed delivery。整改测试还覆盖 `119:59` 抑制、`120:00` 放行新 Observation、负时钟偏差保守抑制、并发最多一条 completed receipt、关联损坏整体回滚、restart 后 blocked event 不复活，以及 `expressed_at` DML 重复执行结果不变。

最终仓库级完整闭环：**PASS**。上述 workspace test、PostgreSQL、fmt、lint、Frontend test/typecheck/build:web 与 `git diff --check` 均在 2026-07-28 的整改交付工作区实际成功退出。

### 17.1 Web 技术验收边界

用户登录现有单用户账号后，主代理已在 `http://127.0.0.1:8081` 使用真实 DeepSeek 语义链完成整改后的浏览器技术验收；详细证据见第 21.2 节。验收使用合成文本，不读取或记录浏览器 token、账号密码、数据库凭据或 DeepSeek API key。主代理的技术检查不能替代产品所有者对人格观感的第 18 节手动签收。

## 18. 产品所有者手动验收

### 18.1 准备

- [ ] 使用专用测试文本，不提交真实私人对话。
- [ ] Server 与 Web 均运行冻结版本。
- [ ] migrations `m20260727_000001_create_initiative_deliveries.sql` 与 `m20260729_000001_repair_affective_thought_expressed_at.sql` 已应用。
- [ ] 使用这台机器上已有的单用户账号登录；不要求用户名必须是 `admin`。
- [ ] DeepSeek 已通过环境变量配置，终端和截图不显示 key。
- [ ] 打开 Personality Lab、Cognition Inspector 与 Chat。
- [ ] 记录验收开始前 event、decision、delivery、主动消息数量。

基线 SQL：

```sql
SELECT COUNT(*) FROM cognitive_events WHERE user_id = '<admin-user-uuid>';
SELECT COUNT(*) FROM initiative_decisions WHERE user_id = '<admin-user-uuid>';
SELECT COUNT(*) FROM initiative_deliveries WHERE user_id = '<admin-user-uuid>';
SELECT COUNT(*)
FROM chat_messages m
JOIN chat_sessions s ON s.id = m.session_id
WHERE s.creator_id = '<admin-user-uuid-as-text>'
  AND s.name = 'Alia 主动陪伴';
```

### 18.2 A：自主语义关怀 Happy Path

1. 在 Personality Lab 选择文本推断场景。
2. 将用户原话设为 `什么都学不会了。`。
3. 不点击下方 manual 的“开始正式对话”。
4. 点击 `让 Alia 根据这条观察自主判断`。
5. 查看运行时回执、Inspector 和 Chat。

预期 UI：

- [ ] 按钮表达的是提交 Observation，不是授权预览回复。
- [ ] provenance 显示 `operator_simulation`。
- [ ] trigger 显示 `affective_automatic`。
- [ ] semantic claim 是 `current_user + affirmed + implicit_inference`。
- [ ] label 是 frustration，或产品所有者认可的语义等价标签；不是关键词命中。
- [ ] Thought 保留推断语气。
- [ ] C/U 达线时 Decision 是 selected spoken action。
- [ ] 成功状态为 `web_chat_persisted`，receipt 为 `completed`。
- [ ] 页面没有在投递前请求二次授权。
- [ ] `Alia 主动陪伴` 出现一条 assistant message。
- [ ] 消息没有把推断说成确定事实，也不强迫用户回答。

预期数据库：

- [ ] 一个 source CognitiveEvent；
- [ ] 一个 semantic inference；
- [ ] 一个 Candidate set；
- [ ] 一个 Decision；
- [ ] 一个 completed delivery；
- [ ] 一条 assistant message；
- [ ] 一个 `affective_automatic_opening` event；
- [ ] 对应 Thought 状态为 expressed；
- [ ] 所有关联 user、event sequence、decision、episode、conversation、message ID 一致。

审计 SQL：

```sql
SELECT e.event_seq, e.actor, e.origin, e.source_id, e.status AS event_status,
       d.decision_id, d.chosen_action, d.outcome, d.reason_code,
       d.confidence, d.utility, d.delivery_attempted, d.delivery_status,
       x.delivery_id, x.status AS receipt_status, x.delivery_kind,
       x.observation_provenance, x.channel, x.conversation_id, x.message_id
FROM cognitive_events e
JOIN initiative_decisions d
  ON d.user_id = e.user_id AND d.source_event_seq = e.event_seq
LEFT JOIN initiative_deliveries x
  ON x.user_id = d.user_id AND x.decision_id = d.decision_id
WHERE e.user_id = '<admin-user-uuid>'
ORDER BY e.event_seq DESC
LIMIT 1;
```

### 18.3 B：证明不是关键词判断

使用 Lab 的 simulate 逐条审查，避免多条自动 delivery 因 episode exactly-once 相互影响：

| 测试句 | 必须观察到 |
| --- | --- |
| `这道题我看了很多遍，脑子还是像堵住了一样。` | 能理解隐含 frustration/fatigue，不要求出现情绪词 |
| `我没有难过，只是有点累。` | sadness=negated；只有 fatigue affirmed |
| `我妹妹最近很低落。` | third-party，不归到 current user |
| `帮我设个十分钟后的闹钟。` | no actionable affect，保持沉默 |

- [ ] subject、polarity、authority 与 evidence span 均可见。
- [ ] 页面显示 raw probability、source cap、uncertainty cap 和 final C。
- [ ] 第三方、否定和无情感命令不会形成 spoken opening。
- [ ] provider 失败时不显示 lexical fallback 结果。

### 18.4 C：证明不是计时器

1. 记录 CognitiveEvent、Candidate、Decision、Delivery 与主动消息数量。
2. 先确认不存在待处理的 pending Observation；随后不提交任何新 Observation。
3. 让 server reconcile 与 Web refresh 运行多个五秒周期。
4. 手动刷新 Lab、Inspector 和 Chat。
5. 如条件允许，跨过一个 Thought TTL 或 quiet-hours 边界后再次检查。

预期：

- [ ] 五类业务记录数量全部不变。
- [ ] 等待开始前 pending Observation 数量为零；如果存在 pending 事件，应先让其恢复到 terminal 状态再建立基线。
- [ ] 没有旧 Thought 被重新激活。
- [ ] 没有 quiet-hours 结束后的补发。
- [ ] 页面刷新没有触发 DeepSeek 或写接口。
- [ ] 本项任何无输入新增记录都判定 MVP 不通过。

### 18.5 D：普通 Chat 不双回复

1. 在普通 Chat 发送具有负面语义、同时包含实际问题的一句话。
2. 等待正式 assistant 回复结束。
3. 查看普通 conversation、Inspector 与 `Alia 主动陪伴`。

预期：

- [ ] 正式 Chat 只产生一条本轮 assistant 回复。
- [ ] Cognition Decision 可以存在，但 reason 是 `hard_stop:episode_already_addressed`。
- [ ] runtime mode=`shadow`。
- [ ] `delivery_attempted=false`。
- [ ] `delivery_status=shadow_not_delivered`。
- [ ] `initiative_deliveries` 和主动会话不因本轮新增记录。

### 18.6 E：幂等重试

使用 API 调试面板或受控请求工具，以同一 access token 执行：

1. 同一 `idempotency_key + text` 提交两次。
2. 记录两次 response。
3. 再以同一 key、不同 text 提交一次。

预期：

- [ ] 第一次 `reused=false`。
- [ ] 第二次 `reused=true`。
- [ ] 两次 `event_sequence`、Decision、delivery ID、conversation ID、message ID 相同。
- [ ] 数据库仍只有一个 event/decision/receipt/message。
- [ ] 不同 text 明确失败，旧记录和内容不变。

### 18.7 F：未投递状态

使用不满足 spoken 条件的文本 Observation：

- [ ] runtime mode=`active_observation_driven`。
- [ ] Decision 仍有 exact reason。
- [ ] `delivery_attempted=false`。
- [ ] `delivery_status=not_attempted`。
- [ ] response `delivery=null`。
- [ ] 不创建空白主动会话或幽灵 message。
- [ ] UI 不显示“打开已投递会话”。

### 18.8 G：manual 与 automatic provenance

1. Lab simulate 一个可开口场景，不点击任何持久化按钮。
2. 点击 manual `开始正式对话`。
3. 另用 acceptance injector 完成一次 automatic Observation。

预期：

- [ ] simulate 不写 Chat。
- [ ] manual conversation event 为 `automatic_trigger=false`。
- [ ] automatic receipt 为 `delivery_kind=affective_automatic`。
- [ ] automatic observation 为 `operator_simulation`，没有伪装 sensor。
- [ ] manual 与 automatic 在页面、event trace 和 receipt 中可以明确区分。

### 18.9 H：Web 持久性

- [ ] 用户停留在普通 Chat 时，后台消息不强制切页。
- [ ] 最迟一个正常 refresh 周期后，主动会话更新时间变化。
- [ ] 点击 receipt 链接打开正确 conversation。
- [ ] message 内容和 receipt 引用一致。
- [ ] 浏览器 reload 后消息仍存在。
- [ ] access token refresh 后消息仍可读取。
- [ ] Server restart 后消息仍存在且不重复。
- [ ] 反复刷新不会增加任何业务记录。

### 18.10 I：自动故障证据复核

receipt insert 故障回滚已经由 PostgreSQL 自动测试验证。产品所有者无需手工修改数据库或安装 trigger。验收报告应附上对应测试输出，并确认：

- [ ] 失败时 source event 保持 pending。
- [ ] Candidate、Decision、Chat、receipt 与 state/cursor 没有半状态。
- [ ] 故障解除后同一 event 恢复为一个 completed receipt。
- [ ] 最终只有一个 conversation、message 和 conversation event。

### 18.11 J：整改后的近期关怀覆盖门

本项只验证新 Observation 驱动的负向抑制，不要求真实等待两小时；`119:59 / 120:00` 精确边界由第 17 节 PostgreSQL 固定时钟测试承担。

1. 找到一条已经完成主动关怀投递、且 source event 距当前新 Observation 小于 120 分钟的合成记录。
2. 在 Personality Lab 以新 key 提交另一条不同文本、但语义上仍属于 sadness/anxiety/frustration/fatigue 的负面 Observation。
3. 在 Personality Lab、Cognition Inspector、Thoughts 和 Chat 中交叉查看结果。
4. reload 页面，等待至少一个只读刷新周期，再选择“继续/检查同一提交”。

必须确认：

- [ ] 新 Observation 仍有自己的 event、Estimate、episode、Thought、Candidate 与唯一 final Decision；
- [ ] Decision 精确为 `remain_silent / blocked / hard_stop:recent_affective_care / not_attempted`；
- [ ] 当前具体情绪仍显示为 sadness/anxiety/frustration/fatigue 之一，`inferred_negative_affective_support` 只被标注为 cadence family，不冒充情绪标签；
- [ ] `repetition_basis` 指向先前 completed delivery、source event、Decision、Thought 与 message，并显示 `age_seconds < 7200`、至少一种匹配依据和 `deferred_delivery=false`；
- [ ] 当前 suppressed Thought 的 `expressed_at` 为空，先前 delivered Thought 的首次表达时间等于最早 completed receipt 时间；
- [ ] 当前 response 没有 delivery、message 或“打开已投递会话”入口，Chat 业务消息数量不增加；
- [ ] reload 不自动 POST，恢复后 request reference 只显示 masked 值；
- [ ] “继续/检查同一提交”复用原 key 并返回同一 event；只有“相同文本，新建 Observation”才允许创建新 event；
- [ ] blocked event 已 terminal；等待、polling、restart 或窗口到期均不会补发；窗口结束后也只能由另一个新 Observation 重新判断；
- [ ] Decision 列表在尚未加载详情时只提示“选择详情以验证”，详情匹配后显示 verified，不把合法长确定性 ID 误判为不可信。

## 19. 失败场景与正确表现

| 失败 | 正确表现 | 禁止表现 |
| --- | --- | --- |
| DeepSeek timeout/unavailable | inference failure + silence | 关键词 fallback 后自动关怀 |
| invalid/incomplete JSON | 既有有限重试后 silence | 猜测字段或放松 schema |
| 请求伪造 origin/provider/time | 422 unknown field | 接受并标记为真实观察 |
| 相同 key 不同 text | validation conflict | 覆盖旧 event/message |
| 更早 event 持有有效 live reservation | HTTP 409 `PROCESSING`，同 key 重试并复用原 event | 200 `not_attempted` 后又后台投递 |
| Evidence / Thought expired | Arbiter hard stop | 时间到了复活 Thought |
| quiet hours 不满足 spoken 条件 | nonverbal/silent/not_attempted | quiet hours 后补发 |
| receipt insert 失败 | transaction 回滚，event pending | failed receipt 与孤儿 message 并存 |
| EventBus lag/drop | reconcile 处理已有 pending event | 丢失 committed Observation 或造新事件 |
| 前端 refresh 失败 | 显示读取错误，可再次读取 | 调用 Observation API 补造消息 |
| 普通 Chat 情感句 | 正常一次回复 + shadow audit | 再追加主动关怀 |
| 120 分钟内已有同类 completed care | 当前新 event terminal blocked，保存精确 prior evidence，delivery=`null` | 换文案继续发送、排队或窗口结束补发 |
| recent-care 关联记录损坏 | 当前事务整体回滚、event 保持 pending | 产生半条 Decision/receipt/message 或绕过 gate |
| 无 completed receipt | 无 Chat 链接 | UI 宣称已投递 |

## 20. MVP 通过条件

- [ ] 产品所有者认可 Alia 的自主关怀观感，不像等待授权的机器。
- [ ] 用户理解 acceptance injector 创建的是 operator-simulated Observation，不是真实传感器。
- [ ] 新自动消息只能由新 Observation 触发。
- [ ] 五秒 reconcile 和 Web refresh 不能成为人格行为的独立业务原因；reconcile 只可恢复已经提交的 pending Observation。
- [ ] 语义判断能处理隐含表达、否定与第三方 subject，没有关键词 fallback。
- [ ] C/U、来源边界与 hard stop 可审计。
- [ ] 普通 Chat 不双回复。
- [ ] not_attempted、shadow_not_delivered 与 web_chat_persisted 状态没有混淆。
- [ ] completed receipt、assistant message、conversation event、Decision 与 Thought 原子一致。
- [ ] event、Decision、episode 与 delivery exactly-once。
- [ ] 120 分钟内的 inferred negative care 重复触发会立即 terminal hard stop；具体情绪保留，窗口到期不会补发。
- [ ] recent-care 审计能精确追溯先前 completed receipt/event/decision/thought/message，且 Thought 首次表达时间不会被后续事件覆盖。
- [ ] Observation intent 在 reload 后只恢复、不自动提交；同请求重试与新 Observation 是显式分开的动作。
- [ ] manual start-chat 与 automatic acceptance provenance 没有混淆。
- [ ] Web refresh、reload、token refresh 与 restart 后消息可见且不重复。
- [ ] 自动验证记录与主代理最终闭环结果已附上。
- [ ] 第 22 节由产品所有者签字。

任一核心条件失败，尤其是时间触发、普通 Chat 双回复、无 receipt 却显示已发送、重复消息、伪造真实来源或 lexical fallback 自动开口，都不得通过验收。

## 21. 实施版本记录

| 项目 | 值 |
| --- | --- |
| Migrations | `m20260727_000001_create_initiative_deliveries.sql`；`m20260729_000001_repair_affective_thought_expressed_at.sql` |
| Runtime mode | `active_observation_driven` |
| Delivery capability | `web_inbox_enabled` |
| Observation provenance | `operator_simulation` |
| Delivery kind | `affective_automatic` |
| Observation evaluator | 新写 `affective-observation-v2-semantic`；读取兼容 v1/v2 |
| Semantic input contract | `cognition-v2-semantic` |
| Prompt/schema version | 以本次 receipt 关联的 Decision/Inference view 为准 |
| Semantic model | 以本次 Inference view 为准，不记录 API key |
| Git commit / diff 基线 | 基础 HEAD `d941ac2`；交付内容位于当前未提交工作区 diff；未 commit、未 push |
| 主代理最终完整闭环 | PASS：workspace 454 passed / 0 failed、PostgreSQL 23/23、Frontend 54/54 + typecheck + build:web、fmt/lint、diff check |

### 21.1 2026-07-28 主代理浏览器技术预验收

本节记录用户登录现有账号后，由主代理在 `http://127.0.0.1:8081` 执行的真实 Web 验收。测试使用合成文本，不记录账号、access token、refresh token、数据库凭据或 DeepSeek API key。产品所有者尚未签字，因此本节不是最终产品验收结论。

| 验收项 | 实际结果 | 判定 |
| --- | --- | --- |
| 14 条 DeepSeek 语义集 | 主代理运行得到 Semantic `13/14`、Proactive trigger `2/2`；产品所有者随后重新运行得到 `14/14 PASS`。此前差异来自“什么都学不会了。”的一次合理 mixed 输出。 | 通过；产品所有者接受合理次级混合情绪，不列为整改项 |
| 隐含语义自动关怀 | 合成输入“又盯着同一道题半小时，脑子像打了结，算了，不折腾了。”形成 event seq 2；Inspector 显示真实 `deepseek / deepseek-v4-flash`、`current_user`、`implicit_signal`、affirmed frustration、`C=0.800`，不是 lexical fallback。 | 通过 |
| Arbiter 与 Web receipt | seq 2 选择 `comfort_statement`，`U=0.724`，`delivery_trigger=affective_automatic`，completed receipt 为 `web_chat_persisted`，receipt 引用的 conversation/message 可从 UI 打开。 | 通过 |
| Chat 持久性 | 主动消息可在 receipt 指向的 `Alia 主动陪伴` 会话中读取；浏览器 reload 后仍存在。 | 通过 |
| 无情绪任务 | “帮我设个十分钟后的闹钟。”形成 seq 4，DeepSeek 返回 `no_evidence`，Decision=`remain_silent`，`not_attempted`，无 receipt、无 Chat 链接。 | 通过 |
| 同 key 幂等 | 对 seq 4 的同一页面 attempt 再次提交，UI 显示 `Idempotent replay`，仍为 seq 4，数据库没有新增 event/decision/receipt。 | 通过 |
| 普通 Chat 防双回复 | 正常 Chat 的合成求助只得到一条正式 assistant 回复；seq 5 影子 Decision 为 `hard_stop:episode_already_addressed`、`shadow_not_delivered`、receipt=0。 | 通过 |
| 非计时器 | 在 pending=0 后观察 63.277 秒，期间仅执行 Cognition 只读 Refresh。events=5/max seq=5、thoughts=3、decisions=5、receipts=2 全部不变。 | 通过 |
| 原子关联 | completed receipt、assistant message、`affective_automatic_opening` conversation event、Decision、Thought 与 source event 外键一致；没有 pending event 或 live reservation。 | 通过 |

#### 21.1.1 本轮发现

1. **合理 mixed 已由产品所有者接受。** 2026-07-26 与产品所有者 2026-07-28 的复跑均为 `14/14 PASS`；主代理本轮一次 `13/14` 不是关键词漏判，而是模型对一句隐含挫败同时推断低置信悲伤。产品所有者明确接受这种语义丰富度，因此不得为固定单标签而收紧 prompt、重复抽样或添加 lexical fallback；该项不再阻断验收。
2. **不同 Observation 会产生内容完全相同的主动消息。** seq 2 与 seq 3 是两次不同文本、不同 idempotency key、不同 request fingerprint 的 `operator_simulation` Observation；它们分别 exactly-once 完成，各有独立 receipt/message，但都映射为 frustration，并由当前确定性 renderer 在同一固定主动会话写入完全相同的安慰句。数据库确认这不是 reload 重复渲染、401 retry、SWR polling、reconcile 造事件或同 key 重放。由于本轮未捕获第二次请求的 Network Initiator/服务端 correlation log，无法仅靠持久化记录归因其具体操作者。
3. **跨 Observation 缺少重复观感控制。** 当前契约明确“新 key = 新 event/episode”，没有跨 Observation 语义聚合、表达去重、内容变化或频控；因此相近情感事件可以在短时间内写入重复安慰。时间只能作为抑制条件，任何未来去重/冷却到期都不得反向触发补发。
4. **Thought 审计时间精度有偏差。** seq 2 receipt 在 17:27:29 完成，但 seq 2 Thought 的 `expressed_at` 后续被 seq 3 的处理时间覆盖为 17:28:10。消息/receipt 原子一致性未受影响，但历史 Thought 的表达时间不再精确。
5. **本轮未强制破坏现有登录或重启用户 Server。** 401 refresh、相同 key 不同 text、receipt 故障回滚与跨重启恢复沿用第 17 节自动化证据；manual/automatic provenance 沿用此前 Personality Lab 浏览器验收记录。

#### 21.1.2 主代理建议

本节是整改前的历史发现，不再代表当前代码状态。退回整改方案见 [Phase 3A 退回整改方案](affective-personality-loop-phase3a-remediation-plan.md)；跨 Observation 重复关怀与 Thought 表达时间偏差已经按产品批注解决，证据见第 21.2 节。合理 mixed 仍按产品决定接受，未通过收紧 prompt 或加入关键词规则来换取固定单标签。

### 21.2 2026-07-28 整改后技术验收

主代理在用户已登录的真实 Web 会话、当前工作区 Server、现有 PostgreSQL 数据和 DeepSeek Provider 上完成以下合成验收。没有读取、记录或写入账号密码、浏览器 token、数据库凭据或 API key；没有删除任何历史 message/receipt。

| 验收项 | 实际证据 | 判定 |
| --- | --- | --- |
| 新版 gate | seq 10 合成原话“我现在真的很难过。”由 DeepSeek 返回明确 current-user sadness，`C=0.900`；服务端生成 final Decision=`remain_silent / blocked / hard_stop:recent_affective_care / not_attempted`。 | 通过 |
| 具体情绪保留 | seq 10 的 Estimate、Thought、Decision 与 Inspector 继续显示 sadness；`inferred_negative_affective_support` 在 UI 中明确标注为 cadence family，而不是 emotion label。 | 通过 |
| 精确重复证据 | seq 10 匹配 seq 7 的 completed care，source-event age=`973 / 7200` 秒；same family=true、same content=true、`deferred_delivery=false`，并可追溯 prior event/delivery/decision/thought/message。 | 通过 |
| terminal 与无补发 | seq 10 已 processed，delivery=`null`、message 增量为 0；reload 并等待只读刷新周期后，events/decisions/deliveries/messages 仍为 `10/10/4/24`，pending=0。 | 通过 |
| 同请求恢复 | reload 后页面恢复 masked request reference；相同文本同时提供“继续/检查同一提交”和“相同文本，新建 Observation”。选择前者返回 `Same-request replay`，仍为 seq 10，业务计数不增加。 | 通过 |
| Thought 首次表达 | seq 7 delivered Thought 的 `expressed_at` 与最早 completed receipt 时间相同；seq 10 suppressed Thought 保持 active 且 `expressed_at=null`。启动时幂等 DML 也修复了可唯一关联的旧记录。 | 通过 |
| Inspector 信任链 | latest Decision detail 显示 `Decision delivery record verified`、`Not attempted` 与完整 repetition basis；Event 卡片只显示 masked idempotency key。 | 通过 |
| 真实长 ID 修复 | 实际确定性 Decision ID 长度达到 751 字符，暴露前端原 512 字符上限会把合法服务端 ID 判为 untrusted；上限改为 4096，空值和 4097+ 仍 fail closed，并加入真实长度回归。 | 通过 |
| 列表/详情一致性 | recent-care summary 本身不包含完整 context，旧 UI 会在详情已验证时仍显示 untrusted。现在采用 pending-detail / trusted / untrusted 三态，且必须精确匹配 Decision ID 与 source sequence。 | 通过 |
| 合理 mixed | 产品所有者重新运行语义集得到 `14/14 PASS`，并明确接受 DeepSeek 的合理低置信次级混合标签；reviewer 只把未越界且低于行动阈值的次级标签显示为 warning。 | 通过 |

验收期间还保留了三类历史合成记录，便于区分环境问题与最终实现：

- seq 6/7 由重启前的旧 Server 进程产生并完成投递，是整改前历史证据，不用于证明最终 gate；
- seq 8/9 发生在新版 Server 第一次无 Provider key 启动时，正确表现为 provider unavailable + silence，没有消息；
- seq 10 是携带正确 Provider 环境后在最终代码上的 recent-care 抑制证据。

Chat 的 exact message-ID provenance 已由 Frontend 自动测试覆盖。由于 120 分钟窗口内没有再制造一条新的最终代码 delivered care，而 seq 2/3/6/7 都是旧写入、其 conversation-event payload 不含新增的顶层 `message_id` / `delivery_id`，本轮没有伪造或回填 legacy payload 来制造浏览器通过结果；该项留给窗口外下一条合法新 Observation 做产品手验。

技术结论：整改实现、自动化闭环、真实 DeepSeek 浏览器链与数据库证据均通过；**产品人格观感仍待产品所有者按第 18 节签字**。

## 22. MVP 验收签字区

### 技术交付声明

- 交付人：Codex（主代理）
- 交付日期：2026-07-28
- 技术书版本：1.4
- 主代理完整测试闭环：通过
- 技术状态：Phase 3A 整改已完成，自动测试、隔离 PostgreSQL 与真实 Web/DeepSeek 技术验收通过
- 未通过或豁免项：无技术阻断；合理低置信 mixed 已由产品所有者接受；窗口内未伪造新 delivery 验证 Chat 新 provenance badge，已有自动测试覆盖，待下一条窗口外合法投递手验
- 产品状态：产品所有者尚未完成最终人格观感签字

### 产品所有者手动验收

- 人格观感：通过 / 不通过 / 需调整
- 纯事件驱动：通过 / 不通过
- 语义而非关键词判断：通过 / 不通过
- 普通 Chat 不双回复：通过 / 不通过
- Web 自动关怀体验：通过 / 不通过
- Receipt 与审计链：通过 / 不通过
- 幂等、回滚与恢复：通过 / 不通过
- Lab manual/automatic provenance：通过 / 不通过
- 已知限制可接受：是 / 否

验收意见：

____________________________________________________________________

____________________________________________________________________

最终结论：**接受 Phase 3A MVP / 拒绝并退回整改 / 有条件接受**

- 产品所有者签名：____________________
- 日期：______________________________

## 23. 相关资料

- [情感人格循环总体设计](affective-personality-loop-plan.md)
- [Phase 1 人格观感审查](affective-personality-loop-phase1-review.md)
- [Phase 2 Shadow Mode 审查](affective-personality-loop-phase2-shadow-review.md)
- [文本情感语义推断审查](affective-semantic-inference-review.md)
- [主动触发逻辑审查](proactive-trigger-logic-review.md)
- [Personality Lab Observation 修复标准](personality-lab-observation-repair-standard.md)
- [Phase 3A 退回整改方案](affective-personality-loop-phase3a-remediation-plan.md)
