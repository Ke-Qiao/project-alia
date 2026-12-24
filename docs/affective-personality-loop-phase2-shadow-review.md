# Project Alia 情感人格循环 Phase 2 Shadow Mode 审查

> 审查对象：真实用户事件接入、持久 Cognition/Initiative 状态、并发与重启恢复、只读 Web Inspector，以及“会评估但绝不自动投递”的运行边界。
>
> 本文只描述 Phase 2 新链路。旧 `ProactiveService`、人格实验室人工 `start-chat` 和 Phase 1 mock preview 仍是独立路径，不能把它们的行为或 receipt 当成 shadow 投递。
>
> **2026-07-23 语义基线更新：** 本文最初验收的 `cognition-v1` 关键词分类器无法理解“什么都学不会了。”，其文本语义验收已经撤销。所有新 live user event 与 Personality Lab `user_utterance` 现在必须使用 `cognition-v2-semantic` 的共享 LLM 语义推断；失败时沉默且禁止回退关键词。完整契约见 [文本情感语义推断与主动关怀触发逻辑审查](affective-semantic-inference-review.md)。本文 2026-07-22 的固定文本概率仅保留为历史 v1 测试记录，不代表当前模型的产品保证。

## 1. 本阶段结论

Phase 2 让 Alia 在真实用户完成一轮对话后，持久记录以下因果链：

```text
真实用户文本
  -> 不可变 CognitiveEvent
  -> UserAffectEstimate（概率假设，不是事实）
  -> Alia Appraisal / fast affect / mood / drives
  -> 有来源和 TTL 的 Thought
  -> Initiative candidate set
  -> C / U 仲裁
  -> “本来会做什么、为什么”Decision
  -> shadow_not_delivered
```

本阶段不会因为 Decision 自动创建 Chat、Inbox 或 proactive attempt，也不会调用 LLM 生成主动话术、TTS、Expression、Channel、Rule、Tool、Memory 或硬件动作。即使 Decision 的动作是 `comfort_statement`，它也只表示“如果之后批准真实投递，Alia 此刻本来会主动说一句关怀”，实际投递状态固定为：

```text
runtime_mode = shadow
automatic_delivery_enabled = false
delivery_attempted = false
delivery_status = shadow_not_delivered
```

## 2. 三条必须分开的产品路径

| 路径 | 输入 | 是否写 Cognition | 是否可能写 Chat | 是否自动投递 |
| --- | --- | --- | --- | --- |
| Personality Lab simulate | 操作者构造的场景 | 否，单请求内重算 | 否 | 否，只有 mock preview |
| Personality Lab start-chat | 操作者确认的文字预览 | 否 | 是，人工写入 assistant-first Web Chat | 否 |
| Phase 2 live shadow | 正式 Pipeline 的真人用户文本 | 是，可恢复 | 不额外写主动消息 | 否 |

Inspector 只审查第三条路径。它不调用 Lab 的 simulate/start-chat，不调用旧 Proactive Check，也不提供 feedback mutation 按钮。

## 3. 正式用户事件入口

### 3.1 接入点

真实文本和语音最终都进入统一 `process_text`。在该轮已经确定以下身份后，Pipeline 捕获一次 source envelope：

- canonical user UUID；
- session ID；
- AgentTrace 的稳定 turn ID；
- channel ID；
- 原始文本或语音纠正后的 canonical text；
- 本轮首次捕获的 occurred-at。

只有 `TurnOrigin::UserInput` 能构造 shadow 输入。以下 origin 不会 enqueue：

- `Initiative`：Alia 内部主动生成；
- `ToolContinuation`：工具确认后的 assistant continuation；
- `OperatorSimulation`：人格实验室或调试模拟。

这条过滤发生在查询历史或生成 affect 之前，防止内部主动消息重新读取 session 中上一条真人消息并自我强化。

### 3.2 Durable enqueue 先于 wakeup

`EventBus` 是容量有限的进程内 broadcast，只能用于低延迟唤醒，不能作为事实源。正确顺序是：

1. 将 user turn 写入 `cognitive_events`；
2. PostgreSQL transaction 提交成功；
3. 发布既有 `ConversationTurnCompleted(UserInput)`；
4. shadow worker 收到 wakeup 后按用户从数据库继续处理。

如果进程在第 2 步后、第 3 步前退出，启动恢复和五秒周期 reconcile 仍会发现 pending event。EventBus lagged、无订阅者或丢失不会丢掉已提交的认知输入。

当前 Pipeline 保留既有可用性策略：conversation/cache/memory 流程完成后才尝试 shadow enqueue；如果该数据库 transaction 本身失败，会记录不含原文的错误并让真人回复正常完成。Phase 2 不会从 Chat 历史自动补写这类未提交事件，因此数据库故障窗口可能造成 Inspector 缺一轮，但绝不会因此触发投递。Phase 3 前应单独决定是否需要 transactional outbox 或 Chat-to-Cognition 对账。

### 3.3 幂等身份

正式 turn 的幂等键为：

```text
conversation_user_input:v1:{session_id}:{turn_id}
```

fingerprint 覆盖 user、session、turn、channel、canonical text 和 config version，但不覆盖重试时可能变化的 wall-clock 时间：

- 同 key、同 fingerprint：返回首次事件，不新增序号；
- 同 key、不同 fingerprint：明确冲突，不覆盖旧事件；
- 原始文本不写入错误日志，也不通过共享 EventBus 或 Inspector event list 暴露。

## 4. 持久化与顺序

### 4.1 为什么不用全局 BIGSERIAL cursor

两个并发事务可能先分配低序号、后提交；如果 worker 已越过该全局 high-watermark，低序号事件会被永久跳过。Phase 2 因此使用 `cognitive_user_streams`：

1. enqueue transaction 锁定当前用户的 stream row；
2. 读取并分配连续 `next_event_seq`；
3. 同事务插入 event 并递增 next sequence；
4. 第二个同用户事务只能在前一个提交后继续。

这保证每个用户的 durable sequence 没有提交空洞。Project Alia 当前是单机单用户产品，但数据结构仍按 user UUID 隔离，不依赖一个全局可变 runtime。

### 4.2 表的职责

| 表 | 职责 |
| --- | --- |
| `cognitive_user_streams` | 每用户连续序号分配 |
| `cognitive_events` | append-only 输入、幂等、处理状态和 durable cursor 来源 |
| `cognitive_user_state` | runtime snapshot、独立 state version、当前 affect/estimate 和最后处理序号 |
| `cognitive_thoughts` | bounded semantic Thought、来源、状态和 TTL |
| `initiative_candidates` | 每 source event 一个 candidate set、dedupe 与 lease 审计 |
| `initiative_decisions` | 每 source event 一个可解释 shadow decision 和不可投递边界 |
| `initiative_feedback` | append-only wrong-inference 反馈与其 cognition event 关联 |

Phase 2 不写 `initiative_deliveries`。未来 Phase 3 只有在单独审查并批准真实投递后，才能增加 delivery request/receipt。

### 4.3 单事件事务边界

worker 对一个用户串行处理，每个 event 在一个 PostgreSQL transaction 中完成：

1. 锁定用户 stream/state；
2. 从 versioned runtime snapshot 恢复 Cognition；
3. 使用 event 自身的 received-at 推进 FixedClock；
4. 运行 reducer；
5. 保存新 snapshot、拆分审查字段和 Thought；
6. 生成并保存 candidate set 与 Decision；
7. 更新 event 为 processed 或 rejected；
8. 最后推进 `last_processed_event_seq` 与 state version；
9. commit。

任一写入失败都会整体回滚，不能留下“有 Decision 但 state/cursor 没前进”或“cursor 前进但 Thought 丢失”的孤儿状态。无法解析的 poison event 会保存 rejected reason 并推进 cursor，避免永久阻塞后续输入。

### 4.4 Candidate lease 与去重

每个 source event 只有一个 candidate-set row。唯一约束同时覆盖 source event 和 dedupe key；row 保存 lease owner、acquired-at、lease-until 和最终状态。worker 的用户 stream 锁负责真正的并发串行，lease 字段负责跨进程/恢复审计。

二十个并发的同 key 请求应得到同一个 event sequence、一个 candidate set 和一个 Decision，而不是二十次人格反应。

## 5. Cognition 触发逻辑

### 5.1 证据必须先成为假设

当前 live shadow 首批只接正式用户文本。当前原话与最多 6 条前序 user/assistant 消息先交给共享 `TextAffectInference` 做语义证据提取；服务器再校验 subject、speech act、polarity、authority、概率、不确定性和可定位 evidence span。新事件不调用关键词分类器。典型语义约束：

| 输入 | 结果 |
| --- | --- |
| `我很难过` | 可形成用户明确自述；来源 cap 0.95，最终概率还受 raw probability 与 uncertainty 限制 |
| `什么都学不会了。` | 应通过语义理解形成隐含 frustration，而不是要求命中情绪词 |
| `我没有难过，只是有点累` | sadness 保留为 negated audit claim；只有 affirmed fatigue 可行动 |
| `我妹妹最近很低落` | 可审计 third-party claim，但不能归到用户本人或触发 spoken opening |
| `帮我设个闹钟` | `no_evidence`，仍记录明确的 silent Decision |

可行动 claim 必须满足 `current_user + affirmed + explicit_self_report|implicit_inference`。最终置信度为 `C = min(raw_probability, source_cap, 1 - uncertainty)`。timeout、provider unavailable 或 invalid output 都不产生 Estimate/Thought，且禁止 lexical fallback。

未来 Camera、麦克风、Presence 或 Provider assertion 不能直接复用这条文本权威；它们必须先经过来源、有效期、相关性和独立性规范化。

### 5.2 Appraisal、Affect 与 Thought

有效 estimate 进入 Appraisal 后更新 Alia 的 fast affect、缓慢 mood 和 drives。Thought 只有在对应 drive 达到 `0.60` 且 estimate 仍有效时生成：

- Thought 是最多 80 字的 semantic summary，不是隐藏 chain-of-thought；
- inferred Thought 保留“可能、好像”等不确定性；
- 默认 TTL 为 10 分钟，且不会晚于来源 estimate；
- source event、estimate、episode、fact status 和状态必须可追溯；
- wrong-inference 会把精确 estimate 标为 contradicted，把依赖 Thought 标为 discarded，relationship trust 不降低。

## 6. Initiative 决策顺序

### 6.1 先做硬停止

Arbiter 在计算表达强度前按固定顺序检查：

1. explicit boundary；
2. master mute；
3. active real turn；
4. evidence/Thought 无效或过期；
5. duplicate episode；
6. episode already addressed；
7. channel unavailable；
8. hardware unsafe；
9. 非法或非有限数值。

Phase 2 刚完成的真人 turn 会把当前 presence 视为 fresh，但不会把该 turn 标记为仍在进行；这是在回答结束后评估“本来是否应该主动跟进”，不是打断正在发生的真人输入。

### 6.2 候选

有 grounded Thought 时固定生成八类候选：

```text
observe
look_at
soften_expression
comfort_statement
gentle_question
wait
schedule_near_followup
remain_silent
```

候选 motive 由 Thought motivation、人格 warmth/initiative/curiosity/patience/restraint 等确定性计算；LLM 不参与“是否说话”的决定。

没有 estimate 或 Thought 时也必须生成一个空 candidate set 和显式 silent Decision，reason 不能缺失。Inspector 因此能区分“正常判断为沉默”和“后台根本没有运行”。

### 6.3 C / U 双阈值

`C` 是当前用户情感假设的最高概率。`U` 是社会表达效用：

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

决策带宽：

| 条件 | 本来会选择 |
| --- | --- |
| `C < 0.40` | observe |
| `0.40 <= C < 0.62` | nonverbal 或 silence |
| `C >= 0.62` 但没有 self-report/text 或至少两个独立来源 | nonverbal 或 silence |
| 用户不可达 | nonverbal 或 silence |
| `C >= 0.62` 且 `U >= 0.58` | comfort statement |
| `C >= 0.78`、确需澄清且 `U >= 0.68` | 最多一个 gentle question |
| 其他情况 | nonverbal、wait 或 remain silent，并记录 exact reason |

quiet hours 不允许普通置信度直接开口。只有 `C >= 0.78`、五分钟内的清醒证据、用户可达、证据足够且 `U >= 0.58` 时，才会得到 low-intensity spoken Decision；Phase 2 仍不会实际说出。

### 6.4 典型强文本的预期

对语义模型判断为当前用户隐含挫败、且最终 `C >= 0.62` 的文本，在默认人格和低打扰 Lab 上下文中应形成：

```text
validated current-user affect claim
-> C = min(raw probability, authority cap, uncertainty cap)
-> concerned appraisal
-> care drive 提升
-> inferred concern Thought
-> comfort_statement candidate
-> C/U 达阈值时 selected:affective_support_statement
-> delivery_attempted = false
```

模型概率和 label 不是固定测试常量；验收关注语义类别、claim 权威、否定/引用边界、下游阈值以及是否实际投递。

人格观感是“Alia 已经形成自己的关怀判断”，不是“Alia 请求授权才能判断”；Phase 2 只是产品上线前的影子观察阶段，所以执行器被硬隔离。

## 7. Feedback

`POST /api/v1/initiative/feedback` 只接受绑定精确 target 的 `wrong_inference`：

- estimate ID；
- episode ID；
- estimate fingerprint；
- 可重试 idempotency key。

服务端先核对该用户已有 Decision/Estimate snapshot，再用同一个 per-user stream transaction 插入 append-only feedback 和 cognition event。相同 key/same fingerprint 幂等；不同内容冲突。Reducer 恢复后：

- estimate -> contradicted；
- 依赖 Thought -> discarded；
- 未来同 episode 动作被阻止；
- 来源可靠度按既有规则暂时降低并恢复；
- relationship trust delta 固定为 0。

Inspector Phase 2 页面保持 GET-only；feedback API 为后续单独的纠正体验预留，不在只读页面放按钮。

## 8. 审查 API

只读 Inspector 使用：

```text
GET /api/v1/cognition/state
GET /api/v1/cognition/events?cursor=&limit=
GET /api/v1/cognition/thoughts?cursor=&limit=
GET /api/v1/initiative/decisions?cursor=&limit=
GET /api/v1/initiative/decisions/{id}
```

模拟与反馈使用：

```text
POST /api/v1/cognition/simulate
POST /api/v1/initiative/feedback
```

所有查询由 JWT user UUID 强制过滤。分页首屏最新优先，cursor 是不透明 continuation，只能原样传回。Event list 不返回原始用户文本；Thought 只返回 bounded semantic summary；Decision detail 返回 estimate/thought/candidates/context/score/version 和明确的 no-delivery 字段。

`simulate` 使用固定 Clock，不写数据库、不占用 durable sequence、不调用外部服务、不投递。

## 9. Web Inspector 验收

独立 `/cognition` 页面必须满足：

- 顶部同时显示 `Shadow mode`、`State persisted`、`Automatic delivery off`；
- 只有服务端明确返回三项边界字段时才显示“边界已验证”；
- 展示当前 affect hypothesis 时必须标为假设，无 estimate 不能显示成用户 neutral 事实；
- Events、Thoughts、Decisions 分别拥有 loading/empty/error/data 状态；
- Decision detail 展示完整 C/U、候选、reason code 和版本；
- 页面只发 GET；点击、刷新和加载更早记录都不能创建 Chat、TTS 或 delivery；
- Personality Lab 与 live shadow 有清楚的视觉和文案区分。

## 10. 本阶段仍不包含

- 自动创建主动 Chat/Inbox；
- Embedded TTS、Web 语音、视线、表情、动作或 barge-in receipt；
- Camera、麦克风情绪模型、Presence provider 与真实多模态 fusion；
- 每日语音预算、近程 follow-up 调度和 unanswered ledger；
- Relationship 对 U 的长期个性化；
- WebSocket 实时推送；
- 旧 proactive 表和 Expression Affect 的破坏性迁移；
- 对旧 `ProactiveService` 的全局停用。其手动/既有调度行为不属于本 shadow runtime 的 no-delivery 声明。

正式 Chat 自身仍会执行原有 assistant 回复、记忆策略和 assistant affect observation；这些是既有真人对话副作用，不是 shadow Decision 的投递。验收时应比较 shadow 前后增量，不能把既有 Pipeline 的 appraisal row 误算成主动表达执行。

## 11. 产品所有者最终审查点

1. 真人文本进入 shadow 后，是否能在 Inspector 中看清“证据 -> 假设 -> Affect/Drive -> Thought -> Candidate -> Decision”。
2. 普通任务文本是否得到有 reason 的 silence，而不是被错误情感化。
3. `今天什么都不想做` 是否稳定得到自主关怀倾向，同时没有产生第二条 Chat、TTS 或硬件动作。
4. `C=0.62`、`U=0.58` 和 question `C=0.78/U=0.68` 是否继续符合人格观感。
5. 重启后 state、cursor、Thought 和 Decision 是否保持一致。
6. 同 turn 并发重试是否只留下一个 event/candidate/decision。
7. 是否批准 Phase 3：为第一种真实 `affective_support` 单独设计投递预算、媒介选择、可打断性和 receipt；在该批准之前，Phase 2 必须继续保持 `shadow_not_delivered`。

## 12. 2026-07-22 实施验收记录

> 以下是 `cognition-v1` 关键词路径的历史验收记录。2026-07-23 已撤销其“文本语义已通过”的结论；并发、事务、replay 和 no-delivery 结果仍可作为 Phase 2 持久化基线参考。

- Workspace tests：server lib 251/251；Phase 1 跨域 replay 2/2；Pipeline 17/17；其余 workspace target 0 failure。
- PostgreSQL 根集成入口：11/11，其中 Phase 2 shadow 4/4，覆盖 20 路幂等并发、单事件 transaction、rollback、poison、snapshot replay/restart、feedback 和零主动投递。
- Frontend：26/26、TypeScript strict typecheck、Expo Web export 全部通过。
- `cargo fmt --check` 与 workspace clippy 均成功；clippy 保留仓库既有 warning，本阶段没有 lint error。
- 隔离 Web smoke 当时使用 `cognition-v1` 关键词路径，输入 `今天什么都不想做` 后得到固定 sadness `0.80`。该固定分类结果不再是当前 v2 的验收依据；保留的有效结论仅是 Decision 未投递、`delivery_attempted=false`、`shadow_not_delivered`。
- 等待 reconcile 并刷新后仍为 2 条正式 Chat message、1 cognitive event、1 candidate、1 decision、0 proactive attempt；Web console error 为 0。隔离 schema、临时 key/config 和浏览器验收 tab 已清理，未停止共享 PostgreSQL。
