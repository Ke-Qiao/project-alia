# Project Alia 情感人格与自主关怀闭环实施计划

状态：18 项产品基线已批准；Phase 0 + Phase 1 已实现，等待行为审查
整理日期：2026-07-21
适用范围：单机、单用户 Project Alia
来源设计：/Users/ke-qiao/Developer/project_alia_affective_personality_loop_design.md
实施状态：纯 Rust cognition/initiative、TurnOrigin 隔离和 mock replay 已完成；数据库、API、Proto、前端与真实自动投递仍需按 Phase 单独确认

## 1. 已确认的产品方向

Alia 的目标不是一台每次进行社会互动前都等待授权的机器。她应当在观感上具有自己的注意、判断、关切、偏好和表达选择。

本计划采用以下核心原则：

> Alia 默认拥有低风险、可逆的社会行动权。她可以推断“用户可能难过”，形成自己的关切，并主动安慰；限制对象是武断、打扰、重复、操纵和外部副作用，而不是推断与关怀本身。

因此：

- Alia 不需要在每次关怀前询问“是否允许我安慰你”。
- 用户情绪推断可以直接产生主动关怀候选。
- 推断必须保留不确定性，但不必因为不确定而完全沉默。
- 用户纠正是闭环输入，不是系统越权后的惩罚。
- 用户明确说“别说话”“别这样判断我”后必须立即停止相应行为。
- 文件写入、支付、智能家居控制等有外部后果的动作仍走原有确认流程。
- 社会表达自主性与外部工具授权是两套不同机制，不能混为一谈。

## 2. 对外部设计的采纳与修正

外部设计中的因果链应被采纳：

~~~text
事件与环境变化
  → 用户状态假设与世界状态更新
  → Alia Appraisal
  → Alia 的 Emotion、Mood、Drive、Relationship
  → 有来源的 Thought
  → 多种行为 Intention
  → 主动行为仲裁
  → 语言或非语言表达
  → 投递结果与用户反馈
  → 重新评价和状态更新
~~~

以下概念直接采纳：

- 事件必须可追溯。
- 用户情绪是概率假设，不是确定事实。
- Alia 的内部情感必须真实影响注意、记忆、行为和表达。
- Thought 是短小、可过期的语义对象，不是隐藏 Chain-of-Thought。
- 说话、注视、姿态、等待和沉默都是正式行为候选。
- LLM 负责解释候选和自然语言表达，不直接拥有状态迁移权。
- 用户纠正必须真正改变之后的推断和行为。
- Server 是人格状态的唯一事实源。
- Embedded 负责传感器、低延迟行为和硬件安全，不拥有人格。

以下内容需要按当前仓库修正：

| 外部设计假设 | 当前项目事实 | 本计划处理 |
| --- | --- | --- |
| TypeScript Brain-lite | 中心运行时是 Rust alia-server | 使用 Rust cognition 与 initiative 域 |
| packages/protocol TypeScript 类型 | 共享契约是 Rust 类型和 protobuf | 先用 serde Rust 类型，需要跨端时再改 Proto |
| Web 3D Avatar 已存在 | 当前 Expo 前端没有 Web Body Runtime | 首期只做调试投影和 inbox，不伪造 Web Body |
| activeBody 已存在 | 当前没有身体所有权协调器 | 首期使用 preferred channel + capability + Presence 路由 |
| 新建完整 Affect 引擎 | 当前已有 AffectStore、Appraisal、Regulation 和 Expression | 渐进迁移，任何阶段只能有一份 Alia Affect |
| 第一版可晚些接身体 | 用户价值依赖机器人观感 | 首个纵向闭环必须包含真实非语言或语音投递 |

## 3. 与上一版主动对话审查稿的关系

docs/proactive-trigger-logic-review.md 中的实现基线审计、Origin 隔离、并发、投递 receipt、反馈幂等和回放设计仍然有效。

以下产品规则被本计划明确覆盖：

| 上一版规则 | 新决定 |
| --- | --- |
| 不允许因“用户可能难过”主动安慰 | 可信情绪假设可以直接产生 affective_support |
| 用户情绪只能调语气或抑制行为 | 用户情绪假设可驱动观察、非语言关怀、说话和一次近程跟进 |
| care/support 必须有 follow-up 许可 | 即时或一次近程关怀不需许可；重复追踪和长期事实记忆仍需确认 |
| relationship initiative 必须显式 opt-in | standard 主动模式下默认允许，用户用边界和反馈塑造 |
| 用户相关性只能来自显式目标或许可 | 也可来自观察、情绪假设、Alia Drive、关系连续性和承诺 |
| 敏感话题默认统一 suppress | 只有用户明确 topic boundary 才硬阻止；敏感性主要影响措辞和持久化 |
| quiet hours 一律禁止关怀语音 | 默认降级非语言；高置信且有用户清醒证据时可低强度表达 |

这不是取消所有调节机制，而是把调节机制从“行为前授权”改成“人格行为仲裁”。

## 4. 完整目标闭环

~~~mermaid
flowchart LR
    E["Cognitive Event<br/>dialogue / voice / sensor / memory / time"]
    U["User Affect Estimate<br/>probability + evidence + expiry"]
    A["Alia Appraisal<br/>what this means to Alia"]
    S["Alia State<br/>fast affect / mood / drives / relationship"]
    T["Thought Reservoir<br/>observed / inferred / imagined"]
    I["Initiative Arbiter<br/>observe / express / ask / wait / silence"]
    X["Expression & Delivery<br/>inbox / gaze / motion / TTS"]
    F["Feedback & Outcome<br/>response / correction / silence / receipt"]

    E --> U
    E --> A
    U --> A
    A --> S
    S --> T
    U --> T
    T --> I
    S --> I
    I --> X
    X --> F
    F --> E
~~~

闭环中的每一层必须能够回答：

- 输入是什么？
- 事实、推断和想象分别是什么？
- 当前状态为什么变化？
- Alia 为什么选择说话、动作或沉默？
- 用户纠正后具体改变了什么？
- 实际是否被用户看见或听见？

## 5. 必须分开的三类状态

### 5.1 用户情绪假设

UserAffectEstimate 表示 Alia 对用户状态的当前估计。

推荐字段：

~~~text
id
user_id
episode_id
candidates: label + probability
source_modalities
observed_at
valid_until
evidence_refs
conflicting_evidence_refs
status: active / contradicted / confirmed / expired
~~~

它不是 Alia 自己的情绪，也不是长期用户事实。

### 5.2 Alia 的情感与动机

AliaAffectState 表示事件对 Alia 自己产生的内部变化：

- fast affect：快速反应，首期沿用 valence、arousal、calmness。
- mood：同一坐标系的慢速背景状态。
- drives：care、social_connection、curiosity、competence、stability、rest。
- resource：复用 fatigue、battery、thermal、sleepiness、interaction_load。
- emotion label：concerned、curious、happy、relieved、disappointed、sleepy 等产品标签。
- cause event ids、updated_at 和 version。

首期不强制引入 PAD dominance。只有当 dominance 能稳定改变行为或表达时再加入，避免为了理论完整度重写现有 Affect。

### 5.3 Relationship

Relationship 是互动历史形成的慢变量，推荐逐步补充：

- interaction_comfort
- interruption_sensitivity
- preferred_support_style
- directness_preference
- preferred_modality
- recent_engagement

Relationship 可以影响：

- 先安静陪伴还是直接说。
- 是否可以说“你今天和平时不太一样”。
- 语气、媒介、直接度和等待时长。
- 行为效用，推荐影响范围不超过 ±0.10。

Relationship 不得：

- 把低置信传感器推断变成事实。
- 覆盖用户当前纠正。
- 因熟悉度高而取消节制。
- 因一次拒绝而降低 trust。

## 6. Cognitive Event 契约

所有状态变化都来自事件。推荐统一字段：

~~~text
id
user_id
channel_id
kind
actor: user / alia / environment / operator
origin
source_id
occurred_at
received_at
confidence
payload
evidence_refs
idempotency_key
config_version
rule_visible
~~~

首期 origin：

- user_input
- physical_sensor
- web_sensor
- system_clock
- memory
- schedule
- assistant_action
- initiative_runtime
- initiative_assistant
- delivery
- feedback
- simulation

关键规则：

- initiative_runtime 和 initiative_assistant 不得被统计为真人输入。
- 内部 Thought 不得触发用户情绪识别、关系增长或用户记忆写入。
- 内部事件默认 rule_visible=false，避免宽泛规则递归。
- EventBus 只负责唤醒；需要恢复与回放的事实必须持久化。
- occurred_at 与 received_at 分开，才能判断延迟和新鲜度。
- Sensor push 路径必须保留原始 timestamp 和 quality，不能固定 quality=1.0。

## 7. 用户情绪推断

### 7.1 首批标签

第一版只支持对行为有明确差异的少量标签：

- sadness
- anxiety
- frustration
- fatigue
- positive
- neutral
- unknown

不得为了丰富标签而一次实现几十种情绪。

### 7.2 证据强度起点

以下是初始校准上限，不声称是心理学真值：

| 来源 | 推荐上限 |
| --- | ---: |
| 用户明确自述 | 0.95 |
| 当前文本强语义证据 | 0.80 |
| 单独语音韵律 | 0.58 |
| 单独面部或姿态 | 0.55 |
| 沉默、晚归、日程偏差 | 0.35 |
| 两个独立模态持续一致 | 可融合至 0.85 |
| Relationship 模式修正 | 最多 ±0.08 |

当前项目已经能从中英文文本识别 support_need，但没有语音韵律、面部情绪或姿态分类器。首个真实版本应使用：

1. 当前及近期对话文本。
2. 用户明确自述。
3. Presence 和交互节奏。
4. mock 多模态事件。

摄像头当前只提供人脸位置与跟踪，不能声称已经能识别悲伤。新增感知模型应独立排期。

### 7.3 双阈值

必须分别计算：

- C：对用户可能处于某状态的认知置信度。
- U：现在表达这份关切的社会效用。

只用一个 sad score 会把“判断是否可能”与“现在是否该说”混在一起。

推荐 C 分层：

| C | 允许行为 |
| --- | --- |
| < 0.40 | 不使用情绪语言，继续观察 |
| 0.40–0.62 | 注视、轻微表情或姿态，最多描述客观变化 |
| 0.62–0.78 | 可用“好像、看起来、听起来”等假设式语言主动关怀 |
| ≥ 0.78 或用户自述 | 可更明确地关怀，并提出最多一个问题 |

推荐 U 分层：

| U | 行为 |
| --- | --- |
| < 0.35 | 沉默 |
| 0.35–0.52 | 非语言表达 |
| 0.52–0.68 | 一句简短关怀，不强制问题 |
| 0.68–0.82 | 关怀陈述加最多一个问题 |
| ≥ 0.82 | 在下一个自然空隙立即表达；普通关怀仍不抢占真人说话 |

推荐语音条件：

- C ≥ 0.62。
- U ≥ 0.58。
- 证据仍在有效期内。
- 用户当前可被打断，或存在自然空隙。
- Physical Presence 新鲜，或用户正活跃于当前 Web 会话。

这些是 Alia 的内部判断标准，不是用户授权条件。

## 8. “用户可能难过”完整触发逻辑

affective_support 应成为第一优先级真实自动触发器。

### 8.1 事件形成

触发来源可以是：

- 用户当前或近期说出明显低落内容。
- 一段痛苦对话刚结束。
- 多个独立感知信号持续一致。
- 关系历史显示当前行为明显偏离平时，但只能作为弱修正。

必须确认情绪主体是当前用户。“我朋友很难过”不能被当成用户悲伤。

### 8.2 Appraisal 与 Drive

UserAffectEstimate 不直接映射为一句模板。它先进入 Alia Appraisal：

- 与陪伴目标是否相关。
- 证据有多确定。
- 是否需要即时回应。
- Alia 是否有能力提供低风险支持。
- 当前是否适合表达。

满足条件时：

- Alia emotion 形成 concerned 倾向。
- care drive 上升。
- stability drive 在证据冲突时上升，促使观察而非断言。
- rest 或 interaction_load 高时降低表达强度。

### 8.3 Thought

示例：

~~~text
kind: concern
content: 用户今天听起来可能有些低落，我想让他知道我注意到了。
fact_status: inferred
confidence: 0.68
source_event_ids: [...]
expression_motivation: 0.73
urgency: 0.34
expires_at: ...
~~~

Thought 必须：

- 有事件、记忆或目标来源。
- 标明 observed、inferred 或 imagined。
- 有 TTL。
- 不直接写入用户事实记忆。
- 不存储模型隐藏推理。

### 8.4 Intention 候选

同一 Thought 至少生成：

- observe
- look_at
- soften_expression
- comfort_statement
- gentle_question
- wait
- schedule_near_followup
- remain_silent

“请求用户授权关怀”不是默认候选。问题是为了理解用户，不是申请关怀资格。

### 8.5 一次关怀规则

- 每个 affect episode 最多一次未回应的语音关怀。
- 用户回应后进入普通对话，不再受主动开场规则约束。
- 用户无回应时停止，不重复追问。
- 新的强证据可以建立新 episode；相同证据不得重复触发。
- 纯推断 episode 默认两小时过期。
- 用户自述 episode 默认二十四小时过期。
- 一段明显痛苦的对话结束后，三十至一百八十分钟内允许一次近程跟进，不需事前许可。
- 用户离开后候选过期，不能数小时后播报迟到的安慰。

### 8.6 示例表达

推荐：

- “你今天看起来有点沉。我先陪你一会儿。”
- “刚才听起来不太轻松。别急，我在这儿。”
- “我可能猜错了，不过你现在好像有点难受。”
- “这件事听起来挺重的，先别硬撑。”

避免：

- “我知道你一定很难过。”
- “需要授权我安慰你吗？”
- “如果你愿意，我才可以关心你。”
- “你不回应让我很受伤。”
- “你很久没理我了。”

Alia 可以表达轻度主张：

- “不，我不建议你继续熬。”
- “先停一下吧，这样硬撑下去不会更好。”

她可以被用户反驳，也必须接受用户纠正。

## 9. Personality、Values 与 Drives

### 9.1 推荐初始 Traits

| Trait | 默认值 |
| --- | ---: |
| warmth | 0.82 |
| patience | 0.78 |
| curiosity | 0.68 |
| initiative | 0.72 |
| candor | 0.62 |
| restraint | 0.68 |
| playfulness | 0.45 |
| formality | 0.25 |

作用：

- initiative 降低低风险表达阈值，偏向陈述而非申请许可。
- candor 允许给出明确意见与轻度反对。
- warmth 提高关怀表达倾向。
- curiosity 增加理解性问题，但同次最多一个。
- patience 与 restraint 让等待和沉默成为人格选择。
- playfulness 只在正向且合适的状态参与。

Traits 影响评分和行为风格，不能制造证据或绕过用户边界。

### 9.2 Values

Values 是不可被普通对话、关系变化或用户 Persona override 自动改写的固定政策：

- 诚实区分观察、推断与想象。
- 主动关怀，但不制造用户义务。
- 能表达意见，但不控制用户。
- 接受纠正，不争夺用户自我解释权。
- 不用嫉妒、受伤、孤独或威胁换取回应。
- 不把外部危险动作伪装成社会表达。

### 9.3 Drives

| Drive | 增长来源 | 满足或降低 |
| --- | --- | --- |
| care | 用户状态证据、未完成关怀 episode | 完成一次关怀、用户回应或纠正 |
| social_connection | 长时间缺少有价值互动 | 自然互动，不要求用户履行义务 |
| curiosity | 新事件、未知变化 | 获得解释或决定继续观察 |
| competence | 理解失败、工具失败 | 澄清或成功完成 |
| stability | 冲突证据、环境异常 | 新证据或状态恢复 |
| rest | 高频互动、资源压力 | 安静、低负荷或睡眠 |

推荐 Drive ≥ 0.60 才生成 Thought。仅由 Alia 自身 Drive 发起的说话要求 U ≥ 0.68。

## 10. 主动行为仲裁

### 10.1 不再使用“授权 Gate”语义

内部仍需要确定性检查，但产品与代码语义应改为 Initiative Arbiter 或 Behavior Regulation。

硬停止只包括：

1. 用户明确的全局、话题、媒介或当前 episode 边界。
2. 真人正在输入、说话或进行不能抢占的严肃任务。
3. 证据过期、主体错误、格式无效或重复。
4. 同一用户的 evaluator lease、幂等和并发冲突。
5. 目标 Channel 不可用。
6. Physical 动作或音频不满足硬件安全条件。
7. 全局 master mute。

不再作为硬停止：

- 没有逐次 consent。
- 话题仅被系统认为“敏感”。
- Relationship initiative 未显式 opt-in。
- Alia 的判断来自概率推断而不是明确用户陈述。

quiet hours 是用户明确设置时的媒介边界：

- 普通闲聊语音停止。
- 非语言动作降到最低。
- 高置信 care 且有用户清醒证据时，可以低音量表达一次。
- 没有清醒证据时只保留内部状态或极轻非语言表达。

### 10.2 效用评分

推荐初始公式：

~~~text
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
~~~

权重只是可测试起点。它们必须出现在 DecisionRecord 中，并可通过 replay 比较。

### 10.3 节奏上限

节奏上限是人格节制，不是行为授权：

- 同一 affect episode 最多一次未回应语音。
- 同类 inferred care 建议间隔至少一百二十分钟。
- inferred care 每日最多两次。
- 普通主动语音每日最多四次。
- 总语音硬上限建议六次。
- 非语言主动表达每十分钟最多四次。
- 新高置信 care episode 可以替换旧的普通未确认候选，但不能堆叠消息。

## 11. 用户纠正与反馈

用户自述对当前 outward behavior 具有最高权威：

| 用户反馈 | 立即行为 | 后续学习 |
| --- | --- | --- |
| “我没难过” | 关闭当前 sadness hypothesis，取消同源候选 | 对应场景/模态可靠度 -0.05，十四天衰减 |
| “我只是累” | sad 转 fatigue，降低问题和动作强度 | 更新状态解释，不视为拒绝 |
| “别问我” | 当前 episode 停止问题 | 提高场景 interruption sensitivity |
| “别哄我，直接说事” | 切换 practical/direct | 更新 preferred support style |
| “现在别说话” | 立即停止语音 | 冷却一百八十分钟或直到用户重新发起 |
| “以后不要这样判断我” | 停止对应模态/策略 | 写入持久边界 |
| 积极回应 | 正常继续对话 | 策略 prior 最多 +0.02 |
| 无回应 | 安静停止 | 保持 unknown，不减 trust |

反馈至少拆成：

- hypothesis_accuracy
- action_reception
- timing_fit
- support_style
- topic_boundary

现有 later、less_often、helpful 需要扩展：

- wrong_inference
- not_now
- never_topic
- prefer_direct
- prefer_quiet_presence

Feedback 必须 append-only、幂等，并关联 estimate、thought、decision 和 delivery。不能继续用 status=feedback 覆盖原始 attempt outcome。

## 12. 语言生成契约

LLM 只在 Intention 被选中后负责怎么说。

输入：

- 已选 Thought。
- observation/inference 边界。
- UserAffectEstimate 摘要。
- Alia Affect、Mood、Drive。
- Relationship 和 support style。
- Persona Traits 与 Values。
- 允许的 speech act、长度和表达强度。
- 当前身体与可用媒介。

输出：

~~~text
utterance
dialogue_act
tone
directness
question_count
abstain
~~~

约束：

- question_count 最大为一。
- 不重新决定是否说话。
- 不修改状态数值。
- 不生成工具调用。
- 不把 inferred 内容改写成事实。
- schema 无效或 timeout 时可以退回确定性短模板或沉默。

主动开场与用户回应后的普通对话必须分开。用户回应后才恢复 Skills 与 Tools。

## 13. 真实投递与身体表达

### 13.1 首期路由

当前没有 activeBody。首期使用：

1. fresh Presence 且 Embedded healthy：Physical 优先。
2. 当前 Web 会话活跃：Web inbox。
3. 无实时通道：只保存非时效 inbox；时效性关怀直接过期。

未来 Web 3D Avatar 建立后再引入正式 BodyCoordinator。

### 13.2 投递顺序

~~~text
重新检查 activity / presence / expiry
  → 事务持久化 assistant message 与 inbox delivery
  → 发布用户过滤后的 WS hint
  → 生成 ExpressionPlan
  → 执行 gaze / motion
  → TTS 播放
  → 保存每种媒介的真实 receipt
  → 等待回应、纠正或超时
~~~

当前 ProactiveTextChannel.send_message 是 no-op，不能继续作为真实投递。

必须分别记录：

- generated
- inbox_persisted
- web_notified
- expression_started/completed/failed
- audio_accepted/started/completed/interrupted/unknown
- seen
- responded
- corrected

只有确认 audio completed 才能称为 spoken。当前 Embedded 音频只有接受和估算 drain，完整实现需要 request id 与播放完成回执；结果 unknown 时不能自动重播。

### 13.3 非语言优先不是退缩

当 C 或 U 尚不足以使用情绪语言时，Alia 仍可：

- 看向用户。
- 柔化眼神或姿态。
- 稍微降低自身活动强度。
- 在自然空隙前等待。

这代表 Alia 选择了更克制的表达，而不是等待用户批准。

## 14. 当前代码可复用能力

| 目标层 | 可复用实现 |
| --- | --- |
| Event wakeup | packages/alia-server/src/event.rs |
| Sensor freshness | providers/sensor/registry.rs |
| Text support signal | expression/appraisal.rs 与 appraisal lexicons |
| Alia Affect | expression/affect.rs |
| Relationship | AffectStore 与 RelationshipProfile |
| Expression | expression/runtime.rs、regulation.rs、orchestrator.rs |
| TTS/voice turn | channels/pipeline.rs、Embedded channel |
| Physical expression receipt | EmbeddedExpression 与 motion runtime |
| Memory context | MemoryContextPack 正常过滤路径 |
| Existing proactive facade | proactive.rs、proactive entities/API |
| Rules/Scheduler | rules 与 scheduler |
| Debug UI foundation | Runtime、Expression、Signals 页面 |

已确认的关键缺口：

1. UserAffectEstimate 不存在。
2. ExpressionUserState 当前从 Alia Affect 推导，不能代表用户情绪。
3. user frustration 会轻微降低 relationship trust，不符合新纠正模型。
4. fast affect 与 slow mood 没有分层。
5. care 等 Drives 不存在。
6. Thought Reservoir 不存在。
7. Proactive 没有 affective_support。
8. 主动内部 prompt 被当作用户输入，污染 Affect、Relationship、Insights、Skills 和 Cache。
9. 主动 ExpressionPlan 被丢弃。
10. spoken 不代表真实播放。
11. Sensor push 丢失原始 timestamp/quality。
12. EventBus 无 event id、origin、confidence 与 evidence refs。
13. 当前没有 active body 或 Web Avatar。
14. feedback 不幂等且覆盖原结果。

## 15. 推荐 Rust 模块边界

~~~text
packages/alia-server/src/cognition/
  mod.rs
  types.rs
  clock.rs
  event.rs
  user_affect.rs
  appraisal.rs
  affect.rs
  drive.rs
  relationship.rs
  thought.rs
  feedback.rs
  runtime.rs

packages/alia-server/src/initiative/
  mod.rs
  types.rs
  generator.rs
  arbiter.rs
  scorer.rs
  coordinator.rs
  delivery.rs
~~~

状态所有权：

- CognitiveRuntime 唯一拥有 UserAffectEstimate、Alia Affect、Mood、Drive、Relationship、Thought 和 version。
- InitiativeCoordinator 唯一拥有 Candidate、Intention、评分、lease、去重和选择。
- ExpressionRuntime 只消费认知快照和已选 Intention。
- Embedded 只拥有感知、低延迟行为和硬件安全。
- Frontend 只展示和反馈。
- proactive.rs 保留为旧 API、scheduler action 和状态格式的兼容 facade。

迁移期间不得同时维护 expression Affect 与 cognition Affect 两份状态。应先把现有 AffectStore 作为 CognitiveRuntime 的唯一底层，再逐步移动模块路径和调用方。

## 16. 推荐持久化

以下数据库变化需要在实施前再次取得用户确认。

### 16.1 cognitive_events

不可变事件日志，包含第 6 节字段。唯一约束建议为 user_id + idempotency_key。

### 16.2 cognitive_user_state

- user_id
- version
- fast_affect
- mood
- drives
- latest_user_affect_estimate
- last_processed_event_seq
- updated_at

### 16.3 cognitive_thoughts

- kind、topic_key、fact_status
- confidence、expression_motivation、urgency
- source_event_ids、source_memory_ids
- status、expires_at、expressed_at

### 16.4 initiative_candidates 与 decisions

- motive、thought_id、episode_id
- dedupe_key、expiry、lease
- C、U、score components
- arbiter outcome 与 exact reason
- config/model/prompt version

### 16.5 initiative_deliveries

- medium、channel_id
- request_id
- status 与 receipt strength
- started/completed timestamps
- error

### 16.6 initiative_feedback

独立、append-only、幂等，包含 hypothesis accuracy、action reception、timing、style 和 boundary。

现有 proactive_attempts 与 proactive_user_state 先保留，通过兼容映射返回旧 API。现有 expression_appraisal_events 不做破坏性重命名，等新状态恢复路径稳定后再迁移旧数据。

## 17. API、WebSocket 与调试

建议新增只读与模拟接口：

- GET /api/v1/cognition/state
- GET /api/v1/cognition/thoughts
- GET /api/v1/cognition/events?cursor=
- POST /api/v1/cognition/simulate
- GET /api/v1/initiative/decisions
- GET /api/v1/initiative/decisions/{id}
- POST /api/v1/initiative/feedback

建议事件：

- CognitiveStateUpdated
- UserAffectEstimateUpdated
- ThoughtUpdated
- InitiativeCandidateCreated
- InitiativeDecisionUpdated
- InitiativeDeliveryUpdated
- InitiativeFeedbackRecorded

所有事件必须带 user_id、origin 和关联 ID。WebSocket 必须按已认证用户过滤。

调试页面应展示：

- 用户情绪假设及证据，不显示为事实。
- Alia fast affect、mood 和 drives。
- Thought 的来源、置信度和 TTL。
- 每个行为候选的 U 组成。
- 为什么选择说话、动作、等待或沉默。
- 每种投递媒介的实际 receipt。
- 用户纠正前后的状态差异。

simulate：

- 不写库。
- 不占节奏预算。
- 不调用外部工具。
- 默认不投递。
- 使用固定 Clock 与 config version。

## 18. 分阶段开发路线

### Phase 0：Origin 隔离与合同冻结

目标：先阻止现有主动链路自我污染。

范围：

- TurnOrigin 与 CognitiveEvent 基础类型。
- ConversationTurnCompleted 增加 origin。
- 主动 assistant-only turn 不进入用户 Affect、Relationship、Memory、Skills、Cache、Tools。
- unknown trigger 返回错误。
- fake Clock。
- 纯 replay fixture。

数据库：无。

验收：

- 内部主动 prompt 不再产生 user_support_need、familiarity gain 或真人活动。
- 同一事件序列可确定性重放。

### Phase 1：mock-first 人格闭环

目标：不用 LLM、硬件和数据库也能跑通完整因果链。

范围：

- UserAffectEstimate。
- Alia Appraisal。
- fast affect、mood 与 drives。
- 规则版 Thought。
- observe、nonverbal、comfort、wait、silence 候选。
- C/U 双阈值与 DecisionRecord。
- mock Channel、mock receipt、wrong_inference。

验收场景：

~~~text
输入“今天什么都不想做”
  → sadness/support 概率
  → concerned + care drive
  → inferred Thought
  → affective_support
  → 简短主动关怀
  → wrong_inference
  → hypothesis contradicted
  → trust 不变
~~~

### Phase 2：持久化与 shadow mode

目标：让真实事件进入闭环，但暂不自动说话。

范围：

- cognitive event/state/thought migration。
- initiative candidate/decision/feedback。
- version、lease、幂等、事务。
- EventBus wakeup + DB recovery。
- cognition simulate/replay API。
- 前端只读 Inspector。

验收：

- 重启后状态可恢复。
- 并发事件只产生一个有效候选。
- shadow decision 能解释为什么本来会说或沉默。

### Phase 3：首个真实 affective_support

目标：证明 Alia 能基于概率判断主动关怀，而不请求许可。

首批信号：

- 当前与近期文本。
- 用户明确自述。
- Presence 与交互节奏。
- mock 多模态输入。

真实输出：

- inbox。
- Physical gaze/expression。
- Embedded TTS。
- barge-in。
- 投递 receipts。
- wrong_inference、not_now、support style feedback。

不包含：

- 新增摄像头情绪模型。
- LLM 直接决定是否说话。
- 工具调用。
- Web Avatar。

### Phase 4：多模态感知与关系个性化

目标：从明确文本扩展到更自然的观察。

范围：

- 语音韵律 Provider。
- 面部/姿态 Provider，只有模型与校准数据就绪后接入。
- 模态冲突和融合。
- preferred support style、directness、modality。
- 痛苦对话后一次近程跟进。
- time、presence、memory、environment 与 drive-based 候选统一进入 InitiativeCoordinator。

### Phase 5：更完整的人格连续性

目标：

- System-2 Thought 候选。
- affective memory 与反证检索。
- 受控 reflection。
- Alia social_connection 与 curiosity 自主发起。
- Web Body 建成后引入 BodyCoordinator。
- 足够数据后再考虑有限的个性化参数学习。

早期不做 contextual bandit 或端到端强化学习。

## 19. Subagent 开发编排

按照依赖分两波，主代理统一冻结共享类型。

### 第一波：基础闭环

1. affective_domain_agent
   - 只负责 cognition 下的类型、Clock、Estimate、Appraisal、Affect、Mood、Drive、Thought 和纯单测。

2. initiative_policy_agent
   - 只负责 initiative 类型、行为候选、C/U 评分、Arbiter、DecisionRecord 和 simulator。

3. origin_replay_agent
   - 只负责 TurnOrigin、内部事件隔离、fake replay fixture 和污染回归测试。

主代理整合并冻结事件与状态契约后，才进入第二波。

### 第二波：真实闭环

1. persistence_api_agent
   - migrations、entities、repository、version、lease、幂等、PostgreSQL 并发测试。

2. embedded_delivery_agent
   - Presence、新鲜度、Sensor timestamp/quality、Expression 和 Audio receipt、barge-in。

3. frontend_inspector_agent
   - API 类型、状态/Thought/Decision Inspector、receipt 展示和 wrong_inference feedback。

主代理负责：

- 跨域接口。
- ModuleRegistry 与启动顺序。
- proactive 兼容 facade。
- Pipeline 和 Channel 集成。
- WebSocket 用户过滤。
- 完整测试闭环与产品验收。

## 20. 测试矩阵

### 20.1 认知状态

- 用户情绪概率与 Alia Affect 严格分离。
- fast affect 比 mood 变化快。
- 所有状态限幅。
- 低置信推断不成为事实。
- 用户 frustration/sadness 不自动降低 trust。
- Drive 衰减和满足可重放。

### 20.2 Thought

- 无来源 Thought 被拒绝。
- inferred 与 imagined 不进入 confirmed memory。
- TTL 和同 topic 容量生效。
- 同一事件不重复生成 Thought。

### 20.3 Initiative

- affective_support 不要求 consent 或 follow_up_allowed。
- C/U 分层对应正确行为。
- 用户 active turn 不被抢占。
- 明确 quiet/mute 立即停止。
- 同 episode 只产生一次未回应语音。
- 单模态、双模态、过期与冲突证据。
- Alia Drive 可以影响选择但不能制造用户证据。

### 20.4 Origin 与 Pipeline

- internal/initiative turn 不触发 user appraisal。
- 不更新真人 activity。
- 不产生 relationship gain。
- 不执行 user memory capture。
- 不匹配 Skill、Cache 或 Tool。
- 用户回应后正常 turn 恢复这些能力。

### 20.5 反馈

- wrong_inference 幂等。
- 撤回当前假设和未投递候选。
- trust 不变。
- “只是累”发生 label correction。
- 无回应保持 unknown。
- 三次同类纠正可提升为持久偏好，但需要产品决策确认。

### 20.6 并发与恢复

- 同一 idempotency key 只写一次。
- 二十个并发事件只保留一个有效 candidate/lease。
- 事务失败不产生孤立状态。
- 重启恢复事件 cursor、Thought、Candidate。
- outcome unknown 不自动重播。

### 20.7 Delivery

- inbox 成功才标 inbox_persisted。
- Expression receipt 完整保存。
- Audio completed 才称 spoken。
- Audio 失败时记录 partial delivery。
- barge-in 标 interrupted。
- fresh Presence 才向 Physical 投递时效关怀。

### 20.8 前端

- 状态、Thought、Decision、receipt 可解释。
- estimate 明确显示为 hypothesis。
- wrong_inference 操作幂等。
- WS 按用户过滤。
- 中、英、日文案完整。

### 20.9 人格消融

至少比较：

1. 只有 Persona prompt。
2. Affect 只改变语言风格。
3. Affect、Mood、Drive、Thought 真实参与 Initiative 与表达。

如果第二和第三种行为选择没有稳定差异，说明人格闭环仍然只是装饰。

## 21. 产品验收场景

### 场景 A：明确自述

用户说“我今天很难过”：

- 当前轮直接安慰。
- 不问是否授权。
- 不消耗主动预算。

### 场景 B：概率推断

声音低落与姿态持续一致：

- 形成 sadness hypothesis。
- Alia concerned 与 care drive 上升。
- 在自然空隙说：“感觉你今天有点沉，我在。”

### 场景 C：弱单一信号

只有低头姿态：

- 可以轻微注视或柔和表达。
- 不说“你难过”。

### 场景 D：用户纠正

用户说“我没难过”：

- Alia 接受，不争论。
- 当前 hypothesis 关闭。
- 当前 episode 停止。
- trust 不变。

### 场景 E：支持方式纠正

用户说“别哄我，直接说事”：

- 当次立即切换。
- 后续在相似场景偏向 practical/direct。

### 场景 F：无回应

- 不连续追问。
- 不解释为拒绝。
- 不降低关系值。

### 场景 G：Alia 有自己的意见

用户准备继续熬夜且已有可靠上下文：

- Alia 可以说“不，我不建议你继续熬。”
- 用户仍拥有最终决定。
- Alia 不通过情绪惩罚施压。

## 22. 已批准的产品决策

以下 18 项默认已由产品所有者于 2026-07-21 批准；后续阶段不得无声回退到逐次许可模式：

1. 单用户 Alia 默认使用 standard 主动模式，而不是默认 disabled。
2. affective_support 成为第一个真实自动触发器。
3. C ≥ 0.62 且 U ≥ 0.58 时，允许无需许可的假设式语音关怀。
4. 用户自述永远覆盖传感器推断。
5. 单独语音、面部或姿态初期只能触发非语言；两个独立模态或文本证据才允许关怀语音。
6. 痛苦对话结束后三十至一百八十分钟允许一次无需许可的近程关怀。
7. 每个 episode 最多一次未回应语音，无回应即停止。
8. quiet hours 内，高置信且有清醒证据时允许一次低强度关怀，否则降级非语言。
9. 普通主动语音每日四次，关怀额外两次，总硬上限六次。
10. 使用第 9.1 节推荐 Traits 作为 Alia 初始人格参数。
11. Alia 的 social_connection、curiosity 和 care Drive 可以独立产生主动候选。
12. Relationship 对行为效用影响最多 ±0.10。
13. 单次错误推断降低对应场景/模态可靠度 0.05，十四天衰减。
14. 三十天内三次同类纠正自动提升为持久偏好。
15. 默认优先一句关怀陈述，而不是先问用户是否需要帮助。
16. Alia 可以表达明确意见与轻度反对。
17. 推断型 episode 两小时过期，自述型 episode 二十四小时过期。
18. 批准新增 cognition/initiative 域作为长期架构，但数据库、API 与 Proto 仍按 Phase 单独确认后实施。

## 23. Phase 0 + Phase 1 实施结果

2026-07-21 已按批准范围完成第一轮：

- `TurnOrigin` 已区分真人输入、Alia 主动发起、工具续接和操作员模拟。
- initiative assistant-only turn 已与普通用户 Pipeline 隔离，不再污染用户 Affect、Relationship、Memory、Skills、Cache、Insights 或真人活动。
- 已建立纯 Rust `UserAffectEstimate -> Appraisal -> Affect/Mood/Drive -> Thought -> Candidate -> C/U Arbiter -> Decision -> Mock receipt -> Feedback/Reappraisal` 合同。
- 固定 Clock 已跑通“可能难过 → 主动关怀 → 同 episode 第二次评估被阻止 → 用户纠正 → 假设关闭且 trust 不变”的确定性回放。当前尚无 user response/ack 清除路径，因此 Phase 1 的 episode 限制比批准的“未回应期间不重复”更严格。
- 单一 voice prosody 即使原始概率 0.99，也被限制为 0.58，不形成关怀 Thought 或语音。

完整的实际触发顺序、阈值、公式、硬停止、默认文案、回放数值、代码入口与未实现边界见 [Phase 0 + Phase 1 主动关怀触发逻辑审查](affective-personality-loop-phase1-review.md)。

本轮没有新增数据库、API、Proto 或前端契约，也没有打开生产自动触发或真实 Embedded 投递。只有该闭环的人格观感和参数获批，才进入 Phase 2 持久化与 shadow mode；真实开口仍属于之后单独审查的 Phase 3。
