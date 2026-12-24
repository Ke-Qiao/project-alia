# Project Alia 人格实验室多源观察语义修复标准

状态：已按本文实施，待产品所有者在 Web 人格实验室验收观感与参数

建立日期：2026-07-21

适用范围：Web 人格实验室、Affective Lab REST 合同、Cognition 输入语义与对应测试

关联文档：

- [情感人格与自主关怀闭环实施计划](affective-personality-loop-plan.md)
- [Phase 0 + Phase 1 主动关怀触发逻辑审查](affective-personality-loop-phase1-review.md)

## 1. 修复结论

当前人格实验室把不同来源的证据混在了同一个“观察到的情境”输入框中：

1. 用户主动说出的原话，例如“今天什么都不想做”。
2. Alia 从近期真人对话中提取的上下文，例如用户最近反复表达疲惫或挫败。
3. Alia 通过 Camera/Vision 观察到的行为事实，例如“用户持续发呆，动作明显减少”。
4. Presence、距离、动作或互动节奏等传感器事实。
5. 音频链观察到的叹气、大笑、哭泣、咒骂和语音韵律等事实。

第一项是 `user_utterance`；其余事实应作为有来源、时间和质量信息的结构化 evidence，汇入一次 `ObservationBundle`。这些来源的可信度上限、有效期、相关性、可解释方式和允许触发的动作都不同，不能只靠输入框文案区分，也不能把所有证据简化成 Camera 判断。

本次修复必须做到：

- 页面不再把用户原话伪装成 Alia 的视觉观察。
- 近期对话、Camera、传感器和音频观察必须保留各自来源，由 Cognition 统一融合。
- 各 Provider 只陈述自身可观察事实，不提前替 Cognition 宣布用户就是 sadness。
- Cognition 从行为事实形成带不确定性的用户情感假设，并保留其他合理解释。
- 单一来源不能通过重复采样或派生多个标签伪装成多模态；独立证据一致时，Alia 才能提高置信度并选择谨慎的主动关怀。
- Web 实验室明确表示自己是在模拟多源上游结果，不声称已经连接真实 Camera、传感器或音频分类器。

## 2. 产品意图

目标体验不是让用户替 Alia 写一句情绪标签，而是让用户审查以下过程：

> Alia 最近听见、看见和感知到了什么 → 她认为这些证据共同可能意味着什么 → 这对她自己的状态产生了什么影响 → 她为什么选择说、观察或保持安静。

Alia 拥有低风险社会行动权。她可以根据不完整证据形成“用户可能难过”的假设并主动关怀，不需要先请求逐次授权；但她必须：

- 区分事实、假设和自身情绪。
- 对不确定性保持诚实。
- 不把一次发呆直接等同于 sadness。
- 被用户纠正后立即重评。

## 3. 必须分离的四层语义

| 层 | 示例 | 责任 | 禁止行为 |
| --- | --- | --- | --- |
| 原始事件 | 真人对话、Camera frame、Sensor reading、音频片段 | Provider/Channel | 不直接写情绪结论 |
| 可观察事实 | 最近表达疲惫、持续注视、动作减少、叹气三次 | Observation normalizer | 不写“用户难过” |
| 用户情感假设 | sadness 0.43、fatigue 0.31、thinking 0.26 | Cognition | 不把假设当事实 |
| Alia 自身状态与动作 | concerned、care drive、observe/comfort | Appraisal/Initiative | 不反向污染用户证据 |

“用户正在发呆”属于第二层，不是用户原话，也不是最终情绪标签。

## 4. 目标因果链

```mermaid
flowchart LR
    C["Recent real-user conversation"]
    V["Camera / Vision"]
    S["Presence / Sensor / Rhythm"]
    AU["VAD segments + Acoustic events + STT"]
    O["ObservationBundle<br/>分来源可观察事实"]
    H["Affect hypotheses<br/>多个候选 + 置信度"]
    A["Alia Appraisal"]
    D["Emotion / Mood / Drives"]
    T["Grounded Thought"]
    I["Initiative decision"]
    E["Web preview / Formal Chat"]
    F["wrong_inference feedback"]

    C --> O
    V --> O
    S --> O
    AU --> O
    O --> H --> A --> D --> T --> I --> E
    F --> H
    F --> T
```

LLM、Vision、声学模型或文本分类器可以帮助提取可观察特征，但最终的时间衰减、来源独立性、置信度上限、证据融合、状态迁移、硬停止和动作阈值仍由可重放的规则控制。

## 5. 输入来源合同

### 5.1 用户原话与近期真人对话

用户自己输入或说出的内容必须使用独立来源类型。语义示例：

```json
{
  "kind": "user_utterance",
  "text": "今天什么都不想做",
  "origin": "operator_simulation",
  "channel": "web"
}
```

规则：

- 页面字段名必须是“用户原话”，不能叫“观察到的情境”。
- 明确自述与语义推断必须继续区分。
- 现有文本上限保持：明确自述 0.95，当前文本语义推断 0.80。
- 近期对话上下文只能读取 `actor=user + TurnOrigin::UserInput` 的真人消息；assistant、initiative、tool continuation 和 operator prompt 不能成为用户情绪证据。
- 每条对话证据必须保留 message/turn ID、发生时间和时效；越旧的证据影响越弱，不能把历史情绪永久带入当前状态。
- 当前有效自述优先于后续弱传感器推断；相互矛盾的近期原话必须形成 conflict，而不是被静默覆盖。

### 5.2 视觉行为观察

Camera/Vision 类场景必须发送行为事实，而不是要求调用方提前给出 sadness：

```json
{
  "kind": "behavioral_observation",
  "origin": "operator_simulation",
  "provider": "simulated_camera",
  "observed_at": "2026-07-21T09:30:00Z",
  "summary": "用户持续发呆约三分钟，动作明显减少，目光固定",
  "features": [
    { "name": "gaze_fixed", "confidence": 0.82 },
    { "name": "motion_reduced", "confidence": 0.76 },
    { "name": "duration_seconds", "value": 180 }
  ]
}
```

字段名可以在实施设计中调整，但以下语义不可丢失：

- 观察来源与 Provider。
- 发生时间、接收时间和有效期。
- 可审计的行为特征及各自置信度。
- 自然语言摘要必须真正进入请求和 trace，不能只是被忽略的 UI 备注。
- 原始行为事实不能预填 `label=sadness` 作为唯一答案。

### 5.3 传感器与互动节奏观察

Presence、距离、动作、环境和互动节奏必须以结构化事实进入：

```json
{
  "kind": "sensor_observation",
  "provider": "presence-registry",
  "observed_at": "2026-07-21T09:30:00Z",
  "features": [
    { "name": "user_present", "value": true, "confidence": 0.98 },
    { "name": "interaction_rate_reduced", "confidence": 0.64 }
  ]
}
```

规则：

- Presence 主要证明用户是否在场、可达或清醒，不直接证明 sadness。
- 环境光、距离或单次动作等弱信号只用于上下文和抑制，不能单独触发情绪语言。
- 同一硬件或同一派生链产生的多个字段必须标记 correlation group，防止重复计权。

### 5.4 音频观察：VAD、声学事件与 STT

本文沿用产品语境中的“VAD 证据”，但实现必须拆清职责：

- VAD 只负责判断音频区间中是否存在语音/非静音活动，并提供起止时间；它本身不能识别叹气、大笑、哭泣或咒骂。
- 叹气、大笑、哭泣需要 acoustic event / paralinguistic classifier。
- 咒骂需要 STT transcript 与语义分类；仅凭声学强度不能知道用户说了什么。
- 音高、语速、能量、停顿等属于 prosody evidence，必须与具体音频片段关联。

语义示例：

```json
{
  "kind": "audio_observation",
  "provider": "simulated_audio_pipeline",
  "observed_at": "2026-07-21T09:30:00Z",
  "segments": [
    { "event": "sigh", "confidence": 0.81, "start_ms": 1200, "end_ms": 2100 },
    { "event": "crying", "confidence": 0.67, "start_ms": 4800, "end_ms": 9200 }
  ],
  "transcript_evidence": [
    { "text": "真是受够了", "semantic_label": "frustration", "confidence": 0.78 }
  ]
}
```

同一音频片段产生的 VAD、prosody、acoustic event 和 STT 结论是相关证据，不能当成四个完全独立来源简单相加。

### 5.5 Provider 情绪判断

如果 Vision Provider 确实输出了情绪分类，它必须作为“派生证据”单独保存：

```json
{
  "kind": "provider_affect_assertion",
  "label": "sadness",
  "probability": 0.54,
  "derived_from": ["camera-observation-1"],
  "provider": "vision-provider-id"
}
```

它不能覆盖原始观察，也不能伪装成用户自述。

### 5.6 用户纠正

`wrong_inference` 必须指向具体 Estimate/episode，并保留被纠正时使用的观察来源。未来持久化后，相同 Provider/特征的可靠度调整才能影响后续推断。

## 6. 多源融合与行为边界

每次评估必须先构造带时间边界的 `ObservationBundle`。它包含当前可用的近期真人对话、视觉、传感器、互动节奏和音频证据；缺失某个来源时允许降级，但 trace 必须明确显示 `missing`，不能补造证据。

融合至少考虑：

- recency：证据距离当前评估时间多久。
- quality：采集质量、遮挡、噪声和模型置信度。
- independence：是否来自独立 Provider 与独立物理信号。
- correlation：是否由同一 frame、同一音频片段或同一上游判断派生。
- consistency/conflict：不同来源是否一致或矛盾。
- user authority：当前有效自述拥有最高优先级。

禁止用简单求和把多个弱、相关证据堆成高置信结论。

### 6.1 近期对话上下文

- 最近对话既可以提供明确自述，也可以提供低落、焦虑、挫败、疲劳等语义线索。
- 只有真人用户消息参与；Alia 自己的回复、主动开场、工具结果和系统提示必须排除。
- 单条历史推断文本仍受文本来源上限约束，并随时间衰减。
- 用户后来明确否认或改述时，旧推断必须变成 conflict/contradicted，而不是继续补强传感器判断。

### 6.2 单一 Camera 观察

- 单张图像或同一 Camera Provider 的多个相关特征仍属于单一来源，不能因为同时出现 face/posture 两个枚举就伪装成两个独立模态。
- 单一视觉来源的用户情绪置信度上限保持 0.55。
- “发呆”必须允许 sadness、fatigue、thinking、distraction 等多个解释。
- 该证据应产生可审计的观察和低置信假设，不能返回笼统的 `no_user_affect_evidence`。
- 默认只能选择 `observe`、`look_at`、`soften_expression` 或保持安静；不得直接说“你很难过”。

### 6.3 持续观察

持续时间可以提升观察稳定性和 urgency，但同一 Camera 的连续帧不是独立 Provider，不能无限叠加置信度或突破单源上限。

### 6.4 音频事件解释边界

- 叹气可能表示疲劳、放松、沮丧或生理反应，只能形成候选假设。
- 大笑通常支持 positive，但必须允许紧张笑、讽刺或与当前对话冲突的解释。
- 咒骂通常支持 frustration/arousal，但必须结合 STT 内容、指向对象和上下文，不能只按关键词认定用户在生 Alia 的气。
- 哭泣是较强的 distress 线索，但仍不是用户明确自述；噪声、媒体播放和他人声音必须通过 speaker/presence 质量门控。
- 一段音频内的多种派生标签共享 correlation group，不能重复计权。

### 6.5 独立证据补强

以下相互独立且时间上相关的来源一致时，可以形成更高置信假设：

- 近期真人对话语义或用户后续原话。
- Camera/Vision 行为观察。
- Voice prosody 或声学事件。
- 独立的 Presence、互动节奏或长期行为变化。
- 其他质量合格、来源独立的传感器。

独立多模态上限保持 0.85。满足既有 `C/U`、Presence、active turn、quiet hours 和重复 episode 边界后，才允许假设式主动关怀。

允许的低武断文案示例：

> 你看起来像是在出神。我不确定是不是有什么压着你，不过我在。

这句话承认推断不确定性，但不先询问“是否允许我关心你”。

## 7. Web 人格实验室修复标准

### 7.1 场景必须重新命名

至少提供以下独立预设：

1. `文本推断（用户原话）`
   - 输入：“今天什么都不想做”
   - 来源：user utterance
2. `明确自述`
   - 输入：“我现在很难过”
   - 来源：authenticated self-report
3. `视觉观察（持续发呆）`
   - 观察：“用户持续发呆约三分钟，动作明显减少，目光固定”
   - 来源：simulated Camera observation
4. `音频观察`
   - 模拟 VAD 分段后的叹气、大笑、哭泣、prosody 或 STT 咒骂证据
   - 页面必须显示真正负责分类的 acoustic/STT Provider
5. `多源观察融合`
   - 近期真人对话 + Camera 行为 + Presence/互动节奏 + 音频事件
   - 用于审查来源独立性、冲突、衰减和达到阈值后的谨慎开场
6. `正在真实对话`
   - 用于验证 `active_real_turn` 硬停止
7. `安静时段`
   - 用于验证 quiet-hours 降级策略

### 7.2 输入控件必须匹配来源

- 用户原话场景显示“用户原话”。
- 行为观察场景显示“Alia 观察到的行为”。
- 近期对话显示只读的“最近真人对话证据”，并标明时间和 TurnOrigin。
- 传感器显示 Provider、reading、质量、时间和是否仅用于 gate。
- 音频显示 VAD segment、acoustic event、prosody 和 STT 语义各自的来源，不能统一标成“VAD 判断”。
- Provider 情绪断言显示“上游模型判断”，不得与观察事实共用一个字段。
- 页面必须显示 `origin`、Provider、modalities、发生时间和证据有效期。
- 实验室必须标注 `operator_simulation`，避免让用户误以为真实 Camera、传感器或音频分类器已接入。

### 7.3 预设与自定义状态

- 用户编辑预设内容后，原预设按钮必须取消选中或显示“自定义”。
- 不能出现内容已经被改为“用户正在发呆”，但“文本推断”仍保持选中的状态。
- 切换回预设必须完整恢复 signal、context 和来源字段。
- 重新登录、路由重挂和 Fast Refresh 后不得把旧文本错误归属于当前预设。

### 7.4 Trace 必须按层展示

页面至少分别展示：

1. 分来源的 ObservationBundle，包括近期对话、视觉、传感器与音频事实。
2. 用户情感候选假设及置信度。
3. 来源质量、时间衰减、correlation group、冲突与最终选中的 Estimate。
4. Alia Appraisal、Emotion/Mood/Drives 摘要。
5. Thought 的有界语义摘要。
6. 候选动作、硬停止、C/U 分量和最终 Decision。
7. Web preview 或正式 Chat 的 delivery 边界。

理由必须是结构化 reason code 与证据摘要，不展示或伪造隐藏 Chain-of-Thought。

## 8. Cognition 与 API 修复标准

- `user_utterance` 和 `behavioral_observation` 必须进入不同的解析路径。
- 行为摘要不能继续经过固定用户文本短语表。
- 最近对话只读取真实 user turn，并通过 message/turn ID 去重；initiative、assistant 和 tool 内容不得回流为用户证据。
- Camera、传感器、互动节奏和音频必须先按各自 Provider 归一化，再组成 `ObservationBundle`。
- VAD segment、acoustic event、prosody 和 STT 语义必须保持职责与来源可追踪。
- 融合器必须识别同一 frame、同一音频片段和同一 Provider 的相关派生证据，禁止重复计权。
- 行为观察必须先生成 Observation，再由 Cognition 形成 Estimate；不得由 Web 页面直接决定最终情绪。
- 对单一行为允许保存多个候选解释；最终 Estimate 必须说明选择原因、来源上限和冲突。
- 相同 event/idempotency key 必须确定性重放。
- 固定 Clock 下相同输入必须生成完全相同的 trace。
- `simulate` 保持零数据库写入。
- 只有最终 Decision 选择 spoken opening 时，`start-chat` 才能创建 assistant-first 正式 Chat。
- 非语言、observe、blocked 或无开场场景保持零 conversation 写入。
- 人工实验室路径继续记录 `automatic_trigger=false`、`tts=false` 和 `cognition_persisted=false`。

任何公开 REST shape 的最终字段名与兼容策略，在开始代码修改前仍需单独确认；本文冻结的是语义合同和验收行为。

## 9. 必须通过的场景

| 场景 | 输入 | 必须结果 |
| --- | --- | --- |
| 用户原话推断 | “今天什么都不想做” | sadness inferred，沿用既有固定回放和关怀文案 |
| 明确自述 | “我现在很难过” | self-report，优先级与上限 0.95 |
| 单一视觉观察 | 持续发呆、动作减少、目光固定 | 创建 Observation 和多个低置信假设；不得返回 `no_user_affect_evidence`；不得直接情绪断言 |
| 近期对话上下文 | 最近真人消息持续表达疲惫或挫败 | 只引用 user turn，按时间衰减；assistant/initiative 不得进入证据 |
| 叹气 | VAD 切出片段 + acoustic classifier 判定 sigh | 形成 fatigue/sadness 等候选，不把 VAD 本身写成情绪分类器 |
| 大笑 | acoustic classifier 判定 laughter | 支持 positive 候选，同时保留紧张笑/上下文冲突可能 |
| 咒骂 | VAD + STT 文本 + 语义分类 | 可支持 frustration，但必须记录文本指向与语境，不按响度推断 |
| 哭泣 | acoustic classifier + speaker/presence gate | 形成较强 distress 线索；无法确认声音属于用户时必须降级 |
| 多源融合 | 近期对话 + 发呆观察 + Presence/互动节奏 + 合格音频事件 | 展示每项贡献、衰减、相关性和冲突；既有阈值满足时允许低武断关怀开场 |
| 相关证据防重复 | 同一音频片段的 VAD + prosody + crying 标签 | 共享 correlation group，不得按三个独立来源累加 |
| 普通无关观察 | 用户坐在桌前 | 可记录观察但不得强行生成 sadness Thought |
| 正在真实对话 | 任意有效关怀候选 + active turn | `hard_stop:active_real_turn` |
| 安静时段且无清醒证据 | 高置信候选 | 降级为非语言或安静 |
| 错误推断 | 用户否认目标 Estimate | Estimate contradicted、Thought discarded、trust 不下降 |
| 编辑预设 | 改写任意预设文本 | UI 显示自定义，不再保留旧预设选中态 |

## 10. 自动化测试要求

### Rust/domain

- 行为观察不会走 `classify_user_text`。
- 最近对话只使用真人 user message，排除 assistant/initiative/tool。
- “持续发呆”形成多候选低置信假设。
- 同一 Camera 的 face/posture 特征不会被当作独立 Provider 抬高上限。
- 持续帧不会突破单源上限。
- VAD 只提供片段边界；叹气/大笑/哭泣由 acoustic event 证据提供，咒骂由 STT 语义提供。
- 同一音频片段的 VAD/prosody/acoustic/STT 派生证据不会重复计权。
- 近期对话、视觉、传感器与音频在不同时间窗口下正确衰减、过期和处理冲突。
- 独立多模态融合、冲突和过期行为可固定时钟重放。
- 单一视觉证据不产生情绪语言。
- wrong_inference 能追溯并调整对应来源。

### API

- 新旧 signal 类型验证与错误返回明确。
- preview/blocked/nonverbal 零数据库写入。
- spoken opening 原子写 conversation、assistant message 和 initiative trace。
- OpenAPI 注册完整来源类型和示例。

### Frontend

- 每个预设提交正确的 signal kind。
- 编辑文本后进入自定义状态。
- 近期对话、视觉、传感器和音频 evidence 确实进入请求。
- 用户原话、视觉事实、传感器 reading、VAD segment、声学事件、STT 语义和 Provider 判断不混用。
- trace 清楚区分 Observation、Hypothesis、Alia state 和 Decision。
- 三语 key 对齐，Web build 与 TypeScript strict mode 通过。

### 手动浏览器验收

- 页面能直观看出“谁说的”“Alia 看见了什么”“传感器读到了什么”以及“音频链检测到了什么”。
- 单一视觉观察不会被误报为没有任何证据，也不会武断说用户难过。
- 近期对话、Camera、传感器和音频独立信号补强后，可以体验假设式主动关怀并进入正式 Chat。
- 浏览器控制台无 error/warning。

## 11. 明确不属于本次最小修复

- 接入真实 Camera、OpenCV、Vision、环境传感器、acoustic event classifier 或 speaker recognition 模型。
- 将现有 VAD 扩展为叹气、大笑、哭泣分类器；VAD 只作为音频切分基础设施。
- 后台持续采集和生产自动触发。
- Cognition/Initiative 数据库持久化与跨重启恢复。
- Embedded Expression、TTS、barge-in 和真实音频 receipt。
- 训练新的情绪识别模型。

这些能力可以使用修复后的合同继续开发，但不能作为修正当前 Web 语义错误的前置条件。

## 12. Definition of Done

本修复只有在以下条件全部成立时才算完成：

- 页面上“用户原话”“近期对话”“视觉观察”“传感器观察”和“音频观察”在名称、控件和请求结构上完全分离。
- 默认文本推断不再出现在“观察到的情境”标题下。
- “用户持续发呆”能够作为行为证据进入 Cognition，而不是被文本关键词分类器忽略。
- 最近真人对话、Camera、传感器、VAD segment、声学事件、prosody 和 STT 语义能组成可审计的 ObservationBundle。
- 单一来源、相关派生证据与独立多模态的置信边界符合本文。
- UI 不再用高亮预设掩盖已经被用户改写的内容。
- Web trace 能让产品所有者审查事实、假设、Alia 状态和动作之间的因果关系。
- preview、正式 Chat、origin、TTS 和持久化边界保持准确。
- 所有新增回归及仓库要求的 test、fmt、lint、frontend typecheck、Web build 全部实际通过。
