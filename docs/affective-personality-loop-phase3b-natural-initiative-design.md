# Project Alia 情感人格循环 Phase 3B：自然主动对话设计与边界

> 状态：技术实现与自动验证完成，待产品所有者手动验收  
> 文档版本：1.5（2026-08-09，social-check-in 权威语义动作合同整改）  
> 适用范围：单机、单用户、Web-first 的人格实验室与主动 Web Chat  
> 前置基线：[Phase 3A MVP 技术书](affective-personality-loop-phase3a-mvp-technical-book.md)

## 1. 本阶段要解决的问题

Phase 3A 已证明一条认证 Observation 可以经过语义理解、Cognition、Thought、确定性 Arbiter 与可靠 receipt 写入 Web Chat。但人格实验室的旧体验仍容易让人产生四个错误印象：

1. 用户必须先向 Alia 说一句话，Alia 才会“主动”回复；
2. 审查框中的“用户原话”既像传感器事实，又像普通 Chat 输入；
3. 决策后的中文开场来自硬编码 renderer，容易重复并与正式 Chat 的模型人格割裂；
4. 页面刷新、轮询或等待一段时间，看起来可能像是主动性的来源。

Phase 3B 的目标是把主动性改造成可观察、可解释的社会行动链：

```text
观察到一个事实
  → 形成证据或可过期的 Held Thought
  → 暂不说话
  → 后续出现一个独立、当前有效的 social opportunity
  → 普通程序重新仲裁
  → selected spoken action
  → 可替换 LLM Provider 生成一次有依据的自然开场
  → 严格校验
  → Web Chat 投递，或静默结束
```

主动不等于“没有规则”，也不等于“定时发消息”。主动是：用户没有直接要求 Alia 回答，但 Alia 基于已有证据，在新的合适时机自行决定是否开口。

## 2. 已冻结的产品语义

### 2.1 三种行为必须分开

| 类型 | 典型输入 | 谁发起当前轮次 | 是否算主动 |
| --- | --- | --- | --- |
| 被动响应 | 用户直接对 Alia 说“我今天很累” | 用户 | 否，由普通 Chat Pipeline 回答 |
| 人格实验室预览 | 操作者构造场景并查看“如果发生会怎样” | 操作者 | 否，只是审查，不得伪装成真实投递 |
| 正式主动开场 | Alia 曾观察到事实，后来出现独立 opportunity，用户没有向 Alia 提问 | Alia | 是 |

用户直接对 Alia 讲话时，`addressee=alia` 必须进入被动响应边界。系统不得把正常回复包装成 `affective_automatic`，也不得在普通 Chat 回复之外再补一条主动消息。

### 2.2 观察不是开口命令

观察只说明“Alia 有了什么依据”，不说明“现在必须说话”。首期支持以下 mock 观察：

| 观察 | 可以形成什么 | 不能推出什么 |
| --- | --- | --- |
| 用户正在玩游戏、环境较暗 | 环境上下文 | 用户难过、需要安慰 |
| 用户向家人表达任务挫败 | 有来源的 contextual-care Held Thought | 用户在呼叫 Alia、Alia 应立即插嘴 |
| 很久没有收到用户信息 | 低强度 social-check-in Held Thought | 用户孤独、难过、生气或需要被安慰 |

所有观察必须保留来源、发生时间、接收时间、置信度和 grounding reference。环境事实不能被改写成用户内心事实。

### 2.3 Held Thought 不是隐藏回复

Held Thought 是短小、可过期、可审计的行动依据，不是 Chain-of-Thought，也不是一条等待定时发送的消息：

- 它可以被后续 opportunity 重新取出并参与仲裁；
- 它到期时只会失效，不会因为到期而开口；
- 没有 opportunity 时，reconcile、SWR polling、页面 reload 和时间流逝都不能把它变成投递；
- 用户纠正、边界、更新的事实或更新鲜 Thought 可以让它不再可行动。

当前实现基线为 contextual Held Thought 45 分钟 TTL。该数值只控制证据新鲜度，不是 45 分钟后的触发器。

### 2.4 独立 opportunity 才允许重仲裁

opportunity 表示“现在出现了一个新的、可检查的社会接触机会”，而不是“计时器响了”。首期 mock 类型：

- `conversation_ended`：此前真人对话已经结束；
- `user_became_available`：用户从不可用变为可用；
- `web_session_active`：当前出现可达的 Web 会话；
- `activity_transition`：用户活动状态发生了新的变化。

opportunity 自身不携带情绪，也不能凭空创建 Thought。只有仍然有效的 Held Thought 与 opportunity 同时存在，才进入新的 Initiative 仲裁。

例如，二十分钟前 Alia 听见用户向家人表达挫败：当时正在真人对话，Alia不插嘴；二十分钟后收到 `conversation_ended`，这才是一次新的重仲裁机会。若用户已经离开、开启总静音、设下边界或 Thought 已过期，最终仍应沉默。

跨事件事实必须具有明确时态，不能把历史边界误写成当前边界：

- Held Thought 记录“在观察发生时不适合插话”；
- 后续 `conversation_ended` 记录“真人对话已结束，现在主动开口不会打断用户”；
- 两条事实都携带自己的来源引用与发生时间，一并进入生成请求。

因此，“当时不插话”和“现在允许重新开口”并不矛盾。不得用没有时间限定的“尚不适合插话”覆盖后续 opportunity。

### 2.5 长时间未联系不是 sadness

联系间隔只能支持低强度 `social_check_in`，不得直接生成 sadness、anxiety、frustration 或 fatigue Estimate。正确链路是：

```text
contact_gap evidence
  → social_check_in Held Thought
  → user_became_available / web_session_active opportunity
  → 低强度重仲裁
  → 自然问候或沉默
```

错误链路是：

```text
18 小时没消息
  → “用户一定很难过”
  → 定时安慰
```

## 3. 决策权与生成权必须分开

### 3.1 普通程序决定是否可以说

LLM 不拥有开口授权。Cognition 与确定性 Arbiter 负责：

- Thought 是否有依据、仍新鲜且未被纠正；
- opportunity 是否独立且与当前通道相容；
- 当前是否正在进行真实对话；
- 用户是否在场、清醒且可达；
- 是否命中边界、总静音、quiet-hours、重复关怀或 episode 去重；
- 候选的确定性效用是否达到口头表达阈值。

任意 hard stop 命中时，不调用正式开场生成器。

### 3.2 可替换 LLM Generator 只负责怎么说

只有 selected spoken action 才进入 `InitiativeOpeningGenerator`。业务抽象是 provider-neutral：

- 运行时通过 `llm.roles.initiative_opening` 选择 profile；
- profile 再解析到具体 provider 与 model；
- 未配置独立 role 时可以复用既有 LLM profile；
- 本轮手工验收计划使用 DeepSeek，也可以改用任一兼容 Provider；具体品牌不是业务类型、数据库约束、prompt 名称或代码分支；
- 以后替换为更智能的兼容 Provider，只应改变配置与审计元数据，不应重写 Initiative 业务逻辑。

进入 Generator 之前，服务端 Arbiter 已经最终决定“此刻允许执行这一口头动作”。LLM 的权限只包括如何自然表达已选动作，不包括重新判断是否应该开口。它不得因为觉得时机太早、可能打扰、关系不够亲近或更偏好沉默而否决已授权动作。

因此，准确表述是：

> 本轮计划使用 DeepSeek 进行测试；正式主动开场由配置所选择的可替换 LLM Provider 生成。生成失败即静默，不使用硬编码文案补发。

不得表述为“主动开场统一使用 DeepSeek”。

主动开场 profile 可以用 Provider-neutral `reasoning_mode` 表达本次生成是否需要模型推理。该字段默认不设置，因此不会改变既有 profile，也不会向未知兼容端点发送私有参数。当前主动开场 profile 显式使用 `disabled`，以把有限输出预算留给严格 JSON；adapter 只有在明确知道原生协议支持时才映射：DeepSeek-compatible endpoint 还必须显式声明 capability，Gemini 只对已确认支持关闭 thinking 的 2.5 Flash 家族映射。真实 OpenAI、Anthropic、未知 endpoint 或未知 model 均安全省略，不得在 Initiative 业务中出现 Provider 品牌分支。

### 3.3 Generator 输入边界

生成器只接收已经授权且最小化的结构化输入：

- action 与 `initiative_kind`；
- 服务端根据已选动作与语义意图计算的唯一权威 `expected_dialogue_act`；
- Thought 摘要；
- 允许引用的 grounding facts；跨事件场景至少同时包含历史观察事实和当前 opportunity 事实；
- opportunity kind；
- recipient 的 reachable/present/awake；
- active real turn、active Web session、fresh presence、quiet hours；
- 最大问题数与可选 affect label；
- Persona 由服务端按用户选择，不向模型暴露 `user_id`。

grounding summary 被视为不可信数据，不能覆盖 system policy，不能触发工具，也不能让模型虚构传感器、记忆、用户意图或情绪。每条 fact 的 `observed_at` 约束它描述的时刻；历史事实中的“不适合插话”不能被模型提升为当前否决权。

### 3.4 严格输出与静默失败

Generator 输出必须是严格结构化对象，字段固定为：

```json
{
  "schema_version": "initiative-opening-v1",
  "status": "generated",
  "utterance": "……",
  "dialogue_act": "social_check_in",
  "question_count": 0,
  "grounding_refs": ["context:example"]
}
```

实际生成提示版本为 `initiative-opening-prompt-v4`。提示明确 `expected_dialogue_act` 是输出语义动作的唯一权威值；`action` 只是表达形式，`initiative_kind` 只是语义上下文，二者都不能让模型重新解释或覆盖该值。提示不提供可复制的中文开场白；响应首字节必须是 `{`、末字节必须是 `}`，对象外不得有空白、Markdown fence、analysis、reasoning、说明或尾随文本。Validator 继续执行同一 fail-closed 边界，不做 `trim`、fence stripping、任意 JSON 片段抽取或自动 repair。

有效生成必须满足：

- 单行、非空、长度受限；
- dialogue act 必须逐字等于服务端派生的 `expected_dialogue_act`；
- 问题数不超过政策上限；
- grounding refs 非空、去重，并且全部来自请求白名单；
- 无额外字段、无隐藏推理、无工具动作。

以下结果全部为终态静默：`abstained`、`timed_out`、`unavailable`、`invalid_output`、重启遗留 `interrupted`。静默时不得调用确定性 renderer 生成一句中文补发，也不得用旧 mock preview 充当正式消息。

`abstained` 只保留给真正无法安全、忠实实现已选动作的情况：允许事实不足以形成任何 grounded 表达、输入存在使 grounded realization 不可能的明确内部矛盾，或表达会造成明确安全冲突。它不能用于重新评估社交时机，也不能用于覆盖 Arbiter 的授权。

`invalid_output` 与其他静默终态不同：它表示 Provider 已返回内容，但内容没有通过严格合同。每条新 `invalid_output` 必须携带一个稳定、有限集合中的 `failure_code`，用于定位失败发生在请求边界、输出预算、JSON/对象边界、字段/schema 边界、utterance/dialogue-act/question-count 边界或 grounding-ref 白名单边界。Provider 的终止原因会先归一化为内存中的 privacy-safe enum；只有明确的 `length` / `max_tokens` / `MAX_TOKENS` / `max_output_tokens` 才映射为公开的 `output_truncated`。原始终止字符串不保存、不回显。请求在进入 Provider 前无法组装时使用独立的 `request_build_failed`；迁移前已经丢弃原始响应的历史记录只能标为 `legacy_unclassified`，不得事后猜测。

失败码只表达“哪条公开合同没有通过”，不得包含原始 Provider response、响应摘录、用户文本、完整对话、隐藏推理、Authorization 或可反推出原文的诊断载荷。它也不得成为放宽 validator、自动 repair JSON、硬编码补发或再次采样同一终态的理由。Opening Generator 每个 generation reservation 仍只调用 Provider 一次；本次整改不增加 retry。

## 4. 正式投递与审计

### 4.1 生成与投递的原子可信链

正式 Web Chat 只有在下列关联一致时才可信：

```text
CognitiveEvent
  → Held Thought
  → Opportunity Event
  → Initiative Decision
  → Opening Generation
  → completed Initiative Delivery
  → exact Conversation Event + Chat Message
```

正式消息必须使用已严格校验并冻结的 generation utterance。不得在投递阶段重新生成、重新采样或改写。

### 4.2 generation 审计字段

审计至少保留：

- `generation_id`、user、source event sequence、decision ID；
- status、schema version、prompt version、generator version；
- `failure_code`：仅 `invalid_output` 必须为白名单值，其他状态必须为 null；
- profile、运行时报告的 provider、model、latency；
- request fingerprint 与允许的 grounding refs；
- 严格校验后的 normalized generation；
- started/completed timestamps；
- Decision、Delivery、Conversation Event 的精确 generation 关联。

不持久化 API key、Authorization、原始 Provider response、隐藏推理或无限上下文。前端显示的 provider/model 必须来自服务端审计结果，不能写死“DeepSeek”。

数据库约束与前端 trust gate 必须同时验证 status/failure-code 组合。未知失败码、`invalid_output` 缺码，或非 `invalid_output` 携带失败码时，前端不得把该 generation 标成可信审计结果。旧记录只有服务端迁移明确给出的 `legacy_unclassified` 可以被识别，前端不能自行推断旧原因。

### 4.3 幂等与恢复

- 同一 user + source event 只能拥有一条 generation reservation；
- 同一 idempotency key 的重试复用原事件和终态，不重复调用 Provider；
- 单次 generation reservation 最多执行一次 Provider completion；截断、非 JSON 与其他严格校验失败都直接进入终态静默，不做内部重试；
- Provider 调用不能长期持有数据库事务锁；
- 崩溃遗留的 in-progress generation 只能收敛为 `interrupted` 并沉默，不能在未知是否已请求 Provider 的情况下再次采样；
- reconcile 只能处理或恢复已经存在的 durable event、Decision 或 generation reservation 所对应的派生工作；它不能凭空创建新的 observation/opportunity，也不能把时间流逝当成 opportunity。若数据库中已经存在尚未完成的 opportunity 或 selected work，恢复过程可以幂等完成其 Thought、generation 或 delivery。

人格实验室中的“用相同事件 key 重放”属于上述幂等重试：若该 key 已有 `generated`、`abstained`、`invalid_output` 等终态，只返回原结果，不再调用模型。只有“准备新运行”生成新的事件 key 后，才会创建一次新的业务事件并允许新的模型调用。

## 5. Web 人格实验室的信息架构

主体验改为 mock timeline，而不是一个含义模糊的“用户原话”文本框。每个 timeline event 明确展示：

- 相对发生时间；
- evidence 或 opportunity；
- source；
- addressee；
- active real turn；
- presence 与 reachability；
- 服务端返回的 Thought、Decision、generation 与 delivery。

首批预设：

1. 深夜游戏、房间昏暗；
2. 听到用户向他人表达挫败，随后真人对话结束；
3. 长时间未联系，随后用户重新可用；
4. 有关切依据，但真人对话仍进行；
5. 有关切依据，但用户不可达；
6. 用户直接向 Alia 说话，明确标记为 reactive。

页面应解释五件事：

1. Alia 看见或听见了什么；
2. 形成了什么 Held Thought；
3. 为什么当时没有说；
4. 后来为什么“现在可以重新判断”；
5. 最终说了什么，或为什么仍保持沉默。

页面 mount、reload、GET polling 只能读取状态。只有操作者明确点击运行 timeline event，才可提交 mock POST；稳定 idempotency key 防止网络重试制造第二个事件。

## 6. API 合同

### 6.1 提交 mock 上下文观察

`POST /api/v1/cognition/context-observations`

```json
{
  "idempotency_key": "phase3b-context-example",
  "occurred_seconds_ago": 1200,
  "observation": {
    "kind": "overheard_conversation",
    "topic_summary": "用户向他人表达当前任务带来的明显挫败。",
    "addressee": "other"
  },
  "context": {
    "active_real_turn": true,
    "fresh_presence": true,
    "active_web_session": true
  }
}
```

预期：持久化 operator simulation observation，形成 Held Thought 或明确 reactive/no-grounded 结果；不会投递正式 Chat。

### 6.2 提交独立 social opportunity

`POST /api/v1/cognition/opportunities`

```json
{
  "idempotency_key": "phase3b-opportunity-example",
  "opportunity": {
    "kind": "conversation_ended"
  },
  "context": {
    "active_real_turn": false,
    "fresh_presence": true,
    "active_web_session": true
  }
}
```

预期：重新评估仍有效的 Held Thought。只有 final selected + valid generation + completed receipt 才显示正式 Chat 链接。

所有请求都由认证用户身份定界；人格实验室保留 `operator_simulation` provenance，不伪装成真实 Camera、麦克风分类器、Presence Provider 或设备传感器。

## 7. 明确不在 Phase 3B 范围内

- 真实 Camera、麦克风内容识别、音频情绪分类或 Presence Provider；
- Embedded TTS、Physical gaze/expression、Web Avatar；
- 定时 follow-up、cron、主动消息预算重构；
- Tools、Memory 写入或外部副作用；
- 让 LLM 直接决定是否可以开口；
- 把联系间隔解释为用户负面情绪；
- 删除旧 ProactiveService 或统一所有主动链；
- 宣称 mock timeline 已证明真实传感器链可用。

### 7.1 Phase 3A 兼容路径边界

旧 `POST /api/v1/cognition/observations` 与人格实验室兼容区继续保留 Phase 3A 的单 Observation 语义；其中 `affective_lab_manual` 仍需要操作者明确确认，旧自动 Observation 路径也尚未统一到 Phase 3B 的独立 opportunity 合同。它们不得作为“自然主动”验收证据，也不得用来证明用户未直接向 Alia 说话。

是否停用或迁移这条兼容路径属于后续显式范围。Phase 3B 的合同与本次验收只适用于新的 `context-observations → opportunities → generation → delivery` 主链。

## 8. 验收不变量

出现任一情况，本阶段不得通过产品验收：

- 页面刷新、轮询、reconcile 或纯时间流逝在没有既存 Phase 3B work 时产生新主动消息；
- Phase 3B context observation 提交后没有独立 opportunity 便直接正式投递；
- 用户对 Alia 的直接发言被标成主动开场；
- Alia 在用户与他人的真实对话中插嘴；
- 历史 Thought 使用没有时间限定的“尚不适合插话”，导致后续 `conversation_ended` 仍被模型当作当前禁令；
- selected spoken action 进入 Generator 后，LLM 又因社交时机偏好否决服务端授权；
- 模型输入没有服务端派生的 `expected_dialogue_act`，或输出 act 被允许根据通用 action 与语义意图自行猜测；
- contact gap 被写成用户 sadness；
- active real turn、不可达、边界或总静音命中后仍调用 Generator 或投递；
- 正式消息来自硬编码 renderer、mock preview 或生成失败 fallback；
- Provider 被业务逻辑写死为 DeepSeek；
- 前端写死 provider/model，或无法关联 generation、Decision 与 receipt；
- 新 `invalid_output` 没有稳定失败码、失败码泄露模型/用户原文，或前端接受未知/状态错配的失败码；
- 已知输出预算耗尽仍被误报为 `non_json`，或系统通过 trim、fence stripping、JSON 抽取、repair、重试来掩盖不合规输出；
- 未配置 reasoning mode 的既有 profile 被悄悄改写，或未知/OpenAI endpoint 收到 Provider 私有 `thinking` 字段；
- 一个事件因重试、刷新或恢复调用 Provider/投递两次。
- API 在 selected spoken generation/delivery 尚未终态时返回 `200 + not_attempted`；处理中只能返回现有 409，并要求同 key 重试。

## 9. 状态声明

本文冻结的是 Phase 3B 的产品语义和工程边界。代码、真实 PostgreSQL 测试、Web build 与六个 mock timeline 的浏览器技术预验收已完成；1.3 针对实际出现的 `non_json` 增加 Provider-neutral reasoning 控制、1024-token opening profile、Prompt v3 与 typed truncation 诊断；1.5 进一步以 Provider-neutral `expected_dialogue_act` 消除 `action=gentle_question` 与 `initiative_kind=social_check_in` 的歧义，并升级为 Prompt v4。两次整改都保持一次调用、严格校验与失败静默边界。当前测试 Provider 的新运行仍需产品所有者在重启加载最新代码后手动复核。最终实现证据、当前限制与产品签字记录在配套技术书中。
