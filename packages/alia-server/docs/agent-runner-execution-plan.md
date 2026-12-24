# Alia AgentRunner、Interaction 与 Execution 重构计划书

> 本文保留 2026 年 11 月的设计与验证记录。现行[按轮宿主](runtime-systems.md#tool-calling)统一推进模型请求和工具调用。执行回执与工具图片分存，原生展示只从已授权的成功记录构建。

**日期**　2026-11-20　　**状态**　Rust 重构已实施。[逐项验收记录](agent-runner-acceptance.md)

**建议保留 Rig，重划调用边界。** 默认的 `RigAgentRunner` 继续用 Rig 的 `AgentRun` 推进模型和工具循环；Interaction 管当前用户回合还能做什么；Execution 管每个具体操作的权限、派发和真实结果。最先交付的应该是三种用户能感知的改善：被拒绝时能听到原因，切成 `noop` 后语音仍能回答，操作回执丢失后不会重复操作设备。

调研对象是 `codex/api-contract-errors` 工作树，Git HEAD 为 `16fa5c1`，包含当时尚未提交的 harness、工具和语音改动。下文的“当前”指这份工作树。Rig 的行为按 Cargo 锁定的 fork 提交 `c2ff3e30` 核对。下文保留施工前的问题和验收目标。[依赖固定位置](../../../Cargo.toml) · [当前适配器](../src/agent_runner/rig.rs) · [服务端装配](../src/bootstrap/builder.rs)

## 1. 用三个反例确定边界

1. **用户已授权调音量，但本轮只允许总结。** 模型仍要求增加音量时，Interaction 要在进入 Execution 前拦住。反过来，本轮开放了音量工具，但用户没有设备权限，就由 Execution 拒绝并给出原因。这两个条件可以独立变化。
2. **用户说“停”时，设备已收到“音量加 10”。** Interaction 立即关闭后续调用；Execution 保留已派发操作并接收晚到的回执。对用户只能陈述此刻已知的事实。超时后再发一次“加 10”可能让音量增加 20。
3. **模型要读记忆，工具回执返回前用户清除了记忆。** 已经发生的工具操作可以有账本记录；把结果交回模型，还需要有效的 Context。重新验证失败时结束本轮，不把旧内容写入新请求、普通追踪或缓存。[Context 对执行记录的绑定](../src/modules/memory/context/materialize.rs) · [现有记忆工具反例](../src/modules/interaction/integration_tests/memory_search.rs)

## 2. 职责与调用方向

| 组件 | 持有的状态和决定 | 对外提供什么 |
|---|---|---|
| **AgentRunner**，可替换 | 本次运行的模型对话、原生消息顺序、工具回执如何回填、何时继续或回答。Rig 实现继续使用 `AgentRun::next_step`、`model_response` 和 `tool_results` | 请求一次模型调用、请求兑现模型刚刚提出的工具调用、返回最终回答。后端可以提前结束 |
| **Interaction / InteractionTurnHost**，每个回合一个宿主 | 用户身份和请求、Context 来源、取消与暂停、工具上限、每轮实际发送的工具选择、本轮允许兑现的调用、是否应排除缓存 | 在第一次模型请求前选定普通回答或工具循环；每一轮核验后才允许调用；将已核实且当前仍可见的结果交回 Runner |
| **ExecutionService**，多个入口共享 | 工具实现与参数校验、当前权限、用户审批、幂等键、worker、持久化记录和最终结果 | 按身份提交、查询、批准或取消具体操作。继续使用现有数据库事务、outbox、worker、恢复流程 |
| **工具实现与 Delivery** | 工具实现完成一次具体调用；Delivery 管输出、播放和交付回执 | 工具结果交 Execution 记录；用户可见回答经 Interaction 和 Delivery 交付 |

```mermaid
sequenceDiagram
    participant R as AgentRunner
    participant H as InteractionTurnHost
    participant M as LlmService
    participant E as ExecutionService
    participant T as 工具或设备
    R->>H: 请求下一轮模型调用
    H->>M: 核验 Context、取消状态和本轮工具范围
    M-->>H: 模型回答与原生工具调用
    H-->>R: 本轮回答与可请求的调用
    R->>H: 请求执行其中一个调用
    H->>E: 绑定回合身份和稳定操作键后提交
    opt 已授权且成功取得执行权
        E->>T: 派发操作
        T-->>E: 完成回执或无法确认
    end
    E-->>H: 准入结果或已知执行状态
    H-->>R: 当前 Context 允许使用的工具结果
```

Runner 可以控制策略，宿主始终可以停止该回合。Execution 仍服务于需要执行工具的其他入口，服务内部不引入对话轮数、Rig 类型或语音输出状态。可信进程内适配器服从这些接口约定；独立进程隔离属于另一项设计。[Interaction 的现有宿主](../src/modules/interaction/tools.rs) · [Execution 的产品入口](../src/modules/execution/registry.rs) · [执行契约](../src/modules/execution/types.rs)

## 3. 现状、修复与验收对照

下表前九项与此前审查逐项对应；第 10、11 项来自对 Execution 实际调用链的复核。

| 编号 | 当前行为与触发条件 | 计划修复 | 验收观察点 |
|---|---|---|---|
| 1 | 设置接口保存 `core.modules.harness=noop` 并提示重启，工厂仍读启动配置里的 `rig` | 将最终生效的选择送入工厂，启动与设置共用后端可用性校验 | 经设置接口切换并重启，实际实例禁用工具循环；重启前在用的实例不变 |
| 2 | `noop` 下仍选出工具，跳过逐句合成上下文，然后进入流式语音分支报错 | 在检索工具之前统一计算本轮能否用工具；语音和模型分支使用同一个有效选择 | 工具目录非空时语音回复正常，无工具派发；不支持工具的模型也走通 |
| 3 | 自定义 Runner 最后一轮已发空工具列表和 `None`，宿主仍可派发整次对话中曾经开放的工具 | 宿主核对实际轮次、允许集合、选择限制和该响应里提出的具体调用 | 模型违反 `None` 或 `Specific` 时，违规调用新增执行记录数为零 |
| 4 | 中立模型接口用 `AssistantMessage::new(response.choice)` 重建历史，丢失来源和结束状态 | 从完整响应取得原始 assistant 消息，保留签名和供应商私有块 | 第二次**实际编码的模型请求**带有第一轮签名；用普通文本回答不足以验证 |
| 5 | 无供应商调用 ID 时，Rig 的本地 ID 转成字符串再经 `from_wire`，回执与原调用无法匹配 | 回填时取上一条原生模型消息的 `CallId`，在本次运行内保留来源类型 | 同轮两个调用中一个省略 ID，两份真实结果各自配回正确调用，第二轮没有替代错误回执 |
| 6 | 公共输入暴露 `&LlmService`，插件可直接发请求；分离的上下文检查还早于暂停等待结束 | 以宿主为唯一公开模型调用入口，把复核移到通过暂停门后、实际请求前，并在恢复后交付结果前复核 | 等待期间撤权后恢复，模型请求计数不增加；在途响应也不再向已失效的回合披露 |
| 7 | Runner 自报 `used_tools`，漏报会让工具回答进待审核缓存并被标为 `tool_free` | 宿主据工具请求事实决定缓存资格，与执行成功率分开 | 测试适配器即使只返回回答文本，已接触工具结果的回合也没有新增缓存候选 |
| 8 | 旧文件省略 `modules.harness` 时硬选 `rig`，缺少 feature 的构建因此启动失败 | 省略且无持久选择时按编译能力选默认；显式不可用仍报错 | 老文件在两种构建可启动；精简构建显式选 `rig` 给出明确错误 |
| 9 | 工具图片大于回执限额，外来 JSON 也可能伪造图片字段 | 在执行器校验实际图片并与回执分存，在发送前重查原调用和授权 | 超过 64 KiB 的合规图片能按原序送达，同形外来 JSON 仍是普通数据 |
| 10 | Execution 的拒绝结果可无 `effect_id`，Interaction 却一律索取该字段；若提交确认丢失，结果也无法用同一个失败值解释 | 增加内部有类型的调用结果，分清明确拒绝、已有记录、受理待核实 | 无权或参数错误保留具体原因；确认丢失不生成“已失败”或“已完成”，按原键核查 |
| 11 | 账本允许同一意图重试时更换模型 ID，Interaction 却要求新 ID 等于首次记录；同请求内小模型转大模型也可能复用轮次与序号 | 宿主管理逻辑调用身份；核验账本中的原始记录，在临时模型回执上单独配对本轮 ID | 同意图重试只产生一笔操作，新模型收到对应结果；升级模型后的另一笔操作拥有独立键 |

核对入口：[配置与设置](../src/settings/registry.rs) · [启动工厂装配](../src/bootstrap/builder.rs) · [语音上下文准备](../src/modules/interaction/generation.rs) · [模型执行分支](../src/modules/interaction/llm.rs) · [语音流前置条件](../src/modules/interaction/streaming.rs) · [公共 Runner 契约](../src/agent_runner/mod.rs) · [模型协议转换](../src/providers/llm/service.rs) · [缓存准入](../src/modules/interaction/cache.rs) · [回执读取](../src/modules/execution/repository/media.rs) · [Execution 返回值](../src/modules/execution/service.rs) · [幂等检查](../src/modules/execution/repository.rs)

## 4. 实施契约

### 4.1 工具结果、审批和恢复

在 Interaction 与 Execution 之间使用内部类型传递准入结果。复用 `EffectRecord`、`EffectKey`、`EffectStatus` 和现有错误映射。优先给宿主注入窄的执行入口，保留工具目录的现有查询和插件注册接口。现有 `ToolRegistry::execute` 调用方如需旧返回格式，可共用同一条执行路径，在最外层投影为 `ToolResult`。宿主不再从任意 JSON 的 `output.effect_id` 猜测操作是否成立。

| 内部结果（拟议语义） | Interaction 如何处理 |
|---|---|
| 明确拒绝本次请求 | 将稳定错误码和可公开原因交回。未经授权、参数错误、同键不同意图等不授予数据读取权，不据此扩展 Context。键冲突时旧操作可能仍然存在 |
| 已观察到执行记录 | 使用经过身份校验的 `effect_id` 和真实状态。`Proposed` 且要求确认时提示待审批，批准必须经认证入口并校验 `intent_digest`；`Approved/Dispatched` 表示等待；`Succeeded/Failed/Cancelled/Unknown` 按账本说明事实。`Unknown` 是已有操作结果未知 |
| 本次受理待核实 | 带回原 `EffectKey` 及已知的 `effect_id`。有 ID 就按用户和 ID 查，只有键就提供内部有界精确查询。一次没查到不能证明先前事务不会提交。停止该操作的自动重发，用户收到“提交结果尚待确认” |

错误分类取决于**失败时已经走到哪一步**。参数在提案前被拒，与数据库已提交提案、随后自动批准确认丢失，是两种不同情况。同一个数据库错误名称无法区分。已有记录而等待超时时，优先返回最后观察到的真实状态。查询接口只读，保留现有 worker 的取消、迟到回执和重启恢复所有权。[提交与有限等待](../src/modules/execution/service.rs) · [认证审批入口](../src/api/effects.rs) · [worker 与回执](../src/modules/execution/worker.rs)

Context 扩展继续经过原始来源、用户、请求、隐私版本、有效期、意图和完成摘要检查。对待审批操作只披露可见的状态。只有授权且成功的内置 `memory_search` 回执才能触发记忆读取。用户撤权后，账本仍能记下设备晚到的结果，Runner 无权把它带入旧对话。当前语音路径在调用 Execution 前还会标记 `external_started`；实施时保持对重复派发的保护，将这个保守标记与“已派发”的账本事实分别展示，尤其覆盖进入执行前即被拒的情形。[上下文扩展](../src/modules/memory/context/materialize.rs) · [语音派发标记](../src/modules/delivery/service/output.rs) · [语音恢复记录](../src/grpc/voice_session/journal.rs)

### 4.2 三种身份与同一操作的重试

| 身份 | 谁生成、用于什么 | 重试行为 |
|---|---|---|
| 模型调用 ID | 模型供应商或 Rig 生成，用于把结果配回原生消息 | 保留原生 ID 类型；模型新尝试可以给出不同 ID |
| 逻辑操作键 | Interaction 为一个**已经识别出的逻辑调用**绑定现有 `(user_id, request_id, invocation_key)` | 同一次提交或状态核查复用原键。宿主按回合分配稳定序号，覆盖 minor→major；后端不能自报轮次和索引来改变键 |
| `effect_id` | Execution 成功受理后对应的持久记录 ID | 返回同一记录；批准、查询、取消、晚到回执均指向该记录 |

已经受理的调用保留首次提案的身份与绑定。同键不同意图仍拒绝。合法重传时，宿主先核实账号、请求、操作键、原始来源、工具和意图，再返回已有结果。账本保留首个模型标签。新标签可以引用之前的执行事实，只有原调用能获得原生图片。[仓储去重规则](../src/modules/execution/repository.rs) · [更换模型 ID 的测试](../src/modules/interaction/integration_tests/memory_search.rs)

上面的身份校验用有类型的 `EffectRecord` 完成。Context 已经对首次 `model_call_id`、状态、意图和回执的完整投影计算摘要；给这个投影补字段或改写旧回执，会使历史租约重新核验时失败。保留已存事实，只在本次模型输出的展示副本上转换格式和关联 ID。待审批记录后来变为成功时，应从届时仍有效的原始来源重新取得上下文，再引入新事实。已有上下文绑定的待审批快照不能冒充最终回执。[历史上下文的摘要校验](../src/modules/memory/context/repository.rs)

### 4.3 Runner 的两个公共动作

- **请求模型。** 输入提供对话、可用工具、默认工具选择和预算信息。取消公开的原始 LLM 句柄、单独的 `begin_model_round` 和可塞入任意 future 的 `supervise_model_future`。自定义实现使用中立请求；Rig 使用仅在 crate 内可构造的原生请求/响应适配，保留 `PreparedRequest`、`ModelTurn::from_response`、签名和原生 ID。两条路径共用同一个宿主准入函数、超时和取消逻辑。模型适配层保留协议转换，Interaction 不导入 Rig 类型。
- **请求工具。** 宿主按实际模型尝试计轮，预算耗尽后的最后一轮仅能总结。宿主按当前目录和策略限制请求可声明的工具，并记录实际发送的 `tool_choice`。收到响应时先校验整批调用，再向 Runner 提供宿主可识别的调用引用。兑现时核对当前回合、轮次、模型原始调用、工具名、参数和是否已经兑现。Runner 可以选择结束；任意构造、篡改或跨轮复用的调用无法派发。这样的检查同时适用于 Rig 和自定义实现。
- **取消与暂停。** 通过暂停门后再验证 Context，才开始网络调用；返回值因暂停被暂存时，恢复并再次验证后才交付。每个工具提交前也重新检查。取消发生在一批调用中间时，保留上一笔已交给 Execution 的操作，关闭后续准入。缓存资格依据宿主是否尝试使用工具、是否已向模型提供相关回执保守判定；通过账本单独统计实际成功的操作。该标记应跨当前用户回合所有 Runner 调用累计，包括路由升级。[当前暂停门](../src/modules/interaction/turn.rs) · [现有宿主与工具执行边界](../src/modules/interaction/tools.rs)

### 4.4 兼容策略

- **配置。** 对内置后端，选择顺序为已保存的有效设置、合并片段后的 `server.toml`、按编译能力决定的默认值。显式 `with_runner(...)` 对实际实例拥有最高优先级。启动日志区分所选实现与来源。现有设置文件可能已保存全部初始值；计划采用文件里确实存在的值，不推断它是否是管理员手工改过的。用现有设置接口修改持久选择可避免操作人员只改主 TOML 却未生效。设置接口在写入前验证可选项；已有无效值或显式选中未编译后端时，提示具体键和修复办法。[设置加载与保存](../src/settings/registry.rs) · [设置写入口](../src/api/settings.rs)
- **语音。** 在工具目录查询和排序前用路由策略、Runner 能力以及模型能力决定是否选工具。最终有效集合为空时，文本和语音按正常生成路径工作；句子 TTS 上下文和模型调用必须用同一次决策。缓存命中、澄清回合、普通流式答复继续走原有适用路径。[选择与语音准备](../src/modules/interaction/generation.rs)
- **协议。** 中立后端保留完整的 `response.message()`；根据本次原生 assistant 消息找到真正的 `CallId` 来构造结果。配对信息仅存在于该次运行，不把签名写进普通对话、缓存或日志。锁定版本的 `CallId` 在类型上区分供应商 ID 与本地 ID。[Alia 模型转换](../src/providers/llm/service.rs) · [锁定版的消息构造](https://github.com/Ke-Qiao/rig/blob/c2ff3e30e6b8d84fc6759eab030656a42cae14ca/crates/rig-core/src/completion/request.rs) · [调用身份类型](https://github.com/Ke-Qiao/rig/blob/c2ff3e30e6b8d84fc6759eab030656a42cae14ca/crates/rig-core/src/completion/message/identity.rs)
- **原生回执。** [执行器](../src/modules/execution/receipt.rs)将图片校验后分存，按完整完成记录核算 64 KiB 限额。[读取器](../src/modules/execution/repository/media.rs)只在成功记录、调用 ID、执行身份和授权均匹配时恢复有序内容。工具 JSON 与资源链接保持数据身份。图片读取失败不会使执行记录重新排队。
- **命名。** Rust 类型拟用 `AgentRunner`、`RigAgentRunner`、`NoopAgentRunner`，宿主维持 `InteractionTurnHost`，执行服务保留 `ExecutionService`。部署接口继续接受 `[modules].harness`、`core.modules.harness`、Cargo feature `harness-rig`、健康项 `harness` 及后端名 `rig/noop`。Rust 模块、导出、builder、示例、自定义适配器和扫描脚本一起迁移。旧 builder 名可转发给新入口；旧 trait 上可绕过检查的方法需要调用方迁移，单纯类型别名无法保证源码兼容。[重构后的公共接口](../src/agent_runner/mod.rs) · [构建 feature](../Cargo.toml) · [架构边界检查脚本](../../../scripts/check-server-boundaries.py)

## 5. 分批交付与合并条件

| 批次 | 主要修改位置与交付 | 合并条件 |
|---|---|---|
| A · 修正结果回传 | `modules/execution/{types,service,registry,repository}` 与 `interaction/tools`。完成第 10 项和第 11 项的账本关联；保留公开 effects API、现有事务、状态枚举及 worker 生命周期 | 参数错误可解释；模糊提交按原键查；同一操作换模型 ID 后获得原回执；审批与取消仍由 Execution 仲裁 |
| B · 收紧宿主入口 | `harness/{mod,rig,noop}`、`interaction/{tools,turn,generation,cache}`、`providers/llm`。完成 3、6、7 和第 11 项的回合级调用编号 | Rig 与一个自定义 Runner 均走同一准入；越界轮次零派发；暂停撤权、批内取消、缓存误报案例通过 |
| C · 协议与回执 | `providers/llm/service`、`modules/execution`、`tools/mcp`。完成 4、5、9 | 第二次模型请求可看到正确签名和真实回执。按原调用顺序回送合规图片，普通 JSON 仍是数据 |
| D · 修复装配与语音 | `config`、`settings/registry`、`api/settings`、`bootstrap/{builder,factory}`、`interaction/{generation,llm}`。完成 1、2、8，可独立于 A–C 实施 | 两种 feature 组合、真实服务重启和流式语音回退均达到第 3 节的预期 |
| E · 对外命名与交付 | 更新 Rust 导出、注册表、适配器、架构文档、边界脚本、自定义实现示例。列出 Rust 调用方迁移、配置优先级、混合版本读写策略 | 旧部署配置仍能读取；默认和精简构建都能装配；内部命名与运维配置对照清楚 |

最先落地 A。D 可以单独发布，尽早修复管理员可见的开关和语音问题。合并 B、C 时沿用默认 Rig 路径作行为对照，最后做 E。交付按以上缺陷和可观测结果拆分；同一次改动同时涉及模型协议和宿主校验时应一起交付。当前计划覆盖已有工具循环，Codex 后端、跨进程任务恢复和面向用户的任务进度界面可以另行立项。

**运行与核查。** 项目未发版，使用空库初始化。临时关闭工具循环只影响新回合，已经进入 Execution 的操作继续按原身份收尾。遇到协议回放故障时，按原 `effect_id` 核查未完成的操作，保留数据库原始记录。[执行记录与恢复](../src/modules/execution/repository.rs) · [公开 effects API](../src/api/effects.rs)

## 6. 实施时怎样验收

以下各项使用能揭示错误的最短真实路径。涉及数据库提交、并发和重启的用隔离 PostgreSQL；协议用本地模型流 fixture 和真实供应商编码器；语音用可观测的 TTS 与传输替身跑通正常生成入口。

| 验收场景 | 复用位置 | 必须取得的证据 |
|---|---|---|
| 明确拒绝、批准前后、确认丢失、查询暂时无行、派发后取消 | [Execution 服务](../tests/execution_service.rs)、[仓储](../tests/execution_repository.rs)、[Interaction 记忆工具](../src/modules/interaction/integration_tests/memory_search.rs) | 错误码、受理状态、账本行数和 worker 调用数；审批必须来自认证入口。已有 `lost_approval_commit_ack_keeps_session_cancellation_ownership` 等案例可直接复用 |
| 同意图换模型 ID、同键改参数、另一回合相同指令、同回合切换模型 | 同上，现有 `duplicate_request_and_changed_model_correlation_execute_once` 已验证服务层，向上补到宿主 | 前者只有一笔操作并回填当前模型；冲突不派发；独立操作有独立键；不能读取其他用户记录 |
| 最终轮强行调用、`Specific` 以外的调用、篡改参数、批内取消、暂停期间撤权 | [Rig 与替换实现的集成测试](../src/modules/interaction/integration_tests/memory_search.rs)、[暂停与取消](../src/modules/interaction/turn.rs) | 记录模型调用数、实际发送的允许集合和派发数。无效批次进入执行前被拦住；合法批次取消后只保留此前已派发的操作 |
| 原生签名与无 ID 调用、同轮多工具、最后一轮总结 | [模型适配代码与测试入口](../src/providers/llm/service.rs)、[自定义适配器案例](../src/agent_runner/tests.rs) | 对比下一轮编码后的请求字段、工具名和结果顺序；使用合成内容，日志只存字段断言，不写真实签名或隐私内容 |
| 工具回答的缓存资格、已撤销的记忆读取 | [缓存](../src/modules/interaction/cache.rs)、[记忆工具集成](../src/modules/interaction/integration_tests/memory_search.rs) | 宿主记录工具使用，待审核缓存新增为零；审批中、已撤权或来源不符均不会返回私有记忆 |
| 工具回执与分存图片 | [回执构造](../src/modules/execution/receipt.rs)、[MCP 回环与账本核查](../src/modules/interaction/integration_tests/tool_receipts.rs) | 检查原生图片字节、回执限额、乱序回送、调用关联、同形第三方 JSON、存储失败与实际执行次数 |
| 旧 TOML 省略、显式不可用、持久设置重启、程序注入 | [配置测试](../tests/config.rs)、[装配工厂](../src/bootstrap/factory.rs)、[设置持久化重启测试](../tests/server_runtime/settings.rs) | 记录 feature、设置接口结果和重启前后**实际实例行为**。仅检验设置读取值、工厂成功或通用健康状态无法发现第 1 项 |
| `noop` 且目录有工具、工具模型能力关闭、默认 Rig 正常工具语音 | [生成入口](../src/modules/interaction/generation.rs)、[语音集成测试](../src/modules/interaction/integration_tests.rs) | 经真实生成分支完成回复；前两例选工具及派发次数为零，目标通道收到语音，默认 Rig 仍能完成工具回合 |

实施验收时为每批保留对应命令、源码修订、feature、通过与失败数及反例所需的计数或脱敏日志；报告中区分本地协议验证、隔离数据库验证和实机观察。升级示例与历史回执仅使用合成数据。最终交付以第 3 节每一项都有对应结果为准。
