# Project Alia 主动对话触发逻辑审查稿

状态：历史技术基线；产品假设已由 affective-personality-loop-plan.md 覆盖
审查人：项目所有者
整理日期：2026-07-20
适用阶段：单机、单用户 Project Alia
实施状态：本文件仅定义目标逻辑，尚未授权生产实现

> 2026-07-20 产品方向更新：Alia 被允许根据概率假设“用户可能难过”主动关怀，不要求逐次事前许可。本文关于当前实现缺口、Origin 隔离、并发、投递 receipt、反馈幂等和回放的审计仍有效；第 3.2、9.4、9.6、11、13、14、24、27 节中以 consent、opt-in 或“用户情绪只能抑制行为”为前提的产品规则不再是当前方案。当前权威规划见 [情感人格与自主关怀闭环实施计划](affective-personality-loop-plan.md)。

## 1. 审查目标

本文件回答一个完整问题：

> Alia 在什么情况下可以主动开口，为什么是现在，说什么，通过哪里送达，失败或被拒绝后如何调整？

设计目标不是增加自动化数量，而是让主动行为具备四个特征：

- 有明确理由，不为了刷存在感而说话。
- 知道什么时候不该打扰。
- 情感状态影响语气和表达，但不伪装成对用户心情的确定判断。
- 每一次触发、沉默、投递和反馈都可解释、可回放。

本轮只提交逻辑供审查。数据库迁移、API、前端、Pipeline 或 Embedded 改动都必须在本文件获批后再分阶段实施。

## 2. 推荐结论

推荐把主动对话从当前的一次 check 调用拆成七层：

1. Signal：记录事实信号。
2. Generator：把信号转成候选，不调用 LLM。
3. Gate：先执行确定性的硬门控。
4. Score：只对已通过硬门控的候选评分和排序。
5. Draft：生成一句可选择放弃的主动开场。
6. Delivery：分别记录会话、Web 提示、语音和表达的实际结果。
7. Feedback：独立记录已读、回应和用户偏好，不覆盖原始结果。

推荐首期只自动启用以下三类：

- time_check_in
- presence_return
- memory_follow_up，但仅限带明确 follow-up 许可的记忆

long_silence 与 relationship_initiative 先完成逻辑和测试，但默认关闭。现阶段缺少可靠的桌面忙碌信号，过早启用很容易把“用户正在专心工作”误判为“需要陪伴”。

## 3. 不可破坏的产品约束

### 3.1 主动对话不是隐藏自动化

- 主动开场默认禁止工具调用。
- Alia 可以提出帮助，但必须等用户回应后再进入普通工具流程。
- 用户明确创建的提醒属于 User-requested reminder，不属于系统推断的陪伴主动性，不消耗主动对话预算。
- Persona 只改变措辞风格，不能绕过频率、安静时段、话题边界或 Presence gate。

### 3.2 情感不是读心

- AffectSnapshot 是 Alia 的表达与互动调节状态，不等于用户心情。
- trust、familiarity 只影响措辞自然度和表达强度，不能单独产生候选。
- frustration、support need 等词表结果只能视为带来源的弱信号假设。
- 不允许因为模型推断“用户可能难过”就主动安慰。
- 延迟的关怀跟进必须来自用户明确许可、明确约定或可追溯的 follow-up 候选。

### 3.3 用户活动永远优先

- 用户开始输入、说话或正在进行普通对话时，主动候选立即让路。
- 生成期间出现真人输入，取消本次主动开场。
- 播放期间出现 wake word 或语音输入，沿用现有 barge-in 停止播放。
- 被中断不自动推断为关系拒绝，只施加短期冷却。

### 3.4 沉默也是有效决定

- Gate 被阻止时不调用 LLM。
- 内容生成器可以返回 abstain。
- 没有足够证据时宁可不说，也不能让 LLM 自行发明主动理由。
- 每个“不说”的决定仍应留下结构化 reason code，但不得保存不必要的私密原文。

## 4. 当前实现基线

当前代码已经具备用户状态、预算、冷却、专用会话、attempt 记录、手动 API 和 scheduler/rule action，但实际更接近“主动文案记录 MVP”。

| 当前能力 | 真实行为 | 主要位置 |
| --- | --- | --- |
| 手动检查 | POST /proactive/check 调用 ProactiveService::check | packages/alia-server/src/api/proactive.rs |
| 自动入口 | 仅用户自行配置 scheduler、rule 或 event subscription | packages/alia-server/src/proactive.rs |
| Trigger | 仅 time_check_in、memory_follow_up、event_notice | packages/alia-server/src/proactive.rs |
| Gate | allowlist、reason 敏感词、enabled、quiet hours、budget、gap、cooldown | packages/alia-server/src/proactive.rs |
| 持久化 | proactive_user_state、proactive_attempts、专用 chat session | packages/alia-server/migrations/m20260621_000001_create_proactive_companion.sql |
| 内容生成 | 内部 prompt 直接进入普通 process_text | packages/alia-server/src/channels/pipeline.rs |
| 投递 | 只追加 assistant message；ProactiveTextChannel.send_message 是 no-op | packages/alia-server/src/proactive.rs |
| 前端 | Runtime 页面手动刷新 status、打开专用会话、提交三类 feedback | packages/alia-frontend/app/(app)/runtime.tsx |

### 4.1 已确认的关键缺口

1. 仓库没有内建自动候选生产器或默认 schedule。
2. require_user_presence、presence_return、long_silence、relationship_initiative 尚未实现。
3. 未知 trigger 会被静默改成 time_check_in，而不是拒绝。
4. Memory follow-up 直接取重要度最高的三条 memory，不检查到期、完成、重复、sensitive 或 follow-up 许可。
5. 内部主动 prompt 被 trace 成 User turn，并进入 user affect observation、skills、cache 和 router。
6. 主动 prompt 的长度本身会制造 high_user_engagement 和 relationship_familiarity_gain，污染情感与关系状态。
7. Pipeline 虽生成 ExpressionPlan，但 proactive wrapper 丢弃它；TTS 和实体表达都未执行。
8. attempt 标为 spoken 只表示文本已生成并写库，不表示用户看见或听见。
9. ConversationTurnCompleted 没有 proactive origin，Insights 会把主动轮次误当真人互动。
10. check、message、state、unread 和 attempt 更新不在一个事务中；并发请求可越过预算并丢失计数。
11. feedback 会把 spoken 或 suppressed 覆盖成 feedback，丢失原始结果；重复 feedback 不幂等。
12. GET status 会创建 state 和空会话；打开会话不会 mark-read。
13. quiet hours 使用本地时间，预算按 UTC 日期重置，scheduler cron 又以 UTC 运行。
14. proactive_check action 晚于 scheduler/rule 启动注册，存在启动时 unknown action 竞态。

这些问题意味着不能继续只给 evaluate_policy_gate 增加 if。目标实现需要独立候选、门控、生成和投递状态。

## 5. 核心术语

| 术语 | 定义 |
| --- | --- |
| Signal | 已发生的事实，例如真人输入、Presence 变化、日程到期、用户反馈 |
| Candidate | 某个 Generator 提出的“可能值得主动开口”建议 |
| Gate result | 确定性的允许、延期、降级或终止原因 |
| Score | 通过硬门控后，用于候选间排序和选择媒介的数值 |
| Attempt | 某次对候选进行评估、生成和决策的不可变审计记录 |
| Delivery | 向 conversation inbox、Web、Embedded audio 或 expression 的单独投递记录 |
| Acknowledgement | 用户已读、真人输入、明确回应或反馈 |
| Topic boundary | 用户明确要求不主动提起的话题标签 |

来源 origin 必须由服务端调用路径决定，不能继续信任请求体中的 manual_override：

| Origin | 含义 |
| --- | --- |
| system_inferred | Alia 根据时间、Presence、记忆或关系主动提出 |
| user_requested | 用户明确设定的提醒或明确要求稍后跟进 |
| user_check_now | 用户在界面点击“立即检查” |
| operator_simulation | 调试和回放，只计算、不生成、不投递 |

## 6. 目标架构

~~~mermaid
flowchart LR
    S["Signals<br/>time / activity / presence / memory / events / feedback"]
    G["Candidate Generators<br/>deterministic, no LLM"]
    Q["Candidate Store<br/>dedupe / expiry / retry"]
    C["Context Snapshot<br/>activity / presence / policy / relationship"]
    H["Hard Gates<br/>allow / defer / suppress / downgrade"]
    R["Scoring + Selection<br/>one winner per user"]
    D["Proactive Draft<br/>typed turn, may abstain"]
    P["Durable Inbox<br/>assistant message + outbox event"]
    V["Delivery Router<br/>Web hint / Embedded voice / expression"]
    F["Read + Response + Feedback"]

    S --> G --> Q
    Q --> H
    C --> H
    H --> R --> D
    D --> P --> V --> F
    F --> C
~~~

### 6.1 ProactiveCoordinator

新增一个长期运行的 ProactiveCoordinator：

- 订阅 EventBus 用于低延迟唤醒。
- 每 60 秒执行一次有界 tick，用于时间窗口、长静默和漏事件恢复。
- 每个用户同一时间只允许一个 evaluator lease。
- Rule/Scheduler 只负责 enqueue candidate，不再同步等待 LLM。
- 进程重启后从数据库恢复 pending/deferred candidate。
- EventBus lag 或丢事件不能破坏 budget、dedupe、last real interaction 和 pending candidate。

### 6.2 InteractionActivityRegistry

真人活动必须有独立事实源，不能从泛化的 ConversationTurnCompleted 猜测：

- last_user_input_at
- last_user_channel_id
- active_text_turn
- active_voice_turn
- voice_state
- current_playback
- last_real_turn_completed_at
- frontend_connected，可选

API chat、ChannelInput 和 Embedded voice ingress 都更新同一个 registry。主动轮次使用独立事件，不更新时间戳。

### 6.3 PresenceTracker

PresenceTracker 使用 SensorRegistry 的 freshness/quality 语义：

- 启动后的第一条 true 只能建立当前状态，不能产生 return。
- 至少有一次已确认 absent，之后的稳定 true 才能产生 presence_return。
- Presence capability 只表示 channel 支持 Presence，不表示用户现在在场。
- Embedded public sensor id 必须由配置或 metadata role=presence 解析，不能硬编码 presence。

## 7. Signal 契约与新鲜度

| Signal | 有效条件 | 缺失或过期时的降级 |
| --- | --- | --- |
| 真人输入 | 来自 API/Channel ingress，立即更新 | 未知时按不活跃处理，但不推断“离开” |
| Active turn | 共享 registry，更新时间不超过 5 秒 | unknown 时禁止语音主动 |
| Presence | reading age ≤ 10 秒、quality ≥ 0.7、连续一致至少 5 秒 | unknown/stale 时禁止语音；可保留非时效 inbox candidate |
| Presence return | 已确认 absent ≥ 30 分钟，再稳定 present | 无 absent 起点则不产生 |
| Device health | 最近 30 秒健康检查或活跃连接 | Embedded 不可用时降级 inbox |
| Memory follow-up | active、未过期、confidence ≥ 0.70、明确 follow_up_allowed | 不生成候选 |
| User affect hypothesis | 来自最近真人会话，最大 15 分钟 | 只用于抑制/语气；过期忽略 |
| Relationship profile | 用户可见且可清除的当前 profile | 仅用于措辞；缺失使用中性风格 |
| Event notice | 有 source id、occurred_at、expires_at 和置信度 | 过期直接终止 |
| Feedback | 已投递 attempt 上的幂等记录 | 无反馈不等于喜欢或拒绝 |

额外规则：

- AffectSnapshot 的 valence、arousal、calmness 不可作为单独触发条件。
- trust/familiarity 不可单独产生候选，也不可扩大 daily budget。
- 用户刚表达 frustration、support need、safety salience 或 minimal expression 时，只提高 interruption cost、降低表达强度或延期。
- support/safety 话题的延迟跟进必须有明确 follow-up 许可。

## 8. Candidate 数据契约

每个候选至少包含：

~~~text
candidate_id
user_id
trigger_type
origin
source_type
source_id
dedupe_key
topic_key
reason_code
reason_context_redacted
evidence_refs
occurred_at
eligible_at
expires_at
reason_strength
source_confidence
requested_delivery
status
created_at
updated_at
~~~

规则：

- reason_context 不保存完整私聊或敏感 memory 内容。
- evidence_refs 保存可回查的 ID，不把原始内容复制到 attempt。
- dedupe_key 对 active candidate 具有数据库唯一约束。
- source_id 缺失的系统候选不得进入评估。
- expires_at 必填；过期消息不能迟到播报。

推荐 dedupe key：

~~~text
time_check_in:{schedule_id}:{local_date}:{window}
presence_return:{presence_episode_id}
long_silence:{presence_episode_id}:{local_time_bucket}
memory_follow_up:{memory_id}:{memory_version}
event_notice:{event_id}
relationship_initiative:{local_date_bucket}
~~~

## 9. Trigger 类型与精确产生规则

### 9.1 time_check_in

用途：低频日常问候或用户配置的陪伴时间窗。

推荐默认：

- 沿用现有 trigger 字符串 time_check_in。
- 不创建强制默认 schedule；启用 proactive 后可提供推荐窗口供用户确认。
- 推荐窗口：08:00–10:30、18:30–21:30，使用 Server OS 本地时区。
- 同一窗口每天最多一个候选。
- 最近 30 分钟有真人输入时不产生。
- Candidate 在窗口结束时过期。
- reason_strength 默认 0.55。
- Presence fresh 时可参与语音选择；否则只允许非时效 inbox 文案。

不得生成“你终于来了”“你今天都没理我”等带负担措辞。

### 9.2 presence_return

用途：用户离开一段时间后回到设备附近。

产生条件：

1. 已确认 absent 起点。
2. absent 持续至少 30 分钟。
3. 新 presence reading age ≤ 10 秒、quality ≥ 0.7。
4. present 连续稳定至少 5 秒。
5. 再等待 30 秒；期间如果用户主动说话，则取消候选。

默认：

- Candidate 有效期 10 分钟。
- 同一 presence episode 只允许一个。
- 两次 return 主动消息至少间隔 4 小时。
- 每日本类型最多 2 次。
- reason_strength 从 0.65 起，随离开时长小幅增加，最高 0.85。
- 仅在 fresh presence 下投递，不能把 return 问候排队到数小时后。

启动后第一条 present 不算 return。Presence 抖动不得反复触发。

### 9.3 long_silence

用途：用户在场但长时间没有互动时进行非常低频的轻量陪伴。

推荐默认关闭，直到有可靠忙碌/桌面活动信号。

启用后的条件：

- Presence 持续为 true。
- 最后真人输入至少 120 分钟前。
- 无 active turn、playback、工具确认或已知严肃任务。
- 当前没有未确认的主动消息。
- 本类型当日未投递。

默认：

- 每 30 分钟最多产生一次 candidate。
- Candidate 30 分钟后过期。
- 两次 long_silence 至少间隔 6 小时。
- 每日最多 1 次。
- reason_strength 0.45。
- 默认只在 Embedded fresh presence 下使用简短语音，不做离线排队。

没有键盘、窗口或任务状态时，Presence=true 不能证明用户愿意被打扰，因此此类型必须保持保守。

### 9.4 memory_follow_up

用途：跟进用户明确允许 Alia 稍后询问的目标、计划、项目或关怀事项。

Memory 只有满足全部条件时才能产生候选：

- status=active。
- 未过 expires_at。
- sensitive=false。
- visibility 允许运行时使用。
- confidence ≥ 0.70。
- metadata.follow_up_allowed=true。
- 有 follow_up_after 或由用户明确设定的 due time。
- 没有 completed/resolved/cancelled 标记。

推荐：

- 通过 MemoryContextPack 的正常过滤路径获取摘要，禁止直接 memory.list 拼接原文。
- evidence_refs 必须包含 memory_id 和 source_event_ids。
- Candidate 默认有效期 48 小时。
- 同一 memory version 七天内最多投递一次。
- 每日最多一个 memory follow-up。
- reason_strength 0.75，并结合 importance、confidence 和 due proximity。
- care/support 类 memory 必须有明确用户许可，不能由情绪推断自动创建。

### 9.5 event_notice

用途：低风险、时效明确的环境或应用事件。

system_inferred event 必须满足：

- event type 在独立 allowlist。
- 有唯一 event_id。
- 有 occurred_at、expires_at、severity、confidence。
- 内容可以由结构化字段证明，不能让 LLM补事实。
- 对应 topic 不在用户 boundary 中。

默认：

- Candidate TTL 不超过 60 分钟。
- dedupe_key 使用 event_id。
- reason_strength 由 severity 和 usefulness 决定，范围 0.60–0.90。
- 环境事件只有 fresh Presence 且适合打断时才语音；否则 inbox。

用户明确设置的提醒使用 user_requested reminder path，不受主动模式、daily budget 和 min gap 限制，但仍遵守用户为提醒选择的静音/准确时间策略。

### 9.6 relationship_initiative

用途：非常低频、没有任务目的的陪伴式主动开场。

推荐默认关闭。启用后：

- 必须由用户显式允许 casual initiative。
- familiarity 只决定语言是否可以更自然，不能单独触发。
- 最近七天不能有 less_often、later 或主动中断反馈。
- 最近至少四小时没有真人互动。
- 没有未确认主动消息。
- 每 72 小时最多一次。
- reason_strength 0.40。
- 语音阈值单独提高到 0.82。

内容不能暗示依赖、孤独、占有或责备用户不回应。

## 10. Candidate 生命周期

~~~mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Deduplicated
    Pending --> Expired
    Pending --> Deferred
    Deferred --> Pending
    Pending --> Evaluating
    Evaluating --> Suppressed
    Evaluating --> Deferred
    Evaluating --> Selected
    Selected --> Drafting
    Drafting --> Abstained
    Drafting --> GenerationFailed
    Drafting --> Generated
    Generated --> DeliveryPending
    DeliveryPending --> Delivered
    DeliveryPending --> PartialDelivery
    DeliveryPending --> DeliveryFailed
    Delivered --> [*]
    PartialDelivery --> [*]
    Suppressed --> [*]
    Expired --> [*]
    Abstained --> [*]
    GenerationFailed --> [*]
    DeliveryFailed --> [*]
~~~

临时条件使用 Deferred，不立即永久 Suppress：

- quiet_hours：延期到安静时段结束，但不能越过 candidate expiry。
- min_gap/cooldown：延期到 next_eligible_at。
- user_active：短期延期 5 分钟。
- presence_unknown：需要语音的候选等待下一条 fresh reading。
- channel_offline：允许 inbox 的类型降级；voice-only 类型延期或过期。
- daily_budget：非时效 candidate 可延期到下一个本地日；时效 candidate 直接过期。

永久结果：

- invalid candidate
- trigger_not_allowed
- topic_boundary
- sensitive_without_consent
- deduplicated
- expired
- score_below_threshold
- generator abstained

## 11. 硬门控顺序

每个 system_inferred candidate 必须按以下固定顺序评估：

1. 字段合法性、ownership、occurred_at 与 expires_at。
2. dedupe 和 candidate 当前状态。
3. proactive.enabled。
4. trigger allowlist。
5. topic boundary、sensitive、follow-up consent。
6. quiet hours，统一使用 Server OS 本地时间。
7. 全局 snooze、later cooldown、trigger-specific cooldown。
8. 当前是否存在未确认的主动 outreach。
9. 真人 active turn、用户输入、playback、严肃任务和 interruptibility。
10. Signal freshness、quality 和 source confidence。
11. Delivery route 是否存在；语音 Presence 是否 fresh。
12. global min gap、per-trigger gap、topic repetition。
13. 本地日 delivered budget。
14. 评分阈值。
15. 数据库原子 reservation。

任何一步失败都不调用 LLM。

### 11.1 Origin 例外矩阵

| Gate | system_inferred | user_requested | user_check_now | operator_simulation |
| --- | --- | --- | --- | --- |
| 字段/ownership | 必须 | 必须 | 必须 | 必须 |
| topic boundary | 必须 | 用户本次明确指定可覆盖同 topic，但不能覆盖全局禁止 | 必须 | 仅报告 |
| enabled | 必须 | 不要求 | 不要求 | 仅报告 |
| quiet hours | 必须 | 由 reminder delivery policy 决定 | 可绕过，但只响应当前用户操作 | 仅报告 |
| Presence | 语音必须 | 按 reminder route | 当前 UI 可 inbox，无需 Presence | 仅报告 |
| active turn | 必须 | 不抢占真人 turn | 不适用 | 仅报告 |
| cooldown/gap/budget | 必须 | 不要求 | 不要求且不计自动预算 | 仅报告 |
| LLM generation | 通过后执行 | reminder 可使用模板，不强制 LLM | 可执行 | 禁止 |
| 自动投递 | 可以 | 可以 | 只返回当前调用和 inbox | 禁止 |

manual_override 字段应废弃。Scheduler/rule JSON 即使写 manual_override=true，也不能取得 user_check_now 权限。

## 12. 未确认 outreach 规则

为了避免 Alia 连续发消息：

- system_inferred 每个用户最多存在一条未确认 outreach。
- 以下任一事件视为 acknowledgement：
  - 用户打开并成功读取该主动消息。
  - 用户在对应主动会话回复。
  - 用户在任意真实 Channel 发起新互动。
  - 用户提交 later、less_often、helpful 或 never_topic。
- 仅“消息已生成”不算 acknowledgement。
- Inbox 未被看见不能自动解释为忽略。
- Voice delivered 但用户没有回应也不能直接解释为拒绝。
- seen 后 24 小时没有回应只产生很弱的 repetition penalty，不改变 relationship。

## 13. 评分与候选选择

硬门控通过后才计算 score。所有输入归一化为 0.0–1.0：

~~~text
positive =
    0.30 * reason_strength
  + 0.25 * user_relevance
  + 0.20 * timeliness
  + 0.15 * source_confidence
  + 0.10 * relationship_fit

penalty =
    0.35 * interruption_risk
  + 0.25 * repetition_penalty
  + 0.25 * recent_negative_feedback

score = clamp(positive - penalty, 0.0, 1.0)
~~~

字段约束：

- reason_strength 由 Generator 给出，不由 LLM决定。
- user_relevance 只能来自显式目标、设置、订阅或用户许可。
- timeliness 由 due/window/expiry 计算。
- source_confidence 包含 sensor quality、memory confidence 和 freshness。
- relationship_fit 最大只贡献 0.10，用于自然度，不能主导触发。
- interruption_risk 来自 active state、时间、设备和最近真人互动。
- repetition_penalty 按 trigger、topic 和相似 opening 历史计算。
- recent_negative_feedback 按同 trigger/topic 的 later、less_often、中断计算。

推荐阈值：

| 决策 | 阈值 |
| --- | ---: |
| Embedded voice | score ≥ 0.75 且 fresh Presence |
| relationship_initiative voice | score ≥ 0.82 |
| Conversation inbox | score ≥ 0.55 |
| Stay silent | score < 0.55 |

选择规则：

1. 每个 evaluator 周期最多选择一个候选。
2. score 高者优先。
3. 同分时 user_requested 优先，其次 expires_at 更早者，再其次 created_at 更早者。
4. 相同 topic 的候选只保留最强者，其余标记 deduplicated/superseded。
5. 不把多个无关理由拼成一条消息。
6. 未选中的候选保持 pending/deferred，但必须受 expiry 约束。

## 14. 情感与关系的职责

### 14.1 可以影响

- 语气：中性、温暖、轻松、关怀。
- 长度：用户偏好简短时缩短。
- 表达强度：动作、音量、语速和打扰感。
- relationship_initiative 的轻微 relationship_fit。
- frustration、interaction load 较高时提高 interruption_risk。

### 14.2 不可以影响

- 不能绕过任何硬 gate。
- 不能扩大 budget。
- 不能因为 trust 高就增加发送次数。
- 不能因为 valence 低就推断用户悲伤。
- 不能把用户沉默解释为关系拒绝。
- 不能把主动 prompt 自己产生的 appraisal 写回用户关系状态。

### 14.3 内容措辞

允许：

- “前面你提到那件事，如果现在想聊，我在。”
- “你之前希望我今天再问一下，进展还顺利吗？”
- “如果现在不方便，我们晚点再聊也可以。”

禁止：

- “我知道你现在一定很难过。”
- “你已经很久没有理我了。”
- “我一直在等你回来。”
- “你不回应让我很担心。”

## 15. ProactiveTurnContext

不能继续把内部 prompt 伪装成用户消息。推荐为 Pipeline 增加 typed turn：

~~~text
ProactiveTurnContext {
    attempt_id
    candidate_id
    trigger_type
    origin
    reason_code
    evidence_refs
    selected_memory_context
    policy_decision
    score_breakdown
    affect_snapshot
    relationship_profile
    delivery_plan
}
~~~

Proactive turn 应复用：

- Persona
- 专用会话历史
- 已筛选 MemoryContextPack
- LLM provider
- TTS
- Expression planning
- Trace

Proactive opening 必须跳过：

- observe_user_affect_for_turn
- user message persistence
- user memory capture
- exact/semantic cache read写
- Skill match
- 默认 Tool loop

推荐主动开场完全禁用工具。用户回应后进入普通 turn，届时恢复 Skills、Tools 和现有 confirmation。

Proactive completion 发布独立事件，不能冒充真人 ConversationTurnCompleted。

## 16. Draft 生成契约

LLM 只负责“怎么说”，不负责“是否满足硬条件”。推荐结构化结果：

~~~text
decision: deliver | abstain
text: string
tone: neutral | warm | light | caring
invitation: none | optional_reply
reason_consistency: boolean
~~~

输出约束：

- 默认 1–2 句。
- 最多一个问题。
- Voice 目标约 12 秒内；中文建议不超过 80 字，其他语言不超过 240 个字符。
- 不提 policy、score、sensor、memory id 或内部推断。
- 不声明用户当前心情。
- 不引入 evidence 中不存在的新事实。
- 必须允许用户不回应。
- 生成结果再次执行 topic boundary 和长度校验。
- decision=abstain 时不投递、不消耗预算。

Fallback：

- time_check_in、presence_return 可以使用本地化安全模板。
- memory_follow_up、event_notice 生成失败时不使用泛化模板，避免错误引用事实。
- LLM 总超时建议 8 秒；超时后按 generation_failed 结束，不阻塞 Scheduler/Rule loop。

## 17. Delivery 逻辑

### 17.1 Delivery 是多条 receipt

一次主动消息至少可能产生：

| Medium | delivered 的定义 |
| --- | --- |
| conversation_inbox | assistant message 与 attempt 关联事务提交成功 |
| websocket_hint | ProactiveMessageAvailable 已发布；仅提示，不是可靠投递事实 |
| embedded_audio | TTS 上传及明确播放确认成功 |
| embedded_expression | expression execution receipt 成功 |

Attempt 的 generated、inbox delivered、voice spoken、read 和 feedback 必须分离。

### 17.2 推荐投递顺序

1. 生成前选择真实 Channel 和能力快照。
2. 生成完成后再次检查 active turn、Presence、expiry 和 lease。
3. 在事务中写 assistant message、attempt、inbox delivery 和 outbox event。
4. 提交后发布 ProactiveMessageAvailable。
5. 如果 DeliveryPlan 包含 Embedded：
   - 轻量 pre-speech attention expression。
   - TTS/audio。
   - speech/post-speech expression。
   - 分别保存 receipt。
6. 只有 embedded_audio delivered 才能称为 spoken。
7. Voice 失败但 inbox 成功时，整体结果为 partial_delivery。

### 17.3 Channel 选择

- 首选最后一个真实用户互动 Channel。
- 若其为健康的 Embedded 且 Presence fresh，可选择 voice。
- 否则选择唯一健康、支持 voice_output + presence 的 Embedded。
- 多个候选 Embedded 时必须使用持久化 preferred_channel_id，不能选“第一个”。
- Web 当前没有常驻可推送 Channel；conversation inbox 是可靠事实，WebSocket 只是在线提示。
- 系统通知当前没有 expo-notifications 依赖，延期处理。

### 17.4 失败与重试

- Inbox 写入失败：Attempt delivery_failed，不增加预算。
- Inbox 成功、Embedded 失败：保留消息，不重复生成。
- 明确发生在播放开始前的连接失败，可在 candidate expiry 内最多重试一次。
- 播放结果不确定时标记 outcome_unknown，禁止自动重复播报。
- 过期 check-in、return greeting 不得迟到播报。
- 用户输入出现时立即取消尚未开始的 voice delivery。

## 18. Read、Response 与 Feedback

Read 和 Feedback 独立于 delivery outcome。

| 用户行为 | 状态效果 | 频率效果 | 关系效果 |
| --- | --- | --- | --- |
| 打开主动会话并加载消息 | seen_at | 清除对应 outstanding outreach | 无 |
| 在主动会话回复 | responded_at | 允许后续按正常 gap 评估 | 不自动推断正负 |
| later | feedback=later | 全局 snooze 默认 180 分钟 | 无 |
| less_often | feedback=less_often | 同 trigger frequency level +1，每 attempt 仅一次 | 无 |
| helpful | feedback=helpful | 同 trigger 产生弱正偏好，不能扩大硬 budget | 无直接变化 |
| never_topic | feedback=never_topic | 写 topic boundary，取消同 topic pending candidates | 无 |
| barge-in | delivery interrupted | 短期 60 分钟 cooldown | 无 |

规则：

- Feedback 请求必须幂等。
- Feedback 不再覆盖 attempt 的 generated/delivered/failed 状态。
- 只允许对已生成并至少 inbox delivered 的 attempt 反馈。
- 不能对 candidate 或 suppressed attempt 显示用户反馈按钮。
- mark-read 只清除实际已读范围，不能把所有 unread 一次清零。
- less_often 应按 trigger 存储；不能永久全局累加且无法恢复。
- 新增 UI 重置频率偏好的入口。

## 19. 时间、预算与频率

当前是单机单用户产品，推荐首期统一使用 Server OS 本地时区，不新增时区依赖：

- quiet hours
- local date budget reset
- check-in windows
- scheduler proactive time interpretation

如果未来 Server 与用户跨时区，再升级为显式 IANA timezone。

保留现有兼容默认：

- enabled=false
- quiet_hours=23:00–08:00
- daily_budget=4
- min_gap_minutes=90
- cooldown_after_reject_minutes=180

预算定义改为：

- 只统计成功持久化、用户可见的 system_inferred conversation inbox delivery。
- generation failed、abstain、suppressed、expired 不计预算。
- Embedded voice 是同一 outreach 的附加 delivery，不重复计数。
- user_requested reminder、user_check_now、operator_simulation 不计自动预算。
- 每个用户同一时间只能 reservation 一个 budget slot。
- 如果事务失败或 Candidate 过期，释放 reservation。

less_often 可以把某个 trigger 的有效预算降到 0；不能像当前实现一样强制至少 1。

## 20. 持久化模型提案

本节涉及数据库 schema，必须在本设计获批后单独确认迁移。

### 20.1 proactive_candidates

新增候选表，保存 Candidate 契约、状态、dedupe、eligible/expiry、source refs 和 lease。

关键索引：

- user_id + status + eligible_at
- user_id + expires_at
- active 状态下 user_id + dedupe_key 唯一

### 20.2 proactive_attempts

保留现有表并增加：

- candidate_id
- phase
- decision
- score
- score_breakdown
- gate_results
- context_snapshot_redacted
- generation_started_at / generated_at
- prompt_version
- error_code

旧 status 字段提供兼容映射，前端迁移完成后再移除 feedback 覆盖语义。

### 20.3 proactive_deliveries

每个 attempt、medium 一条：

- medium
- channel_id
- status
- idempotency_key
- started_at
- delivered_at
- outcome_unknown
- receipt
- error_code

### 20.4 proactive_feedback

独立保存：

- attempt_id
- user_id
- kind
- topic_key
- applied_at
- idempotency_key

### 20.5 proactive_user_state

扩充或重命名字段：

- local_budget_date
- delivered_today
- reserved_today
- snoozed_until
- last_real_interaction_at
- last_outreach_at
- outstanding_attempt_id
- preferred_channel_id
- evaluation_lease_until
- trigger_preferences JSONB 或独立表

专用主动会话应在第一次成功生成消息时创建；GET status 保持只读。

## 21. API 与实时事件

保留现有兼容入口：

- GET /api/v1/proactive/status
- POST /api/v1/proactive/check
- POST /api/v1/proactive/attempts/{id}/feedback
- action type proactive_check

语义调整：

- POST /proactive/check 的 user_check_now 由 HTTP handler 赋予，忽略客户端 manual_override。
- scheduler/rule 的 proactive_check 只 enqueue candidate 并快速返回 candidate_id。
- 未知 trigger 返回 400，不再转成 time_check_in。
- unsupported feedback 返回 400，attempt not found 返回 404。

推荐新增：

- GET /api/v1/proactive/attempts?cursor=&limit=
- GET /api/v1/proactive/attempts/{id}
- POST /api/v1/proactive/read
- POST /api/v1/proactive/snooze
- POST /api/v1/proactive/simulate，仅 admin/debug、无副作用
- POST /api/v1/proactive/attempts/{id}/retry-delivery，仅 debug

推荐新增 ServerEvent：

- ProactiveCandidateCreated
- ProactiveDecisionUpdated
- ProactiveMessageAvailable
- ProactiveDeliveryUpdated
- ProactiveFeedbackRecorded

事件必须携带 user_id、attempt_id、conversation_id、origin、outcome，并能被 WS 用户过滤。主动事件不得再次触发通配 Rule 形成递归。

## 22. 可解释性与回放

每次 Attempt 记录：

- trigger_type、origin、source refs
- Candidate 时间和 expiry
- 每个硬 gate 的 pass/defer/block
- score breakdown
- selected delivery route
- 使用的 memory ids，不记录原文
- affect/relationship snapshot 的必要派生值
- prompt version
- generation decision
- delivery receipts
- read/response/feedback

用户可见解释使用自然原因：

- “你允许我今天跟进这个目标。”
- “你回到设备附近，并且当前不在安静时段。”
- “这次没有开口：你刚刚在说话。”

调试解释可以显示 reason code 和 score，但不能显示隐藏 prompt、敏感 memory 原文或完整用户私聊。

simulate/replay 必须支持：

- 固定 Clock。
- 指定 local time。
- 指定 Presence/activity snapshot。
- 指定 Candidate。
- 返回 gates、score、route 和 would_deliver。
- 不写 message、不消耗 budget、不调用 LLM。

## 23. 并发、事务与恢复

最低正确性要求：

1. 每用户使用数据库行锁、advisory lock 或可过期 lease。
2. Gate、dedupe、budget reservation 和 attempt 创建在同一事务。
3. 同一用户最多一个 Drafting/DeliveryPending。
4. Message、inbox delivery、attempt outcome 和 outbox event 在同一事务。
5. 进程启动时扫描过期 lease：
   - Drafting 超时转 generation_failed。
   - DeliveryPending 超时根据 receipt 转 failed 或 outcome_unknown。
   - 释放 budget reservation。
6. Rule/Scheduler action 在 action registry 完整注册后才启动循环。
7. Rule/Scheduler 不同步 await LLM，避免阻塞全局 action loop。
8. 所有生成、TTS、Channel RPC 都有总 timeout。
9. EventBus 只负责唤醒；数据库是候选、预算和投递事实源。

## 24. 分阶段实施建议

### Phase 0：正确性隔离

- 引入 ProactiveTurnContext。
- 停止把内部 prompt 当用户输入。
- 分离 generated、delivered、spoken、feedback。
- 未知 trigger 返回错误。
- 修复 action 注册顺序。
- 建 fake Clock 和核心 gate 单测。

### Phase 1：Candidate 与决策

- Candidate store、dedupe、expiry、lease。
- InteractionActivityRegistry、PresenceTracker。
- time_check_in、presence_return、明确许可的 memory_follow_up。
- 完整硬 gate、评分、simulate/replay。
- 暂时只 inbox，不做 Embedded voice。

### Phase 2：可靠 Inbox 与前端

- 事务化 assistant message + outbox。
- ProactiveMessageAvailable WS。
- Runtime/导航 badge、实时刷新、read API。
- Feedback 幂等与 never_topic。

### Phase 3：Embedded Voice 与 Expression

- 真实 Channel 解析。
- Fresh Presence 与 busy recheck。
- TTS、expression receipt、barge-in。
- partial delivery 和 outcome_unknown。

### Phase 4：体验学习

- per-trigger less_often/helpful。
- long_silence 灰度。
- relationship_initiative 显式 opt-in。
- 体验样本、回放和长期人工验收。

每个 Phase 都需要独立用户确认；不能把全部范围一次性实现。

## 25. 测试与验收矩阵

### 25.1 Unit

- 所有合法/未知 trigger。
- Quiet hours 普通、跨午夜、边界、空列表、非法值。
- 本地午夜 budget reset。
- 每个硬 gate 的优先顺序。
- Origin 例外矩阵。
- Score 公式、阈值和稳定 tie-break。
- Presence fresh/stale/low quality/future timestamp/debounce。
- Candidate expiry、dedupe、coalescing。
- Feedback 幂等和 per-trigger frequency。

### 25.2 PostgreSQL integration

- 20 个并发 candidate、budget=1，最多一个 reservation/delivery。
- 并发首次状态初始化，只产生一份 state。
- 同一 dedupe key 只产生一个 active candidate。
- 事务任一步失败不产生孤立 message/attempt。
- 进程重启恢复 stale lease。
- Inbox delivery 与 outbox exactly-once。
- Feedback 重放不重复改变偏好。

### 25.3 Pipeline

- 内部 prompt 不产生 user appraisal、relationship gain 或 user memory capture。
- Proactive turn 不读写普通 cache，不 match Skill，不执行 Tool。
- 只使用经过 MemoryContextPack 过滤的 evidence。
- sensitive/private/expired memory 不进入 prompt、trace 或 preview。
- Proactive completion 不更新 last real interaction。
- LLM abstain 不写消息、不计预算。

### 25.4 Trigger integration

- Scheduler → time candidate → gate → inbox。
- Sensor absent→present → debounce → candidate。
- 重复 presence=true 不重复触发。
- Memory follow-up 只处理明确许可且未完成的 memory。
- EventBus lag 后 tick 能从持久状态恢复。
- 宽泛 Rule 不因 proactive internal event 递归。

### 25.5 Delivery

- Inbox 成功前不得标记 delivered。
- 无 Embedded 时完整 inbox-only。
- Fresh Presence + healthy Embedded 才允许 voice。
- TTS 成功才标记 spoken。
- TTS 失败仍保留 inbox，并记录 partial_delivery。
- Expression 使用真实 capability，并验证 pre/speech/post 顺序。
- 用户输入抢占 Drafting 和 voice。
- outcome_unknown 不自动重复播报。

### 25.6 Frontend

- WS 到达后刷新 badge、attempt 和 conversation messages。
- 打开会话只 mark-read 已加载范围。
- candidate/suppressed 不显示 feedback。
- Feedback 重复点击保持幂等。
- 中/英/日文案完整。
- typecheck 和 build:web 通过。

### 25.7 Definition of done

首个可用版本必须同时满足：

- 至少一个真实自动 trigger，不依赖手动 API。
- Gate 被阻止时零 LLM 调用。
- 同一事件不会重复生成或投递。
- 主动内部 prompt 不污染用户 affect/relationship。
- 用户正在互动时不会被主动消息抢占。
- 实际投递状态与 generated/spoken 命名一致。
- 用户可查看“为什么说/为什么没说”。
- later、less_often、helpful、never_topic 的效果可复现。
- 重启、超时和并发不会突破预算或产生永久 candidate。

## 26. 兼容性要求

实现时保留：

- 现有三个 proactive API 路径。
- 现有 proactive_check action type。
- 现有七个 core.policies.proactive.* setting。
- 现有三个 trigger 字符串。
- 默认 disabled、23:00–08:00、4/day、90 分钟 gap、180 分钟 cooldown。
- 每用户专用主动会话与标题“Alia 主动陪伴”。
- suppressed 不调用 LLM。
- 普通 Tool confirmation 行为不被修改。
- 用户 ownership/auth。

旧 status 值 candidate/suppressed/spoken/failed/feedback 可以在兼容层继续返回，但内部必须先拥有准确的 phase/outcome/delivery 字段；前端迁移后再废弃含混状态。

## 27. 需要产品所有者审查的决策

以下是项目经理推荐默认，请逐项批准或修改：

1. 自动首期只启用 time_check_in、presence_return、明确许可的 memory_follow_up。
2. long_silence 与 relationship_initiative 完成实现但默认关闭。
3. 主动开场完全禁用工具；用户回应后恢复正常工具能力。
4. daily budget 只统计成功写入 conversation inbox 的 system_inferred outreach。
5. user_check_now 和明确提醒不消耗自动预算。
6. 当前单机版本统一使用 Server OS 本地时区。
7. Embedded voice 要求 Presence age ≤ 10 秒、quality ≥ 0.7、稳定 5 秒。
8. Presence return 要求离开至少 30 分钟，回归后等待 30 秒，候选 10 分钟过期。
9. long_silence 若未来启用，默认 120 分钟、每天最多一次。
10. 一个用户最多一条未确认主动 outreach。
11. 新增 never_topic feedback。
12. 新增 Candidate、Delivery、Feedback 持久化结构和数据库迁移。
13. 先完成 inbox/WS，再接 Embedded voice/expression。
14. 系统通知和公网推送继续延期。

## 28. 审查后的下一步

如果以上 14 项获批，下一轮先形成 Phase 0 + Phase 1 的文件级实施合同，再分派：

- Runtime/Persistence agent：Candidate、事务、lease、migration。
- Signal agent：Activity、Presence、time/memory generators。
- Pipeline agent：ProactiveTurnContext、情感隔离、Draft。
- Review/Test agent：并发、隐私、状态机与回归。

主代理负责接口整合、数据库/API 范围确认、完整测试和最终验收。未获批准前不修改生产逻辑。
