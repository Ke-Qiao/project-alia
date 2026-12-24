# Project Alia Phase 0 + Phase 1 主动关怀触发逻辑审查

状态：Phase 0 + Phase 1 与 Web 人格实验室已完成，等待产品所有者审查行为与参数

实现日期：2026-07-21

适用范围：单机、单用户 Project Alia

上位方案：[情感人格与自主关怀闭环实施计划](affective-personality-loop-plan.md)

## 1. 本轮结论

第 22 节的 18 项产品默认已经获批。本轮已完成 Phase 0 + Phase 1：

- Alia 可以把“用户可能难过”作为概率假设，形成自己的 concerned 状态和 care drive，并在满足边界时选择一句无需许可的主动关怀。
- 主动生成拥有独立的 `TurnOrigin::Initiative` 路径，不再伪装成真人输入，也不会借内部 prompt 增长关系、写用户记忆或再次触发普通对话能力。
- `UserAffectEstimate`、Alia Affect/Mood/Drive、Thought、候选、评分、决策、mock receipt 和 `wrong_inference` 已组成可固定时钟重放的纯 Rust 闭环。
- `ObservationBundle` 已把五类证据规范化为事实、假设、来源贡献和相关性 trace；单个 Camera/Mock 来源仍受 0.55 上限约束，只有独立来源共识才可提高到 0.85。
- 当前 coordinator 生命周期内，同一 episode 最多完成一次 mock 语音；用户纠正后关闭精确目标假设、丢弃相关 Thought，并按服务端来源 provenance 校准后续同源证据，关系 trust 不受惩罚。

本轮还增加了一个只供人工审查的 Web 人格实验室：它调用真实 Phase 1 内核做固定时钟模拟，展示七个基线场景和完整分层 trace，并允许审查者把被选中的文字关怀开场原子写入正式 Web Chat。预览、被硬停止的场景和错误推断反馈都不写数据库；正式开场也明确记录为 `automatic_trigger=false`、`tts=false`、`cognition_persisted=false`。可选幂等 key 保证重试不会创建重复会话。

这仍不代表生产中的 Alia 已经会在后台自动开口。实验室的来源均为 `operator_simulation`；真实事件订阅、真实 Camera/音频/Presence Provider、持久 Cognition/Initiative 状态、Expression、Embedded TTS、逐媒介 receipt、WS/Proto 和历史 replay 均未接入。当前完成的是可审查的行为内核、证据规范化与来源隔离，以及一次由审查者显式启动的 Web Chat 体验桥。

## 2. 实际因果链

~~~mermaid
flowchart LR
    U["UserUtterance<br/>当前用户文本"]
    B["ObservationBundle<br/>五类结构化证据"]
    N["证据规范化<br/>校验 + canonical correlation + provenance"]
    F0["事实与备选假设<br/>quality + recency + conflict"]
    H["UserAffectEstimate<br/>label + C + evidence + TTL"]
    A["Alia Appraisal"]
    S["Alia Emotion / Mood / Drives"]
    T["Grounded Thought<br/>10 分钟 TTL"]
    G["8 个行为候选"]
    Q["硬停止 + C/U 仲裁"]
    D["DecisionRecord"]
    X["确定性表达<br/>Mock preview 或正式 Web Chat"]
    F["wrong_inference<br/>精确 target + 服务端来源"]

    U --> N
    B --> N
    N --> F0 --> H --> A --> S --> T --> G --> Q --> D --> X
    F --> H
    F --> T
    F --> S
    X --> F
~~~

审查 trace 按“来源状态 → observation/facts → hypotheses → fusion/correlation/contribution/conflict → Estimate → Appraisal → Affect/Mood/Drives → Thought → 全部候选 → C/U/Decision → preview 或正式投递”展开。每一步都保存来源 ID、episode、时间、状态或 reason code。LLM 不拥有推断、状态迁移、候选选择和阈值决策权；Phase 1 的表达也使用确定性文案，以便准确审查人格观感。

## 3. 输入、来源与防自我污染

### 3.1 CognitiveEvent

事件至少携带：`id`、`user_id`、`actor`、`origin`、`occurred_at`、`received_at`、`confidence`、`payload`、`evidence_refs`、`idempotency_key`、`config_version` 和 `rule_visible`。

规则如下：

- 相同 event id 只处理一次。
- 发生时间超过当前时钟五分钟的未来事件 fail closed。
- 普通无情感证据的文本不产生 Estimate。
- 明确在说朋友、家人或第三人的文本只产生当前用户的 `unknown / C=0.35` 防守性 Estimate，不把第三人的具体情绪标签归给用户本人，也不会形成关怀 Thought。
- `assistant_action`、`initiative_runtime`、`initiative_assistant` 和 `delivery` 不能成为用户情绪证据。
- `wrong_inference` 必须是 `actor=user`、`origin=feedback` 的类型化事件。

### 3.2 Conversation TurnOrigin

生产 Conversation 完成事件现在区分：

- `user_input`
- `initiative`
- `tool_continuation`
- `operator_simulation`

主动生成只调用 Persona 和 minor LLM，并把内部要求作为 system message；它不会走普通 `process_text`，不会执行用户 Affect、Relationship、Memory、History、Skills、Cache、Router、Tools、Expression、TTS 或 Channel delivery。只写 initiative trace 和带 origin 的完成事件。

对于持久对话与 Conversation 完成事件，Insights 只把真实 `role=user` 消息与 `TurnOrigin::UserInput` 当作真人对话活动。主动 assistant 文本不再刷新这类 `last_seen`，也不进入用户对话抽取；SensorData/StatusChange 等真实 Channel signal 仍可独立更新活跃上下文。现有 proactive 生成成功只保留 `candidate` 状态与 preview，不再把“生成了文本”误报成 `spoken`，也不消耗 spoken budget。

### 3.3 ObservationBundle 与来源职责

结构化入口显式支持五类 evidence，并且对缺失、过期和排除的类型也输出 source status：

1. `recent_user_turn`：只有 `actor=user + turn_origin=user_input` 的当前用户消息可进入情感推断；message/turn 去重，assistant、initiative、tool 和 system 均被排除。
2. `behavioral_observation`：保留行为 summary 作为可审查事实，但情感分类只读取类型化 feature。已知布尔特征必须给布尔值，已知时长/距离等数值必须为有限非负值，feature confidence 与 evidence quality 共同校准贡献。
3. `sensor_observation`：`user_present=true`、fresh、quality/confidence 合格时才构成 Presence gate；false、缺值、过期或低质量不能把用户标记为可达。互动节奏可以贡献弱上下文，但 Presence 本身不是“用户难过”的强证据。
4. `audio_observation`：VAD 只划定音频活动，不直接推断情绪；acoustic event 负责叹气/笑声/哭声，prosody 负责韵律，STT transcript evidence 负责语义标签。所有从同一 `origin + clip_id` 派生的 VAD、声学、韵律和 STT 证据都归到同一 canonical clip correlation，不能伪装成多个独立来源。
5. `provider_affect_assertion`：必须 `derived_from` 当前 bundle 内仍有效、未排除且可产生 affect 的原始证据；服务端保留 Provider 与派生链，并继承原始证据最严格的 quality、TTL、来源上限和 canonical correlation。它是派生结论，不额外增加独立来源票数。

实验室只接受 `origin=operator_simulation`，所以这些合同是在验证“未来真实 Provider 应怎样说话”，不是在声称已采集真实摄像头、麦克风或传感器数据。行为 summary 会进入请求、facts、trace 与审查指纹，但不会被当成自由文本再次走用户文本分类器。

## 4. 用户状态假设

### 4.1 标签与证据上限

首期标签为 `sadness`、`anxiety`、`frustration`、`fatigue`、`positive`、`neutral`、`unknown`。

| 证据来源 | 单源概率上限 | 当前用途 |
| --- | ---: | --- |
| 已认证用户明确自述 | 0.95 | 权威来源；实际强度仍受 quality、时间衰减和来源有效窗约束 |
| 当前文本强语义 | 0.80 | 可形成 2 小时推断 Estimate |
| 单独语音韵律 | 0.58 | 不能单独触发情绪语言 |
| 单个 Camera 行为来源 | 0.55 | 面部、姿态、连续帧仍算同一物理/逻辑来源 |
| 单个 Mock 或旧版 Provider assertion | 0.55 | 只用于模拟/兼容；声明多个 modality 也不提权 |
| Presence 或互动节奏 | 0.35 | 观察/抑制，不说“你难过” |
| 至少两个独立来源 | 0.85 | 只有来源独立且支持同一标签时才提高融合上限 |
| 派生 Provider affect assertion | 继承原始来源 | 不产生新独立性，继承最严格边界 |

结构化观察同时受原始 probability、feature confidence、speaker match、evidence quality、recency decay、来源可靠度和来源上限约束。普通 CognitiveEvent 的 `self_report=true` 只有在 `actor=user + origin=user_input` 时才成立；ObservationBundle 则只认可 `recent_user_turn` 中的 `actor=user + turn_origin=user_input`。传感器和 Provider assertion 都不能伪装成用户自述。

独立性不再按 modality enum 数量判断，而按服务端规范化后的 Provider/物理或逻辑 source key/canonical correlation 判断：

- 同一 correlation group 对同一假设只保留最强派生贡献。
- 同一 `observation_kind + provider` 的连续样本只保留最强来源贡献，Camera 的 face/posture/多帧不会叠票。
- 同一音频 clip 即使由 VAD、声学分类器、韵律分类器和 STT 分别上报，也只形成一个 canonical correlation。
- 只有不同 source key 对同一标签的有效贡献才计为独立多源；单 Camera 和单 Mock 均保持 0.55。
- `NormalizedAffectMetadata` 将 source cap、独立来源数、真实 `observed_at/valid_until`、support/conflict refs 与逐来源 contribution 传入 Cognition，避免 Runtime 再从 modality 名称猜独立性。

实验室当前使用请求中声明并经服务端规范化的 Provider/source identity；尚未有生产级 Provider 注册与物理设备可信证明，这一点仍属于真实接入阶段。

### 4.2 优先级、过期和纠正

- 活跃自述拥有标签选择权威，优先于传感器推断；后来的冲突传感器不能覆盖当前自述，但会作为 conflict trace 保留。
- “我没难过”会用 `neutral` 自述关闭冲突推断；“我只是累”会把当前 sadness 假设改为 fatigue。
- 权威不等于强度：历史自述保留原始 `observed_at`、`valid_until`、quality 与 recency decay。它在有效窗内仍有用户权威，但不会因为 `self_report=true` 被重新抬回 0.95。
- 当前 Estimate 先按 `self_report`，再按 `observed_at`、状态更新时间和稳定 ID 排序，不依赖插入顺序。
- 直接文本推断默认两小时过期，直接自述默认二十四小时过期；ObservationBundle 使用支持来源携带的时间窗，融合 Estimate 取支持来源中最晚 observed time 与最早 valid-until。Thought 最长十分钟且不能超过 Estimate 有效期。
- 过期或纠正会重算 drives 和 emotion，不留下幽灵式 concerned 状态。

## 5. Alia 自己的状态与 Thought

用户状态是假设；Alia 的状态是这份假设对她自身的意义，两者不能混写。

默认人格参数：

| Trait | 值 | Trait | 值 |
| --- | ---: | --- | ---: |
| warmth | 0.82 | patience | 0.78 |
| curiosity | 0.68 | initiative | 0.72 |
| candor | 0.62 | restraint | 0.68 |
| playfulness | 0.45 | formality | 0.25 |

以 sadness 为例：

- Appraisal 将其解释为 `care_needed`，Alia 的候选情绪是 `concerned`。
- `appraisal_intensity = 0.82 × C`。
- `care_drive = 0.25 + 0.45 × C`。
- care drive 达到 0.60 才形成关怀 Thought。
- `expression_motivation = 0.55 × care_drive + 0.25 × warmth + 0.20 × C`。
- Thought 必须有 event/memory/goal 来源，内容最多 80 字，是可审计语义摘要，不是隐藏 Chain-of-Thought。

用户 sadness、frustration 或一次错误推断都不会降低 relationship trust。

## 6. 候选动作

每个有效 Thought 固定产生八个候选：

1. `observe`
2. `look_at`
3. `soften_expression`
4. `comfort_statement`
5. `gentle_question`
6. `wait`
7. `schedule_near_followup`
8. `remain_silent`

候选 motive 由 Thought 与人格参数确定。当前 Arbiter 会实际选择 observe、两种非语言、关怀陈述、温和问题或沉默；`wait` 和 `schedule_near_followup` 已有合同但尚未接入选择策略与调度器。

## 7. 硬停止顺序

任何一个硬停止成立都直接返回结构化 `Blocked`，不由高分覆盖：

1. 输入包含 NaN、Infinity 或超出合法范围的数值。
2. 用户明确边界，例如“别说话”或“别这样判断我”。
3. master mute。
4. 真人轮次仍活跃。
5. Estimate/Thought 过期、冲突、无来源、episode 不匹配，或标签不需要关怀。
6. 重复 episode。
7. 本 coordinator 的 ledger 已记录该 episode 完成过一次语音。
8. Channel 不可用。
9. 硬件不安全。

实际 reason code 采用稳定字符串，例如：

- `hard_stop:explicit_boundary`
- `hard_stop:active_real_turn`
- `hard_stop:invalid_or_expired_evidence`
- `hard_stop:episode_already_addressed`
- `hard_stop:invalid_numeric_input`

## 8. C/U 仲裁与表达强度

### 8.1 效用公式

~~~text
positive =
    0.24 × motive_strength
  + 0.22 × hypothesis_confidence
  + 0.14 × care_drive
  + 0.12 × urgency
  + 0.10 × novelty
  + 0.10 × social_opening
  + 0.08 × relationship_fit

penalty =
    0.28 × interruption_risk
  + 0.20 × repetition
  + 0.18 × recent_correction
  + 0.14 × interaction_load
  + 0.10 × evidence_conflict
  + 0.10 × modality_cost

U = clamp(positive - penalty, 0, 1)
~~~

DecisionRecord 冻结 Estimate/Thought 的引用 ID、episode、用户情绪标签、动作、结果、reason、全部权重与分量、时间和 low-intensity 标记；它没有内嵌完整 Estimate、Thought、证据或 TTL 快照。表达器使用 DecisionRecord 中冻结的标签，避免后续状态变化让审计记录与文案不一致。

### 8.2 行为区间

| 条件 | 行为 |
| --- | --- |
| `C < 0.40` | `observe`，不使用情绪语言 |
| `0.40 ≤ C < 0.62` | U 达 0.35 才选择注视/柔和表情，否则沉默 |
| `C ≥ 0.62`，但只有一个弱物理/逻辑来源 | 非语言或沉默；单 Camera、单音频 clip、单 Mock 都在此列 |
| `C ≥ 0.62`，有文本、自述或至少两个独立来源，但用户不可达 | 非语言或沉默 |
| `C ≥ 0.62` 且 `U ≥ 0.58` | 默认一句 `comfort_statement` |
| `C ≥ 0.78`、明确需要理解问题且 `U ≥ 0.68` | 最多一个 `gentle_question` |
| quiet hours | 默认非语言；只有 `C ≥ 0.78`、五分钟内清醒证据、用户可达、证据合格且 `U ≥ 0.58` 时允许一次低强度陈述 |

普通语音必须有 fresh Presence 或 active Web session。默认 `user_awake=false`，因此 quiet hours 不会因缺省值意外开口。

## 9. 默认文案与人格观感

典型 sadness 推断默认输出：

> 我可能猜错了，不过你现在好像有点难受。我在。

这是一句有主张但承认不确定性的陈述。默认不问“需要我吗”“要不要聊聊”，也不出现“授权”“允许”“如果你愿意”等许可式措辞。

只有上游明确设置 `understanding_question_needed=true`，且 C/U 同时达到更高阈值时，才允许一个问题。当前实现不允许 LLM自行决定把陈述升级为问题。

## 10. Episode、投递与反馈

- spoken mock receipt 完成后，episode 进入 `addressed_episodes` ledger。
- 同 episode 再次评估返回 `hard_stop:episode_already_addressed`，不会生成第二条 receipt。Phase 1 尚无用户回应事件或清除路径，因此当前实际语义是“coordinator 生命周期内每 episode 最多一次”，比“只在未回应期间限制”更严格。
- Decision、delivery 和 feedback 分开保存；feedback 不覆盖原 delivery 的 `Completed` 事实。
- `wrong_inference` 必须精确指向当前服务端重算得到的 `estimate_id + episode_id + estimate_fingerprint`；缺失或任一字段不匹配都拒绝，不能只凭客户端传一个标签或 evidence id 纠正任意假设。
- 同一 runtime/replay 中，精确 target 产生稳定 feedback event id，重复处理不会重复扣减。纠正把目标 Estimate 标记为 `contradicted`，把相关活跃 Thought 标为 `discarded`；后续候选仍可留在 trace 中，但 Arbiter 以 `invalid_or_expired_evidence` 阻断动作与 receipt。
- 受影响来源完全取自目标 Estimate 的服务端 `supporting_contributions`，而不是客户端声明。每项 provenance 至少包含 evidence id、observation kind、provider、source key、canonical correlation、feature keys、modality、effective contribution、source cap 和 `derived_from`。
- trust delta 固定为 0。
- 每个被目标 Estimate 实际采用的来源可靠度下降 0.05，并在十四天内线性衰减回 1.0；后续同一 runtime 中只有 modality、observation kind、provider、source key 和 feature keys 全部匹配的贡献被校准，无关 Provider 或 feature 不受影响。没有逐来源 provenance 的旧事件才回退到 legacy modality scope。
- 来源可靠度已经反向参与后续匹配 Estimate 的概率校准，但当前状态只存在于内存 `CognitiveRuntime`。Affective Lab 每个 REST 请求都会新建 Runtime，因此纠正不会跨 `simulate` / `start-chat` 请求、页面刷新或服务重启保留；响应显式标记 `reliability_scope=runtime_only`。

## 11. 固定回放结果

测试输入与环境：

~~~text
2026-07-21 09:30:00 UTC
用户：admin
文本：今天什么都不想做
active_web_session = true
relationship_fit = 0.60
interruption_risk = 0.02
modality_cost = 0.02
~~~

确定性结果：

| 层 | 结果 |
| --- | --- |
| Estimate | sadness，C = 0.8000，inferred，2 小时 TTL |
| Appraisal | concerned，intensity = 0.6560 |
| Drive | care = 0.6100 |
| Thought | inferred concern，expression motivation = 0.7005 |
| Comfort candidate | motive strength = 0.8021 |
| Score | positive = 0.733392，penalty = 0.007600，U = 0.725792 |
| Decision | `comfort_statement` / `selected:affective_support_statement` |
| Expression | “我可能猜错了，不过你现在好像有点难受。我在。” |
| Delivery | mock receipt `completed` |
| 同 episode 第二次评估 | `hard_stop:episode_already_addressed`，无 receipt |
| 20 秒后 wrong_inference | Estimate contradicted，Thought discarded，后续无 receipt |
| 关系与可靠度 | trust 不变；本 replay 中匹配文本来源的 source reliability = 0.95 |

同一事件序列运行两次会得到完全相同的完整 trace。上述 0.95 只属于这次 replay 的同一 Runtime，不代表已持久化。另一个回归场景证明：即使 voice prosody 输入概率为 0.99，单音频来源上限仍是 0.58，不产生关怀 Thought 或语音；单 Camera/Mock 也不能仅靠声明多个 modality 越过 0.55。

## 12. 已实现文件与测试

核心实现：

- [cognition](../packages/alia-server/src/cognition/mod.rs)
- [ObservationBundle 规范化与 evidence trace](../packages/alia-server/src/api/affective_lab/observation.rs)
- [initiative](../packages/alia-server/src/initiative/mod.rs)
- [TurnOrigin 与 ServerEvent](../packages/alia-server/src/event.rs)
- [initiative 专用 Pipeline](../packages/alia-server/src/channels/pipeline.rs)
- [现有 proactive 兼容修正](../packages/alia-server/src/proactive.rs)
- [Insights 真人活动隔离](../packages/alia-server/src/providers/insights/scheduled.rs)
- [人格实验室 REST API](../packages/alia-server/src/api/affective_lab.rs)
- [Web 人格实验室](../packages/alia-frontend/app/(app)/personality-lab.tsx)
- [前端 API 合同](../packages/alia-frontend/lib/api/types.ts)

验收测试：

- [跨域固定回放](../packages/alia-server/tests/affective_personality_loop.rs)
- ObservationBundle、source correlation、自述 authority/decay、Presence gate、audio canonical clip、Provider assertion provenance、source-scoped feedback 与正式 Chat 幂等均有对应单元或集成回归。
- 测试数量会随实现演进，本文不硬编码“通过数量”。提交审查时以以下命令的实际退出状态为准：

~~~bash
mise exec -- cargo test -p alia-server
pnpm test
pnpm run fmt:check
pnpm run lint
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
~~~

本文不以命令清单代替测试结果；尚未实际运行的检查不得宣称通过。

## 13. Web 人格实验室与正式 Chat 交接

### 13.1 审查入口

登录后的 Web 用户可以从首页或桌面 Personal 导航进入 `/personality-lab`。页面提供七个固定场景：

1. 文本推断：用户说“今天什么都不想做”。
2. 明确自述：用户说“我现在很难过”。
3. 视觉观察：单 Camera 的持续凝视、动作减少和时长 feature。
4. 音频观察：同一 clip 的 VAD、声学事件、韵律与 STT 职责分离；可切换叹气、笑声、哭声和语义性抱怨。
5. 独立多源融合：类型化 recent user turn、Camera、Presence/互动节奏和音频 clip 的有界融合。
6. 真人轮次活跃：即使推断成立，也由 `hard_stop:active_real_turn` 阻断插话。
7. quiet hours：缺少五分钟内清醒/可达证据时保持非语言或沉默。

页面提供可调上下文和 700 ms 审议过程，并逐层展示 source status、五类 observation/facts、hypotheses、correlation/contributions/conflict、Estimate、Appraisal、Affect/Mood/关键 Drives、Thought、八个候选、完整 C/U 分量、Decision、表达与 receipt。完整 REST trace 保留其余字段；所有输入都明确标为 `operator_simulation`，“在页面里看见 Camera/audio”不代表设备正在采集。

默认“推断难过”场景与第 11 节完全相同；Web 显示的默认上下文也是 `active_web_session=true`、`relationship_fit=0.60`、`interruption_risk=0.02`、`modality_cost=0.02`，因此会得到相同的 `U=0.725792` 和同一句开场。

### 13.2 API 与写入边界

- `POST /api/v1/affective-lab/simulate`：使用固定时钟运行真实 Phase 1 Cognition/Initiative；不写数据库。
- `POST /api/v1/affective-lab/start-chat`：只有存在被选中的文字开场时，才在同一事务创建 conversation、`role=assistant / user_id=null` 的第一条消息，以及 `affective_initiative_opening` trace。
- 被硬停止、只选择非语言动作或没有文字开场时，不创建 conversation。
- `wrong_inference` 只在当前模拟中重评，不持久化；携带反馈调用 `start-chat` 会返回 400，避免把已经被用户否定的假设写成正式开场。
- `start-chat.idempotency_key` 可选。不提供时每次成功请求创建新 conversation；提供时，同一用户、同一 key、同一规范化评估/开场指纹的重试返回原 conversation，同 key 换请求则返回冲突错误。空 key 和超长 key 被拒绝。
- 数据库只保存 key 的 SHA-256 fingerprint 与 request fingerprint，不保存原始 key。conversation、assistant message 与 opening event 在同一事务原子写入；并发重试使用确定性 ID、唯一键冲突后的回滚与完整记录复核，最终只返回一条完整会话。
- 正式 trace 明确保存 `turn_origin=initiative`、`cognitive_origin=initiative_assistant`、`delivery=web_chat_persisted`、`automatic_trigger=false`、`tts=false` 和 `cognition_persisted=false`。
- 此路径不会发布 `UserInput`、`ChannelInput` 或 `TurnCompleted`，因此实验室开场不会伪装成真人输入，也不会重复触发普通能力。

创建成功后前端先刷新 conversation 列表，再跳到 `/chat?conversation=<id>`。Chat 会把主动开场作为第一条 assistant 历史，用户之后的输入继续走现有正式 Pipeline；Phase 1 的 Estimate、Thought 和 Decision 不会跨请求带入后续 Chat。

### 13.3 错误推断审查

点击“推断错了”时，前端必须从当前响应取得 `estimate_id + episode_id + estimate_fingerprint`，服务端再用原请求重算 Estimate 并精确匹配 target。成功后页面展示 Estimate `contradicted`、Thought `discarded`、未来动作被硬停止、trust 不变、服务端确认的 affected sources 和 `runtime_only` 边界；REST correction trace 同时返回逐来源 reliability 的 before/after。

当前页面生命周期内的客户端纠正锁只基于实际 signal/evidence：改变 `relationship_fit`、`modality_cost` 等决策上下文不能绕过锁，必须改变真实输入证据后才能在该页面重新预览或开始正式 Chat。行为 summary 属于 signal，会进入 facts、请求与审查指纹；但服务端情感分类依赖类型化 feature，而不是把 summary 当用户自述。

该锁不是持久策略：刷新页面会清空，新的 REST 请求也会新建 Cognition Runtime。服务端强制的边界是精确 target 校验，以及拒绝任何携带 feedback 的 `start-chat`。跨请求保存纠正、来源可靠度和支持偏好仍属于后续持久化工作。

## 14. 明确未实现

以下是已批准方向，但不属于当前完成状态：

- cognition/initiative 数据库持久化、cursor、全局 state version、lease、事务、并发与重启恢复。
- 持久历史 replay API、WS/Proto 契约和跨请求 Cognition/feedback/reliability session；当前只有 REST 单次模拟与人工 Web Inspector。
- 将真实用户轮次、Camera、麦克风、Presence 和其他 Provider 接到 CognitionRuntime 的 shadow mode。当前 ObservationBundle 数据由操作者在实验室提供，不是实时采集。
- 生产后台自动触发、真实 inbox、Expression、Embedded TTS、barge-in 和逐媒介 receipt；当前不会自动触发或播放 TTS，Web delivery 只是在人工点击后持久化正式 Chat 开场。
- 每日普通主动语音 4 次、关怀额外 2 次、总上限 6 次的持久预算。
- 三十至一百八十分钟近程跟进、Wait/Schedule 选择与跨重启调度。
- 三十天三次同类纠正提升为持久支持偏好。
- 用户 response/acknowledgement 事件、未回应 ledger 的清除语义、跨请求/跨重启 episode 生命周期。
- Relationship 对 U 的受控 ±0.10 个性化，目前只有调用方提供的 `relationship_fit` 输入。
- 持久化 source reliability 及跨请求校准。当前 quality、recency、source correlation、Provider assertion provenance、冲突与同 Runtime 来源可靠度已经参与实验室概率，但不会跨 REST 或重启保留。
- 生产级 Provider 注册、物理设备身份和可信 correlation 证明。当前实验室会规范化并校验操作者声明的来源元数据，但不能证明两个真实设备确实独立。
- 在持久 Decision 中保存 Estimate、Thought、证据、TTL 与配置版本的完整不可变快照；当前只有引用 ID 和评分快照。
- 与现有 Expression Affect 合并为唯一生产人格状态；当前纯域没有建立第二份生产事实源。

## 15. 请求产品所有者审查

请重点审查以下体验选择：

1. `C=0.80 / U=0.725792` 时直接说一句关怀陈述，是否符合“有自己的判断”而不过度武断。
2. 默认文案是否太谨慎、太直白或恰当。
3. 单 Camera/Mock 固定为 0.55、单音频为 0.58、Presence/互动节奏为 0.35、独立多源最高 0.85，是否符合你对“Alia 可以推断，但不能把同一来源重复算票”的预期。
4. 历史用户自述继续拥有标签权威、同时按 quality/时间衰减而不恢复到 0.95，是否符合预期。
5. 当前“coordinator 生命周期内每 episode 永久最多一次”的严格规则是否可接受，还是下一阶段必须在收到真人回应后清除 unanswered ledger。
6. `C=0.62 / U=0.58` 的开口线和 `C=0.78 / U=0.68` 的问题线是否需要调整。
7. quiet hours 只在高置信、五分钟内清醒证据和用户可达时开口，是否符合预期。
8. `wrong_inference` 的精确 target、服务端 affected-source provenance、同源 -0.05/14 天线性恢复，以及“目前不跨 REST”的边界是否可接受。
9. `start-chat` 只有文字动作才能写入、三记录同事务、可选 key 幂等且不存原始 key，是否满足人工审查阶段的正式 Chat 边界。
10. 在 Web 人格实验室中体验七个场景、四种音频职责和错误推断后，是否批准下一阶段 shadow mode：接入真实事件并持久记录所有决策，但仍不自动投递。
