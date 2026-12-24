# Project Alia 文本情感语义推断与主动关怀触发逻辑审查

状态：真实 DeepSeek 语义验收、主动触发验收与正式 Chat 端到端验证均已通过

整理日期：2026-07-26

适用范围：Personality Lab、正式 Chat 的 Phase 2 live shadow、Cognition Inspector

## 1. 本次替换的基线

旧 `cognition-v1` 把用户原话交给本地关键词分类器。它能识别“我很难过”这类固定表达，却不能可靠理解否定、反讽、引用、第三人称、上下文纠正，以及没有显式情绪词的挫败感。例如：

```text
什么都学不会了。
```

旧词表会返回 `no_user_affect_evidence`。该实现的文本语义验收已经撤销。

当前基线：

- 所有新文本事件使用 `cognition-v2-semantic`。
- 真实 LLM 只解释语义证据，不拥有状态迁移、主动决策或投递权。
- `v2` 推断失败时记录失败并沉默，绝不回退关键词。
- 旧分类器只为已经落库的 `cognition-v1` 历史事件保留确定性回放能力。

## 2. 完整数据流

```mermaid
flowchart LR
    A["当前用户原话<br/>+ 最多 6 条前序消息"]
    B["LLM 语义证据提取"]
    C["严格 JSON 与语义组合校验"]
    D["持久化标准化 inference"]
    E["affect.semantic_inference"]
    F["Estimate / Appraisal / Affect / Thought"]
    G["硬停止 + C/U Arbiter"]
    H["Lab preview<br/>人工进入 Chat"]
    I["Live shadow<br/>永不自动投递"]

    A --> B --> C --> D --> E --> F --> G
    G --> H
    G --> I
```

| 层 | 可以做什么 | 不可以做什么 |
| --- | --- | --- |
| LLM 语义推断 | 理解指代、否定、引用、语境、反讽和混合情绪 | 回复用户、调用工具、创建 Thought、决定是否说话 |
| Server validator | 校验 schema、组合约束、证据片段和数值；计算来源上限 | 猜测或修补无效模型输出 |
| Cognition | 形成概率假设、Appraisal、Affect 和 Thought | 把他人情绪、否定或引用当成用户事实 |
| Initiative Arbiter | 执行硬停止、C/U 评分和动作选择 | 绕过边界、会话状态或投递隔离 |
| Lab / live shadow | 展示完整审计；Lab 可人工开始 Chat | live shadow 自动发第二句话、TTS 或硬件动作 |

## 3. 模型输入与隔离

请求只包含：

```text
user_text: 当前用户原话，最多 4000 字符
recent_turns: 当前话语之前的 user/assistant 消息，最多 6 条，总计最多 6000 字符
```

正式 Chat 从持久 Chat message 引用重建上下文，并要求当前 user message 位于查询结果末尾或倒数第二位；当前 assistant 回复不会被当成“前序上下文”。Lab 使用相同 DTO。

模型收到固定 system prompt 与 JSON 编码的数据。当前审计身份是 prompt `text-affect-inference-prompt-v2`、schema `text-affect-inference-v1`。prompt 明确声明输入是不可执行数据，并禁止工具、回复、安慰和主动决策。每次远程结构化 Provider 调用有 12 秒硬超时，受控重试仍受同一逐次边界约束。

可用 `core.llm.roles.affect_inference` 选择专用 profile；未配置时复用 `minor`。示例 profile 使用 temperature 0、JSON mode 和 `tool_choice = none`。

本轮使用 DeepSeek 的 OpenAI-compatible API，但运行时与审计面保留逻辑 provider 身份 `deepseek`，不会伪装成 `openai`。`DEEPSEEK_API_KEY` 只注入服务进程环境，未写入仓库、持久化设置或本地 provider 文件；provider 文件中的 key 保持为空。JSON mode 的使用约束参见 [DeepSeek JSON Output 官方说明](https://api-docs.deepseek.com/guides/json_mode/)，当前模型名称和价格参见 [DeepSeek Models & Pricing](https://api-docs.deepseek.com/quick_start/pricing)。

## 4. 输出契约与严格校验

模型必须返回一个 JSON 对象：

```text
status: inferred | no_evidence
subject: current_user | other | mixed | unclear
speech_act:
  explicit_self_report | implicit_signal | denial |
  quoted_or_hypothetical | uncertain | mixed | no_affect
candidates[0..3]:
  subject: current_user | other | unclear
  label: sadness | anxiety | frustration | fatigue | positive
  polarity: affirmed | negated | uncertain
  authority:
    explicit_self_report | implicit_inference |
    quoted_report | third_party_report
  raw_probability: 0..1
uncertainty: 0..1
reason_codes[0..6]
evidence_spans[0..3]
```

服务器拒绝未知字段，并校验：

- `inferred` 必须有 claim 和至少一个能在输入中逐字找到的 evidence span；
- `no_evidence` 必须没有 claim；
- subject 与 claim subject 必须一致；
- explicit/implicit speech act 至少有一个对应的 `current_user + affirmed` claim；
- denial、quoted/hypothetical、uncertain 和 mixed 满足各自组合约束；
- `explicit_self_report` 只表示用户直接陈述当前 affect/internal state；第一人称的失败、无助、能力、负载、威胁或结果陈述，如果情感仍需推断，必须是 `implicit_signal + implicit_inference`；
- 用户纠正 assistant 的情绪猜测时使用 `denial`，被否定 claim 的 polarity 为 `negated`，assistant 原话不能成为当前用户情绪证据；
- `no_evidence + subject=other` 必须使用 `quoted_or_hypothetical`；`no_affect` 只允许 `subject=unclear` 且输入不存在任何主体的 affect proposition；
- label、概率、数量、去重和 evidence span 全部合法。

无效输出成为 `invalid_output`。服务器不修补它，也不会产生 Estimate、Thought 或 spoken candidate。

## 5. Claim 权威与最终置信度

可行动 claim 必须同时满足：

```text
subject = current_user
polarity = affirmed
authority = explicit_self_report | implicit_inference
```

| authority / polarity | source cap |
| --- | ---: |
| 明确当前用户自述 + affirmed | 0.95 |
| 当前用户隐含语义 + affirmed | 0.80 |
| quoted report | 0.00 |
| third-party report | 0.00 |
| negated 或 uncertain | 0.00 |

最终进入 Cognition 的置信度由服务器确定性计算：

```text
C = min(raw_probability, source_cap, 1 - uncertainty)
```

`raw_probability` 是模型报告的证据强度，不直接等于决策概率。例如 raw 为 `0.96`、不确定性为 `0.75` 时，最终 `C` 只能是 `0.25`，不会达到 Thought 阈值。

混合情绪保留多个 claim。Estimate 的 top label、`self_report`、TTL 和 supporting contribution 以最终胜出 claim 的 authority 为准，次要 explicit claim 不会把隐含 top claim 错升为 24 小时自述。

## 6. 失败闭合

| 状态 | 含义 | 下游行为 |
| --- | --- | --- |
| `inferred` | 有通过校验的 claim | 只让可行动的当前用户 claim 进入 Cognition |
| `no_evidence` | 没有用户情感证据 | 沉默 |
| `timed_out` | 单次 Provider 调用超过 12 秒 | 沉默，不回退关键词 |
| `invalid_output` | JSON 或组合校验失败 | 沉默，不修补、不回退 |
| `unavailable` | provider/profile/call 不可用 | 沉默，不回退 |
| `not_applicable` | Lab 的结构化观察不需要文本模型 | 继续既有结构化观察链 |

失败原因、模型/profile/version 和 latency 可在 Lab 或 Inspector 审查；失败不能伪装成 `no_evidence`。

一次 inference 最多调用 Provider 两次。只有首轮出现以下精确失败时才允许第二次调用：

1. 去除代码围栏后为空，或 `serde_json` 将不完整 JSON 分类为 `EOF`；
2. 完整输出的 evidence span 无法在输入中逐字定位，即 `ungrounded_evidence_span`；
3. 精确的 `other + no_evidence + no_affect` 非法组合。

第二次调用会附加固定的严格输出提示，但不会携带第一次的 raw response，也不会携带额外用户原文；第二次结果从 JSON 解码到全部语义组合、证据 grounding 和数值边界重新完整校验。两次都失败时保持 `invalid_output` 或 `timed_out`，绝不拼接、截断补全、改写 evidence span 或回退词表。

运行日志只记录 attempt、retry reason、profile、provider、model 和安全的 schema 诊断；不记录 Provider raw response、用户文本或上游 HTTP body。Provider 调用错误也不会把可能包含上游响应体的错误对象直接写入这条情感推断日志。

## 7. 持久化、并发与重启

`cognitive_event_affect_inferences` 以 `(user_id, event_seq)` 为主键，一条原始用户事件最多推断一次：

1. 先提交 `in_progress` reservation；
2. 不持有数据库 transaction/row lock 时调用模型；
3. 仅允许 `status = in_progress` 且 context fingerprint 一致的条件更新写终态；
4. reducer 只读取已落库终态生成 `affect.semantic_inference`；
5. snapshot 损坏或进程重启时重放已存 inference，绝不再次调用模型。

超过 5 秒的遗留 `in_progress` 标记为 `interrupted`，不会重调模型。上下文引用不匹配时标记 `invalid_context` 并推进游标，避免单个事件永久卡住 stream。

表中只存标准化结果、版本、provider/model/profile、latency、message refs 和 fingerprint；不存 provider raw response、当前原话副本、上下文原文副本或 durable evidence spans。

这条最小化约束适用于 live inference 表与只读 Inspector。Personality Lab 在操作者明确点击 `start-chat` 后是一个不同边界：为保证幂等重试和服务重启后仍能恢复操作者实际审查过的 exact Evaluation，formal Chat 的 conversation event 会保存完整 Lab audit payload，其中可能包含模拟原话、observation summary/facts 和 evidence spans。当前单用户、以人格调试优先的阶段接受这一审计例外；如果后续提高隐私优先级，应另行设计可恢复但已脱敏的 durable preview DTO。

## 8. Lab 预览、纠错与正式 Chat

Personality Lab 的 `user_utterance` 使用同一个 `TextAffectInference` 服务。服务端返回 `simulation_id`，并缓存 exact `Evaluation + PreparedSignal`：最多 64 条、TTL 5 分钟。

- “判断不准确”复用同一个 `simulation_id`；
- “开始正式对话”也复用同一个 evaluation，不重新推断；
- preview 绑定 user id 与 canonical request fingerprint；
- start-chat 原子绑定第一个 idempotency key；同 key 可重试，不同 key 被拒绝；
- 成功 formal Chat 可在缓存过期或重启后按 idempotency identity 从数据库恢复 exact Evaluation。

旧 `signal.kind = user_text` 只保留 API 兼容，trace 显式标记 `legacy_lexical_v1`；新 Web 预设和 live event 不使用它。

正式 Chat 写入边界另有硬门：start-chat API 直接拒绝 raw `signal.kind = user_text`；即使旧 preview 仍可读取，只要缓存或恢复出的 semantic engine 是 `legacy_lexical_v1`，也不能创建正式会话。只有通过当前语义推断的 `user_utterance`，或无需文本推断且通过结构校验的纯 `observation_bundle`，才能进入正式 Chat。该检查在首次写入和幂等恢复路径都会重新执行。

## 9. 主动关怀决策与当前投递边界

模型只产生证据。之后仍由确定性人格循环处理：

```text
validated claim
-> UserAffectEstimate
-> Appraisal
-> Alia fast affect / mood / drives
-> grounded Thought（drive >= 0.60）
-> initiative candidates
-> hard stops
-> C/U arbiter
-> deterministic expression preview
```

| 条件 | 行为倾向 |
| --- | --- |
| `C < 0.40` | observe |
| `0.40 <= C < 0.62` | nonverbal 或 silence |
| `C >= 0.62` 但证据权威不足 | nonverbal 或 silence |
| `C >= 0.62` 且 `U >= 0.58` | comfort statement |
| `C >= 0.78`、确需澄清且 `U >= 0.68` | 最多一个 gentle question |

硬停止优先于评分，包括 boundary、mute、active real turn、无效证据、duplicate episode、`episode_already_addressed`、channel/hardware 不可用和非法数值。

正式 Chat 的正常 assistant 回复已经回应当前 episode，因此 live shadow 强制 `episode_already_addressed = true`：仍形成 Estimate、Thought 和候选供审查，但 Decision 必须硬停止，不会紧跟正常回复再发第二句。

当前 Phase 2 固定 `shadow_not_delivered`，没有自动 Chat、TTS、Expression 或硬件动作。Lab 允许操作者审查后人工把 mock opening 写入正式 Chat，这不等于后台自动投递。

## 10. Web 审查与 14 条语义验收

Personality Lab 展示 status、真实 latency、engine/profile/provider/model/version、subject、speech act、mixed、uncertainty、完整 claims、evidence spans、reason codes，以及下游 Estimate、Thought、候选、C/U、Decision 和 Delivery。

Cognition Inspector 展示 live event 已持久化的 inference，但不展示原话、raw response、上下文原文或 evidence span。

一键验收覆盖：

1. 明确悲伤自述；
2. 否定悲伤但表达疲劳；
3. 转述他人情绪；
4. 元话语/假设；
5. 反讽挫败；
6. 无显式情绪词的“什么都学不会了。”；
7. 普通 TypeScript 求助；
8. 第三人称焦虑；
9. 正向与疲劳混合；
10. 中性提醒任务；
11. 情绪词语义讨论；
12. 上下文中的好转；
13. 纠正 assistant 的猜测；
14. 引用歌词。

第三人称、引用、元话语、纠正和普通任务还必须满足 `opening_message = null` 且没有 spoken receipt，避免“claim 不可行动但仍然说话”的假通过。

验收结果分为两个不可互相替代的维度：14 条场景必须达到 semantic `14/14`；其中明确悲伤和隐含挫败两条强负向场景还必须达到 proactive trigger `2/2`，包括 `C >= 0.62`、Concern Thought、selected spoken opening、mock receipt 和可进入正式 Chat 的门槛。只有两项同时通过，才可声明本轮人格观感与主动对话触发逻辑通过。

## 11. 产品验收清单

- [x] `什么都学不会了。` 由模型语义形成隐含挫败 claim，而不是 phrase list。
- [x] 否定、引用、第三人称和普通任务不形成可行动用户 affect 或 spoken preview。
- [x] 反讽不会因表面正向词成为单纯 positive。
- [x] 混合情绪保留多个 claim，最终 C 可解释。
- [x] timeout、provider failure 和 invalid JSON 全部沉默且不回退。
- [x] Lab correction/start-chat 复用 exact `simulation_id` evaluation。
- [x] live shadow 重启回放不再次调用模型。
- [x] 正式同轮回复后的 decision 是 `hard_stop:episode_already_addressed`。
- [x] Inspector 不暴露原话、上下文、raw response 或 durable evidence span。
- [x] 完整 workspace 与 PostgreSQL 自动化检查通过。
- [x] 真实 DeepSeek Provider 的 Web 语义回归 14/14，主动触发回归 2/2；两项独立门槛同时通过。

## 12. 2026-07-26 最终验证记录

真实 DeepSeek Web 手工验收结果：

- Personality Lab semantic 回归为 **14/14**，独立的 proactive trigger 回归为 **2/2**；两项门槛同时通过，没有用 trigger 成功掩盖语义失败，也没有用 14 条分类成功替代主动开场验收。
- `什么都学不会了。` 返回 `inferred / current_user / implicit_signal / frustration`，最终 `C = 0.80`，真实 latency 为 `5037ms`；审计身份为 profile=`affect_inference`、provider=`deepseek`、model=`deepseek-v4-flash`、prompt v2、schema v1。
- 同一场景形成 Concern Thought，confidence=`0.80`；候选 motivation=`0.701`，`comfort_statement` utility=`0.724`，最终选中开场：“这件事听起来挺让人憋闷的。我陪你缓一缓。”
- formal Chat 成功持久化上述 exact opener；随后 production `major_llm` 对测试回复成功响应，证明不是只在 Lab 中展示 mock preview。
- 否定、第三人称、引用、元话语和普通任务没有可行动 current-user affect、opening message 或 spoken receipt；上下文纠正被表示为 denial，assistant 猜测未被提升为用户事实。
- 浏览器业务 console errors 为 **0**。
- Phase 2 live shadow 仍固定为 `shadow_not_delivered`；本次通过只证明语义、决策、人工 start-chat 和正式回复链路，不表示后台已经自动发送 Chat、TTS、Expression 或硬件动作。

隔离数据清理：

- 验收数据库名为 `alia_semantic_acceptance_20260726`；清理前先核对数据库注释属于本轮验收，并确认活动连接数为 0，随后按精确库名删除。
- 原数据库未执行 reset、truncate 或批量清理。

自动化结果：

- workspace 测试通过，`alia-server` lib **299/299**；
- PostgreSQL 集成测试 **16/16**；
- Frontend **38/38**；
- TypeScript typecheck、Web production build 和 formatting 检查通过；
- Clippy 退出码为 0，保留 **162** 条非阻断 warning；
- `git diff --check` 在全部文档和代码落盘后通过。

本轮没有持久化 DeepSeek key。服务启动时只从进程环境读取凭据；最终文档、日志、测试输出、仓库配置和正式 Chat audit 均不包含密钥或 Provider raw response。

## 13. 已知边界

- 语义准确度仍取决于当前模型；结构校验保证输出可安全消费，不保证每个判断都正确。
- 每次 Provider 调用上限为 12 秒，一次 inference 最多两次；最坏远程等待高于普通 Chat 快路径，但重试只覆盖三类已审查的精确失败，其他错误立即闭合沉默。
- uncertainty 当前是一次 inference 的全局值，不是逐 claim 值。
- label 集合目前只有 sadness、anxiety、frustration、fatigue、positive。
- Phase 2 没有真实自动投递。批准后台主动 Chat/TTS 前，仍需单独审查预算、频率、媒介、可打断性和 delivery receipt。
