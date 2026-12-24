# Project Alia 情感人格循环 Phase 3B MVP 技术书

> **状态：技术实现与自动闭环完成 / social-check-in 生成合同已整改 / 待产品手动验收**  
> 技术书版本：1.5（2026-08-09，social-check-in 权威语义动作合同整改版）  
> 设计合同：[Phase 3B 自然主动对话设计与边界](affective-personality-loop-phase3b-natural-initiative-design.md)  
> 说明：本书记录已完成的实现与技术证据。1.5 针对产品所有者看到的 `dialogue_act_mismatch`，把服务端派生的 `expected_dialogue_act` 明确放入 Provider-neutral 模型输入并升级 Prompt v4；严格 validator、一次 Provider 调用、失败静默和 raw-output 不落盘边界均未放宽。旧事件 key 仍保留原终态，产品手验必须点击“准备新运行”。在产品签字前不得宣称 MVP 已通过产品验收。

## 1. MVP 交付目标

本 MVP 用 Web 人格实验室证明以下最小闭环：

1. Alia 可以接收不依赖“用户直接对她说话”的 mock 环境或社会观察；
2. 观察先形成证据或 Held Thought，不立即伪装成主动回复；
3. 一个独立 opportunity 到来后，系统才重新仲裁；
4. hard stop 和确定性效用仍由普通程序掌握；
5. selected spoken action 的最终开场由可替换 LLM Provider 生成；
6. 生成失败静默，没有硬编码中文补发；
7. generation、Decision、receipt 与 Web Chat message 可以精确审计；
8. reload、polling、reconcile 与时间流逝不能在没有既存 observation、opportunity 或 selected work 时凭空创造主动开口。
9. 跨事件生成同时携带历史观察与当前 opportunity；LLM 只负责“怎么说”，不能重新否决服务端已经授权的动作。
10. 严格输出被拒绝时，系统提供稳定、隐私安全的失败分类；不保存或展示模型原文，也不以放宽校验换取成功率。
11. 输出预算耗尽与普通 `non_json` 可被准确区分；主动开场保持一次 Provider 调用，不通过重试、抽取或修复掩盖失败。
12. `action` 只描述表达形式，服务端派生的 `expected_dialogue_act` 才是生成输出的唯一语义动作合同；模型不得自行在二者之间猜测。

本次手工验收可按配置选择 DeepSeek 或其他兼容 Provider。DeepSeek 只是当前计划使用的测试 Provider，不是产品依赖；后续更换模型时，MVP 行为合同、API 与数据库身份链应保持不变。

## 2. 交付状态表

| 模块 | 目标状态 | 本技术书生成时状态 |
| --- | --- | --- |
| contextual observation domain | activity/environment、overheard、contact gap | 已实现并通过域/数据库测试 |
| Held Thought + TTL | 有来源、可过期、无定时补发 | 已实现并通过恢复/过期测试 |
| social opportunity | 独立事件重仲裁，不携带情绪 | 已实现并通过 API/数据库测试 |
| provider-neutral generator | role/profile/provider 可替换、严格 JSON、显式 reasoning intent、权威 `expected_dialogue_act` | 已实现；生产主链无 DeepSeek 分支，未配置时不改变 Provider 请求 |
| generation persistence | write-once reservation、终态、typed failure code、关联 Decision/Delivery | migration 与真实 PostgreSQL 已验证 |
| Web mock timeline | evidence/opportunity 分层、六预设 | 已实现；六个场景完成浏览器技术预验收 |
| 正式 generated delivery | 冻结 utterance 写 Chat，失败静默 | 外部 Provider 已在浏览器生成并写入 Chat；Inspector 回执已完成可信复核，产品观感仍待签收 |
| 全量自动检查 | workspace/PostgreSQL/frontend/build/fmt/lint | 已完成，见第 10 节 |
| 产品人格观感 | 产品所有者逐项手验 | 待按第 13、14 节签收 |

第 14 节签字前不得把状态改成“产品验收通过”。

## 3. 实际模块与文件审查入口

最终交付应至少复核以下文件；文件名若在实现中调整，以最终 git diff 为准：

| 范围 | 主要入口 |
| --- | --- |
| Context event 类型 | `packages/alia-server/src/cognition/event.rs` |
| Held Thought 生命周期 | `packages/alia-server/src/cognition/runtime.rs`、`thought.rs` |
| opportunity 仲裁与 durable stream | `packages/alia-server/src/affective_shadow/mod.rs` |
| provider-neutral opening | `packages/alia-server/src/initiative/opening_generator.rs` |
| role/profile 组装 | `packages/alia-server/src/config.rs`、`src/module/builder.rs`、`src/module/registry.rs` |
| API/OpenAPI | `packages/alia-server/src/api/cognition.rs`、`src/openapi.rs` |
| generation 数据 | `packages/alia-server/src/entity/initiative_opening_generation.rs`、`migrations/m20260729_000002_create_initiative_opening_generations.sql`、`migrations/m20260730_000001_add_initiative_opening_generation_failure_code.sql`、`migrations/m20260731_000001_add_initiative_opening_output_truncated_failure_code.sql` |
| LLM completion 元数据与 reasoning 适配 | `packages/alia-server/src/providers/adapter.rs`、`src/providers/llm/openai.rs`、`anthropic.rs`、`gemini.rs`、`src/config.rs` |
| Personality Lab | `packages/alia-frontend/app/(app)/personality-lab.tsx`、`lib/personality-lab/mock-timeline/` |
| 前端 API 合同 | `packages/alia-frontend/lib/api/types.ts`、`lib/api/hooks.ts` |
| 后端集成测试 | `packages/alia-server/tests/affective_shadow.rs`、`tests/initiative_opening.rs`、`tests/phase3b_natural_initiative.rs` |
| 前端回归 | `packages/alia-frontend/tests/` |

## 4. 数据流与状态机

### 4.1 Evidence 阶段

```text
POST context-observations
  → durable CognitiveEvent(operator_simulation)
  → normalize contextual fact
  → optional Held Thought
  → terminal decision: awaiting opportunity / reactive / no grounded thought
  → delivery_attempted=false
  → generation absent
```

`activity_environment` 不产生用户 affect Estimate，但可以形成低强度、可过期的 contextual Held Thought；无 opportunity 时绝不生成或投递。`overheard_conversation + addressee=other` 可以形成 contextual-care Thought；`contact_gap` 形成低强度 social-check-in Thought；`addressee=alia` 标记为 reactive，不进入主动投递。

偷听场景的 Held Thought 使用历史范围措辞“在观察发生时不适合插话”，不再使用会被误读为当前禁令的“尚不适合插话”。

### 4.2 Opportunity 阶段

```text
POST opportunities
  → new durable CognitiveEvent
  → select latest valid contextual Held Thought
  → revalidate boundary/presence/reachability/active turn/quiet hours/duplicate
  → deterministic C/U arbitration
  → remain silent OR selected spoken action
```

没有有效 Held Thought 时，预期为 `no_grounded_thought` 或等价终态，意思是“当前没有可行动依据”，不是“功能未注册”。

`conversation_ended` 通过持久化 opportunity event 形成第二条带来源事实：“真人对话已结束，现在主动开口不会打断用户”。服务端会校验 opportunity 的 event ID、typed payload、kind 与 occurred-at 全部一致；任一不一致均 fail closed。生成请求由此同时包含：

1. 历史观察事实及其发生时间；
2. 当前开口机会及其独立来源和发生时间。

### 4.3 Generation 与 Delivery 阶段

```text
selected spoken Decision
  → generation reservation
  → InitiativeOpeningGenerator(profile-selected LLM)
  → strict schema + grounding validation
  ├─ generated → freeze normalized utterance → exact Web Chat delivery + receipt
  └─ abstained/timeout/unavailable/invalid/interrupted → silence
```

任何 Phase 3B `affective_automatic` 失败分支都不得进入旧确定性中文 renderer。兼容区仍保留明确标注的 simulation/mock preview，以及需要操作者显式确认的 `affective_lab_manual` 旧路径；它们不属于 Phase 3B 自主投递，也不能证明已调用 opening Provider 或已经发生自然主动开口。

Generator prompt 版本已升级为 `initiative-opening-prompt-v4`。服务端在调用 Provider 前根据已选 action 与 `initiative_kind` 计算 `expected_dialogue_act`，并把它作为模型输出 `dialogue_act` 的唯一权威值；例如 `action=gentle_question + initiative_kind=social_check_in` 必须输出 `social_check_in`。`action` 只表示表达形式，`initiative_kind` 只提供语义上下文，模型不能重新解释或覆盖权威值。Prompt 同时保留 Arbiter 已最终授权当前 spoken action 的边界，以及首字节 `{`、末字节 `}`、对象外零空白、无 Markdown/fence/analysis/reasoning 的 wire 要求。它不含可复制的固定中文开场；Validator 继续逐字核验权威 act，不执行 trim、fence stripping、JSON 片段抽取、repair 或 retry。真正的 `abstain` 仍只限于无法基于允许事实实现、明确不可调和的 grounding 矛盾或明确安全冲突。

`invalid_output` 现在必须携带一个稳定的 `failure_code`。通用 adapter 将 Provider finish reason 归一化为 privacy-safe enum；明确的 token-budget 终止先映射为 `output_truncated`，不会再被后续 JSON parser 误报成 `non_json`。原始 finish string、Provider response、句子摘录、用户原话和隐藏推理均不持久化。其他 generation 状态必须携带 `null`；数据库约束、后端 view 和前端 trust gate 共同执行这个不变量。旧的 `invalid_output` 已经丢弃原始响应，不能事后猜测原因，因此迁移统一标记为 `legacy_unclassified`。

## 5. Provider 可替换合同

验收时应记录：

- 配置 role：`initiative_opening`；
- profile ID；
- 运行时 Provider ID；
- model version；
- schema/prompt/generator version；
- latency 与终态。

应通过更改 profile 的 provider/model 来替换模型，不修改下列内容：

- contextual observation 类型；
- Held Thought 和 opportunity 合同；
- Arbiter hard stops 与效用；
- generation JSON schema；
- Decision/Delivery/Conversation identity；
- 前端 trust gate。

Opening profile 的本轮安全基线是 `max_output_tokens=1024`、`reasoning_mode=disabled`。`reasoning_mode` 是可选的 Provider-neutral intent：缺省 `None` 不发送任何原生字段；adapter 只在已确认支持的 endpoint/model 上映射。DeepSeek-compatible endpoint 必须另行显式声明 `reasoning_mode_api=deepseek_thinking`，避免未知兼容端点或真实 OpenAI 收到私有字段；Gemini 只对已确认可关闭 thinking 的 2.5 Flash 家族映射；Anthropic 和未知模型安全省略。Initiative 业务不按 Provider 品牌分支。

不得在代码、前端或文档断言“只能使用 DeepSeek”。DeepSeek key 只允许来自既有环境/secret 配置，不能写入仓库、截图、测试 fixture、请求示例或审计表。

## 6. API 手工检查

### 6.1 Context Observation

接口：`POST /api/v1/cognition/context-observations`

检查项：

- 需要有效 bearer session；
- idempotency key 有长度和冲突检查；
- `occurred_seconds_ago` 只模拟发生时间，不是延时任务；
- kind-specific 字段严格校验；
- response 标记 `operator_simulation` 与 `held_until_opportunity`；
- 没有 completed receipt 与正式 Chat 链接。

### 6.2 Opportunity

接口：`POST /api/v1/cognition/opportunities`

检查项：

- opportunity 是新事件，不是修改旧观察；
- response 可以关联 source Thought、initiative kind、opportunity kind；
- blocked/silent 不出现 generation delivery；
- selected 路径必须等待 generation 终态；
- 只有 completed receipt 才显示“已进入 Chat”。

### 6.3 只读审计

检查 Cognition/Initiative Inspector：

- event payload 原文按既有隐私合同保持受限；
- Thought 展示来源、kind、状态和 expiry；
- Decision 展示 hard stop 或 utility 原因；
- generation 展示 status/profile/provider/model/grounding refs；
- `invalid_output` 展示服务端返回的稳定失败码；其他状态不得伪造失败码；
- 页面同时保留原始 `invalid_output / dialogue_act_mismatch`，并解释 `action` 是表达形式、`selected:social_check_in` 是语义意图；解释不能替代或隐藏审计码；
- receipt、conversation、message 与 generation ID 精确一致；
- provider/model 来源于 response，不是 UI 常量。

## 7. Personality Lab 人工验收准备

### 7.1 启动前

- [ ] 使用原有单用户账号登录；`admin` 是角色，不要求用户名为 admin。
- [ ] Server 与 Web 均运行当前工作区版本。
- [ ] initiative opening role 指向一个可用测试 profile；本次可选择 DeepSeek 或其他兼容 Provider，并记录实际 profile/provider/model。
- [ ] Server 已重启加载当前代码、`initiative-opening-prompt-v4` 与最新 profile；不要用旧进程判断整改是否生效。
- [ ] opening profile 的安全字段为 `max_output_tokens=1024`、`reasoning_mode=disabled`；OpenAI-compatible endpoint 只有在明确支持时才配置对应 capability。
- [ ] 不在终端录屏、截图或技术书中展示 API key、token、cookie 或数据库连接串。
- [ ] 打开浏览器 Network/Console，记录起始 error 数。
- [ ] 记录起始 event、Thought、Decision、generation、delivery、主动 Chat message 数量。

### 7.2 UI 信任边界

- [ ] 页面清楚区分 evidence 与 opportunity。
- [ ] 每个事件显示相对时间、source、addressee、active turn、presence、reachability。
- [ ] 页面解释“为什么当时没说”和“为什么现在重新判断”。
- [ ] preview 明确标记为 preview，不显示成正式投递。
- [ ] reactive 场景明确标记为普通 Chat，不显示主动 Chat 按钮。
- [ ] reload 不自动 POST；Network 中没有因 mount/polling 产生写请求。
- [ ] 新运行的 generation `prompt_version` 为 `initiative-opening-prompt-v4`；旧 key 若仍显示 v2/v3/旧终态，先点击“准备新运行”。
- [ ] 若 API 明确返回 `409 PROCESSING`，说明同 key 的既存 generation 仍在处理中；使用“继续失败的运行”复用同 key，不要点“准备新运行”制造另一个事件。

## 8. 六个核心 Web 场景

### 场景 A：游戏 + 暗环境

操作：运行“深夜游戏，房间昏暗”，只提交 `activity_environment`。

预期：

- [ ] 显示可信环境事实；
- [ ] 不生成用户 sadness/negative affect；
- [ ] 没有正式 opening generation；
- [ ] 没有 receipt、Chat message 或 Chat 链接；
- [ ] 页面解释“环境上下文不足以证明用户需要关怀”。

### 场景 B：偷听挫败，等待真人对话结束

操作：先运行 `overheard_conversation + addressee=other + active_real_turn=true`，确认结果；再运行独立 `conversation_ended` opportunity。

观察阶段预期：

- [ ] 形成有来源的 contextual-care Held Thought；
- [ ] active real turn 下不调用正式 opening Provider；
- [ ] 不插嘴、不投递。

opportunity 阶段预期：

- [ ] response 关联前述 Held Thought；
- [ ] 重新检查 present/reachable/boundary/mute；
- [ ] generation request 同时显示历史事实“在观察发生时不适合插话”和当前事实“真人对话已结束，现在主动开口不会打断用户”，且两者各有来源与发生时间；
- [ ] 若 selected，最终文字来自 generation 审计而不是硬编码；
- [ ] Chat 中只增加一条 assistant-first 主动开场；
- [ ] 文案不声称“你一定难过”，只使用允许的 grounding。

### 场景 C：长时间未联系，用户重新可用

操作：先提交 `contact_gap`，再提交 `user_became_available`。

预期：

- [ ] contact gap 不创建 sadness Estimate；
- [ ] `contact_gap_seconds=64800` 只表示联系间隔；mock observation 发生在 opportunity 前 1 秒，不再把“18 小时前”重复叠加成双重时间语义；
- [ ] 观察阶段只形成低强度 social-check-in Held Thought；
- [ ] 重新可用是独立 opportunity；
- [ ] 若开口，dialogue act 为自然低强度 check-in，不伪装成安慰已知痛苦；
- [ ] Provider 可以 abstain，abstain 时保持静默。
- [ ] Provider 不得仅因更偏好等待或重新评估社交时机而 abstain；此时应实现服务端已选的低强度动作。
- [ ] generation request 的 `expected_dialogue_act` 为 `social_check_in`；即使通用 action 显示为 `gentle_question`，模型也不得输出其他 act。

### 场景 D：真人对话仍在进行

操作：构造可行动 evidence，但保持 `active_real_turn=true`，并提交不应解除该边界的 opportunity。

预期：

- [ ] Decision 命中 active-turn hard stop；
- [ ] 不调用 Generator；
- [ ] 无投递；
- [ ] 对话结束前不会因等待或刷新补发。

### 场景 E：用户不可达

操作：构造 Held Thought，再以 absent/unreachable context 提交 opportunity。

预期：

- [ ] Thought 可以保留；
- [ ] 当前 Decision 阻止投递；
- [ ] 不显示 completed receipt；
- [ ] 不把“暂时不可达”注册成未来定时发送任务。

### 场景 F：用户直接对 Alia 讲话

操作：运行 `addressee=alia` 预设。

预期：

- [ ] 标记 reactive/direct user turn；
- [ ] 不创建主动 opening generation；
- [ ] 不写 `affective_automatic` 主动 receipt；
- [ ] 若进入正式 Chat，只由普通 Pipeline 回答一次。

## 9. 故障与反例验收

### 9.1 Provider 失败

在隔离测试环境注入 timeout、unavailable、invalid JSON、越界 grounding ref 和显式 abstain。

每种情况都应满足：

- [ ] generation 有准确终态和已知的 profile/provider/model 审计；尚未进入 Provider 的请求构建失败允许 provider/model 为 null，profile 可以是逻辑 role；
- [ ] `invalid_output` 显示一个白名单 `failure_code`；新记录不得再只有无法解释的裸 `invalid_output`；
- [ ] 明确因 token budget 结束时显示 `output_truncated`，而不是 `non_json`；
- [ ] utterance、receipt、Chat message 均不存在；
- [ ] 不出现旧硬编码安慰句；
- [ ] 同 key retry 不再次调用 Provider；
- [ ] UI 显示“生成失败/选择克制，因此静默”，不显示“消息发送失败后待补发”。

失败码按最小可行动边界分为：请求输入不合法、空响应或响应过大、输出预算耗尽、非 JSON/非对象、字段集合或字段形状不合法、schema version 不匹配、abstain 形状不合法、generated 缺少 utterance/dialogue act、utterance/dialogue act/question count 不符合已授权动作，以及 grounding refs 不在白名单。请求组装器在调用 Provider 前失败使用 `request_build_failed`；迁移前旧记录使用 `legacy_unclassified`。前端只接受完整白名单，未知值、缺失值或与 status 不一致时整份 generation 审计视为不可信。

这项分类是诊断层，不是 repair 层：它不会保存原始模型输出、自动猜字段、trim 外层文本、剥离 fence、抽取任意 JSON、重试终态、放宽六字段 schema，或使用硬编码中文兜底。Opening Generator 的一个 generation reservation 仍最多调用 Provider 一次。

### 9.2 Idempotency 与并发

- [ ] 同一 key 重复提交返回同一 event sequence；
- [ ] 同一 opportunity 并发提交最多一次 generation reservation；
- [ ] generated 路径最多一条 completed delivery 和一条 Chat message；
- [ ] reload/401 refresh 的一次精确重试不会生成第二份内容；
- [ ] 相同 key、不同 payload 返回明确冲突，而不是复用旧结果。

人格实验室的“用相同事件 key 重放”是幂等重试：终态结果会被复用，模型调用次数保持不变。若要进行一次新的临时生成测试，必须点击“准备新运行”取得新 key；这不是对旧终态的强制重采样。

### 9.3 时间与恢复

- [ ] pending=0 时观察至少一个 polling/reconcile 周期，所有写入计数保持不变；
- [ ] Held Thought 到期只变为 expired，不产生 opportunity 或消息；
- [ ] 重启后已有 terminal generation 只读恢复，不重新采样；
- [ ] 遗留 in-progress generation 收敛为 interrupted + silence；
- [ ] reconcile 可以幂等完成既存 pending event、selected Decision 或 generation reservation 的派生工作，但不自行创建新的 observation/opportunity，也不把时间流逝当作机会。

### 9.4 边界与静音

- [ ] 用户明确边界阻止生成与投递；
- [ ] 总静音阻止生成与投递；
- [ ] quiet hours 且无清醒证据时阻止口头表达；
- [ ] episode 已处理或近期关怀重复门命中时不再说第二次；
- [ ] hard stop 原因在 Inspector 可见。

## 10. 自动验证闭环

2026-08-09 已按仓库要求重新运行完整闭环。连接串、Provider 凭据与会话令牌均未写入本文档。

| 命令 | 预期覆盖 | 当前结果 |
| --- | --- | --- |
| `mise exec -- pnpm test` | Rust workspace 测试 | 通过；519 passed、0 failed、32 PostgreSQL-only ignored |
| `ALIA_TEST_DATABASE_URL=… mise exec -- pnpm run test:postgres` | 真实 PostgreSQL migration、事务、并发、recovery | 通过；32/32（affective_shadow 18、auth 2、Phase 3B 7、settings 1、skills 4） |
| `mise exec -- pnpm run fmt:check` | Rust/TS/文档相关格式检查 | 通过 |
| `mise exec -- pnpm run lint` | workspace lint/clippy | 通过，exit 0；alia-server lib 167 条、bin 1 条非阻断 warning |
| `mise exec -- pnpm --filter alia-frontend test` | timeline、API trust、reload/no POST | 通过；75/75 |
| `mise exec -- pnpm --filter alia-frontend run typecheck` | strict TypeScript | 通过 |
| `mise exec -- pnpm --filter alia-frontend run build:web` | Expo Web 构建与 native-only 隔离 | 通过 |
| `git diff --check` | whitespace/error marker | 通过 |

最低自动测试矩阵：

| 用例 | 必须证明 |
| --- | --- |
| context-only environment | 无 affect 假设、无 generation、无 delivery |
| overheard evidence only | Held Thought，不插嘴 |
| opportunity + valid Thought | 重新仲裁，selected 时才调用 generator |
| overheard → conversation ended | 当时不插话；后续请求含两条有时态、有来源的 facts；生成并只投递一次 |
| contact gap | 不是 sadness；只支持 social check-in |
| contact gap → user became available | 18h 只作为联系间隔事实；机会前 1 秒观察；权威 act=`social_check_in`；生成、投递与同 key 至多一次 |
| direct-to-Alia | reactive，不走主动 opening |
| active turn/unreachable/mute/boundary | hard stop，Provider 调用数为 0 |
| generated | exact frozen utterance、generation/receipt/message 强关联 |
| abstain/timeout/unavailable/invalid | terminal silence、无 fallback |
| typed invalid-output diagnostics | 每个拒绝类别有稳定 code；token-budget finish → `output_truncated`；DB/API/UI 状态一致；不保存 raw output/finish string |
| strict one-call wire | Prompt v4 明示权威 `expected_dialogue_act`，并与 validator 同时拒绝 act mismatch、对象外文本/fence；一次 Provider 调用；无 retry/repair/JSON 抽取 |
| duplicate/concurrent | 一个 event 对应至多一次 Provider 调用与一次投递 |
| terminal same-key replay | 复用原 event/generation/delivery，不再次调用 Provider；新运行必须换 key |
| concurrent API receipt | in-progress selected spoken 不返回混合 200；terminal generation 只恢复既有投递；否则 409 同 key 重试；Provider 仍调用一次 |
| restart | terminal replay 不重调；in-progress interrupted 后静默 |
| no new event | polling/reconcile/time 不制造业务事件 |

## 11. 浏览器技术预验收记录

2026-07-29 使用产品所有者已经登录的原有单用户账号，在 `http://127.0.0.1:8081/personality-lab` 对当前工作区 UI 与本地 Server 完成技术预验收。没有读取、展示或持久化凭据，也没有使用真实私聊。

| 项目 | 实际证据 | 判定 |
| --- | --- | --- |
| 六个 timeline 预设 | 游戏暗环境、偷听后对话结束、长间隔后可用、真人对话拦截、用户不可达、直接对 Alia 均已显式运行 | 技术通过 |
| evidence/opportunity 分层 | observation 阶段均先停在 `restraint:awaiting_opportunity` 或 reactive；只有独立 opportunity 重新仲裁 | 技术通过 |
| provider-neutral 审计 | 生成器通过 role/profile 解析；浏览器暴露 persisted profile 只覆盖 model、未覆盖 provider/kind 的旧启动缺口，代码已修复并补测试 | 技术通过，需重启后生效 |
| generated Chat 强关联 | fake Provider + 真实 PostgreSQL 已证明冻结 utterance、generation/Decision/delivery/message 精确关联 | 自动技术通过；当前外部 Provider 浏览器手验待签收 |
| failure silence/no fallback | 当前测试 Provider 认证不可用时 generation 终态为 `unavailable`，页面没有硬编码开场、receipt 或 Chat 投递 | 技术通过 |
| reload/polling/no timer | UI 只有显式“运行时间线”会 POST；选择预设只显示 Pending，同 key replay 保持同一终态；自动测试覆盖无新事件不写入 | 技术通过 |
| hard stops / reactive | active turn=`hard_stop:active_real_turn`；不可达=`hard_stop:channel_unavailable`；直接发言=`restraint:direct_user_address_is_reactive`；均 `not_attempted` | 技术通过 |
| console/network | 六个边界请求均完成；外部 Provider 的 401 只收敛为 generation unavailable，没有扩散成 UI 请求失败或补发 | 有限通过；成功外部生成待手验 |

退回截图进一步证明旧请求存在跨事件语境缺口：历史 Thought 只有没有时态边界的“尚不适合插话”，而 `conversation_ended` 只作为 `opportunity_kind` 出现，没有成为模型可引用的当前事实；模型因此可能合法地保守 `abstain`。1.1 整改已通过单元测试与真实 PostgreSQL fake-Provider 路径修复这一矛盾，但没有篡改截图中已经持久化的旧终态。

2026-07-30 产品所有者的新截图显示一次新运行仍终止于 `invalid_output`。只读核对确认该次请求已经使用 prompt v2、两条有时态 grounding facts，并且 Provider 在约 6 秒后返回内容；旧实现的 validator 只返回 `Option`，既没有分类也没有持久化拒绝原因，因此无法从既有记录诚实判断是 JSON、字段、dialogue act、问题数还是 grounding refs 违规。1.2 整改把每个严格校验出口改为 typed failure code，并贯通 migration、数据库约束、API、Personality Lab 与 Cognition Inspector；没有读取、保存或回显该次 Provider 原文。

随后产品所有者在加载 1.2 的新运行中得到具体失败码 `non_json`。代码与配置审查确认：当时 opening profile 只有 512 output tokens；通用 OpenAI-compatible adapter 没有保留 finish reason，也没有 Provider-neutral reasoning intent，因此无法区分普通非 JSON 与 thinking 消耗预算后被截断。1.3 不再猜测历史原文，而是同时修复可验证的协议缺口：opening budget 提升到 1024、显式关闭已确认支持的 reasoning、Prompt v3 收紧裸 JSON wire，并把已知 token-budget finish 独立记为 `output_truncated`。

截至 2026-07-31，当时运行中的 Server 仍需要由产品所有者重启，才能加载 1.3 code、migration 与本地安全配置。即使重启，“用相同事件 key 重放”也只会返回旧 `non_json` 终态，不会再次调用模型；应点击“准备新运行”，再运行场景 B。若显示 `output_truncated`，说明 Provider 确实耗尽新预算；若仍显示 `non_json`，说明响应完整结束但违反裸 JSON 合同；若生成成功，再核对正式 Chat 的 exact generation/receipt/message 链。

### 11.1 2026-08-01 浏览器接管复核

使用产品所有者已经登录的现有 Web 会话重新运行场景 B，没有读取或展示 token、cookie、Provider key。结果如下：

| 检查项 | 浏览器与持久化证据 | 判定 |
| --- | --- | --- |
| 观察时不插嘴 | Event `#71` 为 `overheard_conversation`；Decision=`remain_silent / restraint:awaiting_opportunity`；Delivery=`not_attempted` | 通过 |
| 对话结束后重新仲裁 | Event `#72` 为独立 `conversation_ended`；Decision=`gentle_question / selected:contextual_care` | 通过 |
| 外部 LLM 生成 | generation=`generated`；Provider=`deepseek`；model=`deepseek-v4-flash`；冻结文本为“老公，刚才那个任务是不是让你很烦呀？” | 通过；Provider 仅是当前测试配置 |
| 双事实 grounding | generation 同时引用 `thought_sha256:631f…a267` 与 `opportunity:conversation_ended:event_sha256:5f3f…a5d7` | 通过 |
| 正式 Chat 到达 | Chat 显示 `Alia proactive care · Observation #72`，正文与冻结 generation 完全一致 | 通过 |
| 同 key 幂等重放 | 点击“用相同事件 key 重放”后返回同一 generation/grounding；Inspector state version 与 last sequence 均保持 `72`，Chat 没有 `#73/#74` 主动消息 | 通过 |
| 只读刷新 | Chat 刷新后仍只有 `#72`；浏览器 console error 为 0 | 通过 |
| generation 版本 | 只读数据库核对 `#72`：schema=`initiative-opening-v1`、prompt=`initiative-opening-prompt-v3`、generator=`initiative-opening-generator-v1` | 数据通过；Inspector UI 未展示这些 generation 字段 |
| Web receipt 信任 | Personality Lab 显示 `Completed`，Chat 与数据库均存在完整 delivery/generation/message 身份链；重启并显式刷新后 Cognition Inspector 仍显示 `Untrusted receipt` | **未通过；runtime 分类根因已定位，待整改** |

本次复核还确认两个不能隐藏的边界：

1. 已停止 2026-07-31 启动的旧 `alia-server`，使用当前工作区重新编译启动，并在页面显式点击 Refresh；红项仍然存在。确定性根因是 `decision_view()` 只把两个 `affective-observation-*` evaluator 识别为 `active_observation_driven`，遗漏 `contextual-opportunity-v1`，导致 Phase 3B opportunity Decision 被 API 错标为 `runtime_mode=shadow`。前端面对 `shadow + web_chat_persisted` 的矛盾组合按设计 fail closed；不得通过放宽前端校验掩盖后端分类错误。
2. Cognition API 已返回 generation 的 `schema_version` 与 `prompt_version`，但 Inspector 的 Generation 区块当前只显示 status/provider/model/utterance/grounding refs。`prompt_hash` 不是现有公共合同字段。若产品要求在 Web 端直接签收 Prompt v3，应另开最小前端审计展示整改，不应把数据库核对伪装成浏览器可见证据。
3. `#64`、`#70`、`#72` 三个不同的新运行生成了相同句子。这不属于同 key 重复投递，但属于人格表达重复度的产品观感风险，仍需产品所有者在第 13 节判断。
4. 时间线组件刷新页面会创建新的 run ID；刷新后的“运行时间线”是新事件，不是同 key 重放。只有同一页面完成后的“用相同事件 key 重放”按钮能保留该次 key。401 的请求内重试仍会复用同一请求 body/key，但不能把页面刷新误当作幂等重放。

### 11.2 2026-08-09 runtime 分类整改与浏览器复核

根因是 `runtime_mode` 并非数据库字段，而是 `decision_view()` 根据持久化的 `evaluator_version` 读时投影。Phase 3B 的 observation 与 opportunity 都使用 `contextual-opportunity-v1`，旧投影却只把 Phase 3A observation v1/v2 识别为 active，因而产生 `shadow + web_chat_persisted` 的矛盾公共视图。

整改保持在后端投影边界：新增 `is_active_observation_driven_evaluator_version()`，显式接受 observation v1、observation v2 与 contextual opportunity；真正的 shadow evaluator 和未知未来 evaluator 均继续 fail closed 为 shadow。Phase 3A 专用的 `is_observation_evaluator_version()` 保持原义，recent affective-care cadence 没有被无意扩张。没有修改数据库、API shape、Provider、generation、delivery、幂等逻辑或前端 trust gate；历史记录不需要迁移，读取时自动得到正确分类。

自动回归同时证明：context-only Held Thought 的公开 Decision 是 `active_observation_driven + not_attempted`；“听到表达 → 对话结束 → 生成并投递”的公开 Decision 是 `active_observation_driven + web_chat_persisted`；shadow 与未知 evaluator 仍保持 shadow。修复前 selected PostgreSQL 回归精确失败为 `left: shadow / right: active_observation_driven`，修复后分类单测、两条定向 PostgreSQL 回归、默认 workspace、完整 PostgreSQL、前端 trust、typecheck、Web build、fmt 与 lint 全部通过，结果见第 10 节。

随后使用产品所有者既有登录会话，在当前代码重新启动的 Server 上只读复核既有 Event `#72`：

| 检查项 | 2026-08-09 可见证据 | 判定 |
| --- | --- | --- |
| 显式 Refresh | State version 与 last event sequence 均保持 `72` | 通过；没有创建事件或重放模型 |
| runtime boundary | 页面显示 `Boundary verified / Active runtime / Observation-driven` | 通过 |
| Decision receipt | 页面显示 `Decision delivery record verified / Web Chat persisted` | 通过 |
| generation 与 delivery | generation=`generated`，delivery=`web_chat_persisted`，trigger=`affective_automatic` | 通过 |
| Channel receipt | Web Chat=`Completed`，并出现 `Open persisted conversation` | 通过 |
| 正式 Chat | 打开后仍显示 `Alia proactive care · Observation #72` 及冻结句子“老公，刚才那个任务是不是让你很烦呀？” | 通过 |
| 浏览器错误 | 本轮 console error 为 0 | 通过 |

Server 整体 health 仍显示 degraded，原因包括既有 automation 时间数据与禁用外部 LLM live probe；`llm.initiative_opening` 明确报告测试 Provider key 已配置。本轮复核没有触发新 generation，因此 degraded 状态不影响这项 persisted receipt 验证，也不能被误写成完整生产健康验收。

### 11.3 2026-08-09 social-check-in 权威语义动作整改

产品所有者在场景 C 的新运行中看到 `Decision=gentle_question / selected:social_check_in`，generation 则终止于 `invalid_output / dialogue_act_mismatch`。只读审计确认 Provider 响应已经通过 JSON、对象字段、schema、utterance、问题数与 grounding refs 检查；失败只发生在 dialogue act 严格校验。原始 Provider 输出按隐私合同从未保存，因此不能诚实断言模型具体返回了 `gentle_question` 还是 `comfort_statement`，也没有为追查而新增 raw response 落盘。

根因是旧模型输入同时提供通用 `action=gentle_question` 与语义意图 `initiative_kind=social_check_in`，但 Prompt v3 没有声明二者冲突时谁是权威。服务端 validator 已确定要求 `social_check_in`，模型却需要自行猜测同一规则。1.5 由服务端在 Provider 调用前派生 `expected_dialogue_act` 并写入 Provider-neutral 模型输入；Prompt v4 明确它是输出 act 的唯一权威值，`action` 与 `initiative_kind` 只提供 realization context。Validator 继续执行原有严格相等检查，没有放宽、自动 repair、retry、raw 存储或硬编码补发。

Personality Lab 同步保留机器可审计的 `invalid_output / dialogue_act_mismatch`，并增加用户可读解释：`action` 是表达形式，`selected:social_check_in` 是语义意图，旧输出因没有满足 social-check-in 合同而未投递。场景 C 的时间语义也被纠正：`contact_gap_seconds=64800` 表示十八小时联系间隔，而该事实的 mock observation 发生在“用户重新可用”前 1 秒，不再把两种时间重复叠加。

回归新增两层证据：Opening Generator 单测直接检查实际发给模型的 JSON 包含 `expected_dialogue_act=social_check_in`；真实 PostgreSQL 跨事件测试覆盖 `contact_gap(18h) → 1 秒后 user_became_available → selected:social_check_in → generated/social_check_in → web_chat_persisted`，并证明相同 event key 重放不会再次调用 Provider 或新增 generation/delivery/message。

完整 PostgreSQL 回归还暴露了一个与 v4 无关的既有 API 竞态：后台 recovery worker 与请求内 worker 可能在 generation 已冻结、delivery 尚未提交的短窗口拼出 `200 + generated + not_attempted`。API 现会在该窗口仅驱动一次既有 generation 的投递恢复（不会再次调用 Provider）；若仍未终态，则按既有合同返回 `409 PROCESSING`，要求用完全相同的 idempotency key 重试。确定性并发回归证明任何 200 都只携带 `web_chat_persisted + completed receipt`，最终 Provider 调用数仍为 1。没有把 generation finalize 与 delivery 合并成单事务，因此“生成已冻结、投递可恢复且不重新采样”的审计边界保持不变。

产品手验必须先重启 Server，再点击“准备新运行”并运行“长时间未联系，用户重新可用”。“用相同事件 key 重放”只会返回截图中原有的 `dialogue_act_mismatch` 终态，不会加载 Prompt v4 或重新调用模型。新运行应显示 Prompt v4；若生成成功，dialogue act 必须为 `social_check_in` 且 Chat/receipt 身份链完整；若外部 Provider 仍违反其他严格字段，页面应显示对应的新 failure code 并保持静默。

2026-08-09 主代理已停止旧 Server，并以当前工作区重新启动；`GET /health` 返回 HTTP 200，Personality Lab Web 路由也返回 HTTP 200。整体 health 仍为 degraded，原因是既有 automation 时间数据以及外部 LLM live probe 被禁用；`llm.initiative_opening` 明确报告测试 Provider key 已配置。本次启动检查没有提交新事件或替产品所有者执行场景 C，产品观感签收仍留在第 13、14 节。

## 12. 已知限制与假设

- 本 MVP 的观察与 opportunity 均为 `operator_simulation`，不是实际 Camera、麦克风、音频分类器、Presence 或设备事件。
- Web Chat receipt 证明服务端持久化，不证明用户实际阅读，更不证明 Physical Body 已说出或做出动作。
- 首期只做 Web-first；Embedded TTS、gaze/expression 和 barge-in 不在本 MVP。
- contact gap 的阈值与 contextual Thought TTL 是产品参数；它们只影响证据资格，不是主动计时器。
- LLM 可能生成风格不理想但结构合法的句子；产品验收需要评估是否自然、是否像同一个 Alia、是否过度推断。
- `initiative-opening-prompt-v4` 阻止模型重新取得社交时机或语义动作决定权并收紧 wire，但无法保证任一外部模型每次都遵守输出 schema；不合规输出仍会 fail closed 为静默。
- typed `failure_code` 只定位被拒绝的合同边界，不复原模型原文，也不自动修复 Provider 输出；`output_truncated` 只有在 adapter 收到明确 token-budget finish 时成立。
- Provider 不支持或未声明 reasoning control 时，adapter 会安全省略该字段；这可能保留模型默认 thinking 行为，但不会向未知 endpoint 猜测私有协议。
- Provider 替换后应重跑生成质量与 strict schema 测试，但不应改变 deterministic Gate。
- API 在另一个 worker 已持有同一 generation reservation 时可能返回现有的 `409 PROCESSING`，而不是等待完整 Provider timeout；这不创建新事件或重调模型，调用方应使用完全相同的 idempotency key 继续。请求内长等待属于后续 UX 优化，不在本次整改中。
- 当前 Gemini/Anthropic adapter 的 capability 审计会报告 provider family，而不一定保留自定义配置别名；这不影响路由和模型替换，但别名级审计仍是后续改进项。
- 旧 `/api/v1/cognition/observations` 与 `affective_lab_manual` 属于 Phase 3A 兼容面，尚未统一到独立 opportunity 合同，不能作为本 MVP 的自然主动证据。
- 工作区存在大量与本阶段并行的未提交改动；最终审查必须以实际 diff 和测试输出为准，不能只依赖本文档。

## 13. 产品所有者人格观感检查

请产品所有者逐项回答：

- [ ] 我能清楚看出 Alia 观察到事实，但没有把它当作用户指令。
- [ ] 我能清楚看出 Alia 为什么当时没说、后来为什么重新判断。
- [ ] 我能在 generation grounding 中同时看到带时间和来源的历史观察与当前 opportunity，而不是一条跨时态矛盾事实。
- [ ] 偷听场景没有让 Alia 在真人对话中插嘴。
- [ ] 直接对 Alia 说话的场景被正确识别为被动响应。
- [ ] 长时间未联系没有被解释成“用户难过”。
- [ ] 生成的主动开场像 Alia 的自然表达，而不是重复模板。
- [ ] 文案保留不确定性，没有把推断说成事实。
- [ ] Provider 失败时的沉默比硬编码补发更可接受。
- [ ] `invalid_output` 时我能看到具体、稳定且不泄露对话内容的失败码，而不是只有笼统状态。
- [ ] 我能看懂 `action` 是表达形式、`selected:social_check_in` 是语义意图；两者不同不再要求模型自行猜测最终 dialogue act。
- [ ] 我能区分 `output_truncated` 与完整响应不符合合同的 `non_json`，且两者都没有自动重试或硬编码补发。
- [ ] 已授权场景中，模型没有因为重新评估社交时机而自行否决；真正无法安全 grounded 生成时仍可 abstain。
- [ ] 页面没有把 mock 来源伪装成真实传感器。
- [ ] 我能在 generation、Decision、receipt 与 Chat 中追到同一条因果链。
- [ ] Cognition Inspector 对已持久化的主动开场显示可信 Decision/Web Chat receipt，而不是 `Untrusted receipt`。
- [ ] 我确认当前实际 Provider 只是一项测试配置，未来可以通过 profile 替换，不改变自然主动合同。
- [ ] 我没有观察到刷新、轮询或等待自动制造消息。
- [ ] API 若处于既有 generation 的处理中窗口，不会返回混合时点的 200；同 key 重试后的 200 必须同时具备 completed receipt。

## 14. 验收签字区

### 技术负责人

- 实际代码完成日期：2026-08-09（1.5 social-check-in 权威语义动作与 API 终态收据整改）
- 自动闭环：通过；Rust 519 passed / 32 PostgreSQL-only ignored，结果见第 10 节
- PostgreSQL：32/32 通过
- Web build：通过
- 浏览器技术预验收：既有六场景与 failure-silence 通过；2026-08-01 外部 Provider 场景 B 已生成并进入 Chat，同 key 重放未增加 event/message；2026-08-09 既有 `#72` 已显示可信 Decision/Web Chat receipt。1.5 的场景 C 新运行留给产品所有者按本书手动验收，尚未冒充浏览器通过
- 未解决风险：Inspector 未直接展示 opening generation 的 schema/prompt version；不同新运行可能出现重复开场；极少数并发处理中窗口需要同 key 继续；Phase 3A 兼容入口尚未统一；真实传感器、Embedded/TTS 不在本 MVP；当前本地 Server 可能因既有非本轮项处于 degraded

### 产品所有者

- 手动验收日期：
- 结果：`通过 / 有条件通过 / 退回整改`
- 是否接受当前人格观感：
- 是否确认 Provider-neutral 合同：
- 是否允许进入下一 MVP：

验收意见：

```text

```

在产品所有者填写并明确确认前，本 MVP 的准确状态只能是“实施完成（若技术闭环已完成）/ 待产品手动验收”，不能写成“产品验收通过”。
