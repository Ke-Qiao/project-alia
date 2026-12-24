> 历史调研。本文保留重构前的实验记录，旧配置、代码位置和操作建议已过期。当前用法见[模型部署](../../packages/alia-server/docs/configuration.md#model-deployment)。

# Alia 模型分工与声明设计调研

2026-12-21 · 基于当前工作区（含未提交改动）、Mac 安装配置、独立测试和官方资料。下文把已经运行的测试、代码行为和设计建议分开说明。没有切换服务、调用线上模型或操作设备。

**建议保留两个回答角色，先沿用同一模型，优先修复“保存的选择和实际请求不一致”。** 让路由决定谁回答，让模型档案说明能做什么，让 Alia 控制哪些操作可以执行。现在就增加更多模型，会让错配更难发现。

[当前 TOML 样例](../../config/server.example.toml) · [查看隔离测试结果](../../run/model-roles-20261221/isolated.log#L38) · [查看配置摘录](../../run/model-roles-20261221/declared.json)。清单只摘录模型相关字段。原始测试材料位于本机 `run/`，关键结论已列在下文。

| 快速定位 | 结论 |
|---|---|
| [模型清单](#model-inventory) | Mac 安装配置让同一个 DeepSeek Flash 承担两档回答。 |
| [切换问题](#selection-checks) | 在工作区版本上，保存新服务和新模型后，请求可能携带新名字继续发给旧服务。 |
| [声明方案](#role-design) | 角色说明任务，档案指定模型和参数，提供方管理连接。界面分别显示想用谁、正在用谁、上次请求实际到了哪里。 |

## 1. 一句话进来，会经过哪些模型

以“帮我把它打开”为例。设备端先判断有没有人声。服务端 Easy-Turn 返回听到的字和说话状态。若可以回答且缓存无法直接答复，才进入分流。**若 Jev 判为需要澄清，回答模型应该问“你想打开哪一个？”，这一轮不能开任何设备。** 这是说明分工的例子，未对这句话做线上测试。

```mermaid
flowchart TD
  A[设备音频与人声证据] --> B[Easy-Turn 转写和话轮状态]
  B -->|允许回复| C[上下文与缓存]
  T[互动文字输入] --> C
  C -->|可直接回答| O[交付文字或语音]
  C -->|需要生成| D{路由与话题判断}
  D -->|日常| F[minor 快答]
  D -->|复杂| G[major 主答]
  D -->|技能| H[default 加技能提示]
  D -->|Jev 要求澄清| I[只提问，禁用工具]
  F -->|明确要求升级且允许| G
  F & G & H --> J[当前回答模型，可按授权调用工具]
  I & J --> O
  O -->|符合保存条件| K[可选记忆提取]
  R[HTTP 录音聊天] --> S[独立 STT] --> V[直接用 default] --> W[可选合成语音]
```

图中省略了取消、暂停和失败分支。设备的 [VoiceSession](../../packages/alia-server/src/grpc/voice_session.rs#L699) 与 [HTTP 语音聊天](../../packages/alia-server/src/api/voice.rs#L249) 是不同入口。测 HTTP 录音聊天无法证明设备对话的路由或工具链正常。[主链先查缓存](../../packages/alia-server/src/modules/interaction/generation.rs#L152)，[分支入口决定回答模型](../../packages/alia-server/src/modules/interaction/generation.rs#L835)。

### 七个角色分别做什么

| 当前角色 | 代码实际调用 | 建议如何分工 |
|---|---|---|
| `routing` | [旧模式](../../packages/alia-server/src/modules/interaction/routing/service.rs#L416)借用 minor 分类。选 [Jev](../../packages/alia-server/src/modules/interaction/routing/jev.rs#L452) 时用专门的选择题接口，可同时判断话题。 | 只做选择和澄清判断。不要写记忆或发设备指令。 |
| `minor` | [日常回答和升级](../../packages/alia-server/src/modules/interaction/generation.rs#L885)，也可承担旧分类、[工具候选筛选](../../packages/alia-server/src/modules/interaction/routing/service.rs#L449)和默认记忆采集。 | 叫“快答”。保留短输出预算。分类和提取要有独立输出要求，避免强制所有日常对话都输出 JSON。 |
| `major` | [复杂回答、接收升级](../../packages/alia-server/src/modules/interaction/generation.rs#L905)。[后台任务](../../packages/alia-server/src/bootstrap/builder.rs#L844)也借用它做[批量提取、整理、缓存复核和习惯分析](../../packages/alia-server/src/modules/platform/insights/service.rs#L290)。 | 叫“主答”。有长任务质量或并发争用证据后，再单独绑定后台任务。 |
| `default` | [技能回答](../../packages/alia-server/src/modules/interaction/generation.rs#L852)和 [HTTP 录音聊天](../../packages/alia-server/src/api/voice.rs#L249)直接用它。可以指第三个档案。 | 界面注明具体使用者。建议和主答显式指向同一档案。换主答时预览是否要一起换。 |
| `memory_capture` | [未绑定则借用 minor](../../packages/alia-server/src/modules/interaction/persistence.rs#L106)。仅显式工具模式、模型不可用等条件会[跳过自动提取](../../packages/alia-server/src/modules/memory/capture.rs#L200)。 | 自动提取开启时用独立低温档案，先复用已选聊天模型。只返回候选，交给记忆服务校验，异常就跳过。 |
| `sentence_expression` | [逐句语气判断](../../packages/alia-server/src/modules/interaction/streaming.rs#L681)需要绑定模型并开启策略。未绑定、超时或失败有规则基线。[示例限时 250 ms](../../config/server.example.d/policies/expression.toml#L13)。 | 语音基线先用规则。如模型确实改善听感，再单独启用和测延迟。 |
| `embedding` | [向量工厂](../../packages/alia-server/src/bootstrap/factory.rs#L126)单独接收 embedding 档案，用于记忆、语义缓存和[工具检索](../../packages/alia-server/src/modules/interaction/tools.rs#L357)。 | 固定模型身份、维度和距离。换模型按索引迁移处理。 |

**四个容易误判的地方**

1. `default = "major"` 中的字符串是档案名。把 `major` 角色改指 `strong_v2`，不会自动把 `default` 一起改掉。同一档案会[共享服务实例](../../packages/alia-server/src/bootstrap/builder.rs#L1179)，同一模型名的不同档案可以保留不同参数。[现有测试](../../packages/alia-server/src/bootstrap/builder_llm_tests.rs#L118)覆盖独立默认档案。
2. [只开主答](../../packages/alia-server/src/modules/interaction/routing/service.rs#L616)会跳过通常的分类，可选单独判断话题。双开时分类失败默认主答，单开时回到唯一可用档。Jev 失败不会再问旧分类器。快答升级由明确的 `[ESCALATE]` 触发，不能当成任意故障都会自动切换的保证。[回退规则](../../packages/alia-server/src/modules/interaction/routing/service.rs#L535)
3. 快答允许升级时要先收完整答案，[普通流式输出被关闭](../../packages/alia-server/src/modules/interaction/generation.rs#L894)。[已选工具的回合](../../packages/alia-server/src/modules/interaction/llm.rs#L30)也有不同的输出路径。因此短预算能限制长度，能否更早听见第一句话还要测。
4. [候选排序](../../packages/alia-server/src/modules/interaction/tools.rs#L176)后才可能再请 minor 筛工具，示例候选池 24、筛选阈值 12、每轮上限 8。真正提议调用的是当轮回答模型。[宿主](../../packages/alia-server/src/modules/interaction/tools/host.rs#L172)负责复核目录、预算与结果。现有流程没有独立的规划模型，也无需为了角色齐全另加一次请求。[工具策略](../../config/server.example.d/policies/tools.toml#L1)

### 语音、视觉和设备模型单独登记

| 环节 | 需要声明和核对的内容 |
|---|---|
| 唤醒和人声 | [设备工厂](../../packages/alia-embedded/src/module/factory.rs#L26)选择 Sherpa、R1 或关闭。[Sherpa](../../packages/alia-embedded/src/module/sherpa.rs#L24)按文件组加载，[R1](../../packages/alia-embedded/src/module/r1/mod.rs#L80)接收板端事件。[Silero](../../packages/alia-embedded/src/module/silero.rs#L169)检测人声。分别记录硬件来源、文件版本和采样格式。 |
| 连续对话 | [Easy-Turn](../../packages/alia-server/src/grpc/voice_session.rs#L918)一起返回转写和四种状态，无需再串一次 Whisper。[Qwen2.5-0.5B](../../services/easy-turn/src/alia_easy_turn/provenance.py#L3)是内部依赖。[能力接口](../../services/easy-turn/src/alia_easy_turn/app.py#L112)已有版本、16 kHz 单声道、100 ms 至 30 s、单并发等信息。 |
| 独立录音 | [Whisper 示例](../../config/server.example.d/providers/whisper_cpp.toml#L1)的 `large-v3` 只是标签，[启动脚本](../../scripts/setup-whisper-cpp-macos.sh#L4)默认选 `large-v3-turbo`。应向实际加载端核对。 |
| 说话 | [GPT-SoVITS 声音档案](../../packages/alia-server/src/config.rs#L1271)的展示名、参考音频、[权重切换](../../packages/alia-server/src/providers/tts/gpt_sovits.rs#L775)和每句话的语气分开记录。 |
| 视觉和情绪 | [YuNet](../../packages/alia-embedded/src/module/vision/mod.rs#L294)用于设备跟随人脸。[工具图片](../../packages/alia-server/src/providers/llm/service.rs#L583)可以进入消息编码，但这不保证每个聊天端点都能读图。[内置情绪判断](../../packages/alia-server/src/expression/appraisal.rs#L264)使用规则和词典。 |

<a id="model-inventory"></a>

## 2. 这台 Mac 到底配置了哪些模型

| 证据层 | 快答 / 主答 | 其他要点 |
|---|---|---|
| [Mac 安装配置摘录](../../run/model-roles-20261221/declared.json#L7) | 都是 Magpie 的 `deepseek/deepseek-flash`，均指定 `reasoning_effort = "none"`。输出上限 1,024 / 4,096，温度 0.4 / 0.7。 | 启动清单指向 `d7126a9`。默认档案为 major。向量为 `text-embedding-qwen3-embedding-0.6b`、1,024 维。Easy-Turn 开，STT 为 noop，TTS 为 GPT-SoVITS。未见独立的路由、提取或语气角色绑定。 |
| [工作区开发配置](../../run/model-roles-20261221/declared.json#L174) | 两档都声明 `deepseek-v4-flash`。 | [开发入口](../../mise.toml#L6)指向仓库配置。开发目录的[持久设置](../../run/model-roles-20261221/declared.json#L395)另写 minor 关闭、minor 模型为 Gemini、major 提供方为 local_openai、向量档案为 local_embedding。这些值不能混入安装配置。 |
| [仓库示例](../../config/server.example.toml#L81)及[档案](../../config/server.example.d/profiles/llm.toml#L1) | Gemini 2.5 Flash / 本地 Qwen2.5 7B。 | 定义了 Jev 和记忆档案，选择的仍是 legacy，记忆提取未绑定。句子语气已绑定。 |
| [Rust 内置默认档案](../../packages/alia-server/src/config.rs#L1230) | Gemini 2.5 Flash / OpenAI gpt-4o-mini。 | 向量默认 text-embedding-3-small、1,536 维。默认档案仅在对应的默认构造条件下出现。 |

安装版的模型名来自磁盘，不能证明进程实际运行、远端加载的版本、参数是否被接受或服务质量。此次进程名查询未匹配到 `alia-server`。安装版和当前工作区是两份不同的证据。[历史选择记录](../operations/model-services.md#L205)也把两档记为同一个模型。开发目录里旧的情绪推断、主动开场和转写纠正配置不在[当前七个角色](../../packages/alia-server/src/config.rs#L247)内。

**对分工的含义**　同一款模型仍可因提示、上下文、输出上限和工具限制而承担不同任务。两档使用同一服务时，升级不会自动换到更强的模型，也无法抵御该服务整体不可用。把主答独立换成更强模型，应以复杂任务成功率提升为依据。

<a id="selection-checks"></a>

## 3. 隔离测试发现了什么

使用当前工作区代码、独立 PostgreSQL 17.11 与 pgvector、两条本机模拟路径 A 和 B。沿用[运行时测试框架](../../packages/alia-server/tests/server_runtime.rs#L300)，以测试管理员向真实设置接口发 PATCH，关闭服务实例，保留同一临时目录和数据库，再用原启动配置创建新实例。聊天服务发出真实 HTTP 请求，模拟端点回显路径和模型名。没有重启 Mac 安装版，也没有运行真实推理。

| 操作 | 预期 | 实际观察 |
|---|---|---|
| 把 `roles.major` 从原档案切到绑定 B 的另一个档案 | 重建后请求 B/new | [设置成功，读回新档案，请求仍是 A/original](../../run/model-roles-20261221/isolated.log#L42)。 |
| 同一次把主答 provider 改为 B、model 改为 new | 完整切换前仍是 A/original，切换后是 B/new | [保存后立即出现 A/new，重建后仍是 A/new](../../run/model-roles-20261221/isolated.log#L46)。可能把本想交给 B 的内容发给 A。未发现真实数据外发证据。 |
| 关闭 `minor_llm_enabled` | 重建后普通请求应由主答承担 | [读取为 false，新路由仍选中 minor](../../run/model-roles-20261221/isolated.log#L47)，没有触发回退。 |
| 配置 Anthropic、开纯 JSON、不给 schema | 声明与可执行请求应一致 | [能力显示支持 JSON，适配器在发请求前拒绝](../../run/model-roles-20261221/isolated.log#L39)。这是当前 Alia 适配器的行为。 |
| 将 `supports_tool_calling` 误写为 `supports_tool_calls = false`，再加 `supports_vision = true` | 拒绝未知字段或明确警告 | [配置被接受，工具能力为真，视觉能力为假](../../run/model-roles-20261221/validate.log#L6)。能力为真不代表工具已执行。 |

**原因定位**　[设置登记](../../packages/alia-server/src/settings/registry.rs#L986)把角色、档案提供方和[档位开关](../../packages/alia-server/src/settings/registry.rs#L451)标为需重启，普通聊天模型名可热更新。[启动组装](../../packages/alia-server/src/bootstrap/builder.rs#L329)读入保存值后，对模型选择只特别合入了[决策相关设置](../../packages/alia-server/src/config.rs#L2404)。普通聊天角色和开关仍取原配置，随后[过滤需重启字段](../../packages/alia-server/src/bootstrap/builder.rs#L1027)，而[模型名可立即替换](../../packages/alia-server/src/providers/llm/service.rs#L816)。因此旧提供方和新名字会被拼在一起。作为对照，同一环境下[执行器重启切换](../../packages/alia-server/tests/server_runtime/settings.rs#L604)正常。

**另一个待验证风险**　[工具索引](../../packages/alia-server/src/modules/interaction/tools.rs#L375)按适配器名和向量长度复用旧结果，[OpenAI 兼容适配器](../../packages/alia-server/src/providers/embedding/openai.rs#L168)统一返回 `openai_embedding`。换成相同维度的另一款向量模型时，可能拿新查询对比旧向量。建议复用[已有向量身份](../../packages/alia-server/src/providers/adapter.rs#L659)加工具描述摘要。查询与建索引锁定同一身份，失配先走关键词，再重建。记忆和缓存已有[身份失配保护](../../packages/alia-server/src/bootstrap/builder.rs#L545)。该身份描述请求配置，无法发现服务端在相同名字下静默更换权重。

<a id="role-design"></a>

## 4. 建议的声明设计

沿用现有 [角色绑定、模型档案、提供方与策略](../../packages/alia-server/docs/configuration.md#L84)。让下列五个问题各有一个答案。前四项属于配置或代码，第五项由运行时产生。

| 问题 | 建议的唯一来源 | 举例 |
|---|---|---|
| 要完成什么任务？ | 任务定义，含允许输入、输出格式、失败行为 | 记忆提取只产生候选，澄清阶段不准用工具。 |
| 哪个角色接它？ | `[llm.roles]` 绑定，策略决定是否可选 | minor 指向 quick，major 和 default 共同指向 deliberate。 |
| 具体请求什么？ | `[profiles.llm.<id>]`，按 kind 区分允许字段 | quick 与 deliberate 可以共享同一个模型名，输出上限各自设置。 |
| 去哪里、用什么协议？ | `[providers.llm.<id>]` 或独立语音服务配置 | 同样是 OpenAI 风格接口，本地服务和远端网关分别登记。凭据用引用，避免出现在诊断结果。 |
| 实际发给谁，结果如何？ | 由服务实例和响应生成的只读记录 | 显示有效档案、服务别名、请求 ID、返回模型 ID、配置版本及未生效原因。没有返回身份就填未知。 |

### 现在可以用的写法

当时的完整片段选了同一聊天模型的三个不同参数组合。以下为节选。已在临时副本移除底层 `sentence_expression` 绑定，再把完整片段最后合并，通过 [Alia 解析和适配器构造测试](../../run/model-roles-20261221/validate.log#L8)。地址和模型名均为占位，凭据为空，仅用于说明结构，不能直接上线。只在后续片段省略一个字段，无法撤销底层的同名字段。

```toml
[llm.roles]
routing = "legacy"
minor = "quick"
major = "deliberate"
default = "deliberate"
memory_capture = "extract"
embedding = "semantic"

[profiles.llm.extract]
kind = "chat"
provider = "demo_chat"
model = "chat-example"
max_output_tokens = 1024
temperature = 0.1
supports_tool_calling = false
tool_choice = "none"
json_mode = true
```

目前 `supports_tool_calling` 同时承担技术能力声明和工具入口开关。这里关闭提取档案的工具能力。以后应让同款模型可以“技术上支持工具，当前任务禁止使用”。不要把提取专用的 JSON 约束加到共享快答档案，否则也会影响普通问答。[请求组装](../../packages/alia-server/src/providers/llm/service.rs#L202)会使用档案的输出参数。

### 下一版应增加什么

**按类型校验。** 当前 [LlmProfileSection](../../packages/alia-server/src/config.rs#L1186)把三类字段放在同一结构中。建议保留 TOML 入口，在解析后生成三种互斥的配置对象。旧配置先报告未知字段和来源，新建或修改时拒绝拼错的键。厂商扩展只能进入受限制的 `provider_specific`，继续禁止[覆盖宿主已有字段](../../packages/alia-server/src/providers/llm/service.rs#L264)。

| 类型 | 必填和校验 | 应拒绝或另处声明 |
|---|---|---|
| chat | 服务引用、请求模型、输出预算。独立声明文本流、工具、流式工具、并行工具、图片输入、纯 JSON、按 schema 输出、思考模式及可用参数。 | 向量维度、决策响应身份。工具权限由宿主判断。 |
| decision | 决策协议、请求模型、明确的预期响应身份、允许选项和截止时间。继续验证[实际响应模型](../../packages/alia-server/src/modules/interaction/routing/jev.rs#L231)。 | 聊天温度、工具选择、向量维度。不要自动追踪 latest。 |
| embedding | 模型、端点、维度、距离、向量类型、可验证的版本及输入预处理。自定义模型要求显式维度。 | 聊天参数。只凭向量等长不能认定兼容。 |
| 语音和设备 | 沿用独立接口。语音检测记录采样率、窗口、并发和版本。合成分开记权重、音色和风格。 | 不把话轮判断、唤醒硬件和语音合成塞进 chat 类型。 |

**把能力、任务限制和运行证据分开。** [当前代码](../../packages/alia-server/src/providers/llm/service.rs#L523)用一个工具开关同时推断流式工具和并行工具。建议每种能力单独记录支持、不支持或未知，并注明依据来自配置、厂商目录还是实际测试。对有副作用的工具，未知时不自动开放。普通文本可用时仍允许回答并说明限制。能力验证应绑定提供方、端点、API 类型、模型和版本，更换任一关键项后重新确认。

示意性的**只读诊断输出**如下。字段为设计稿，当前 API 尚未提供。它把测试里的失败直接显示给管理员。

```json
{
  "role": "major",
  "desired": {"profile": "alternative", "provider": "b", "model": "new"},
  "active": {"profile": "major", "provider": "a", "model": "original"},
  "observed": {"request_target": "a", "response_model": "original", "source": "loopback_fixture"},
  "state": "mismatch_after_restart"
}
```

模型对用户说明自身能力时也采用这份记录。例如“这轮由主答处理。当前没有可用的灯光控制工具，我无法替你开灯。”只有获得真实工具回执才能说已执行。发送给路由器的内容可以更少，只需可用角色、适合的任务、预算、必要能力和限制。沿用 [Jev 对模型信息的白名单](../../packages/alia-server/src/modules/interaction/routing/jev.rs#L201)，不能把完整提供方配置或管理设置交给模型。[现有管理员设置接口](../../packages/alia-server/docs/configuration.md#L134)包含密钥原值，模型页应有独立的脱敏视图。

**统一保存和启动的解释。** 建议先用同一段解析逻辑生成完整候选配置，检查角色、档案、协议、能力和索引身份后才接受。区分部署文件、明确修改过的设置和当前生效实例。[目前保存的是全量非空快照](../../packages/alia-server/src/settings/registry.rs#L246)，旧快照不能全部当成用户有意覆盖，迁移时先列冲突，保留旧服务直到核对完成。提供方、端点、凭据引用、协议、模型和能力按一组发布。任一项需要重建时，整组等待重建，失败仍用完整旧组，禁止出现 A/new。对向量身份变化继续保留[数据库策略校验](../../packages/alia-server/src/api/settings.rs#L141)。

**按证据显示健康状态。** 分别标明已配置、可连接、身份已核对、最小推理成功、整条语音链实测通过。[聊天探测](../../packages/alia-server/src/providers/llm/service.rs#L880)访问模型信息，[向量健康检查](../../packages/alia-server/src/providers/embedding/openai.rs#L189)检查凭据，[合成探测](../../packages/alia-server/src/providers/tts/gpt_sovits.rs#L894)特意不合成。三者都不能单独证明用户听到了正确回答。

## 5. 外部方案给 Alia 的具体启发

| 一手资料 | 和 Alia 的关系 |
|---|---|
| [LiteLLM 的部署别名](https://docs.litellm.ai/docs/proxy/configs)和 [OpenCode 的参数变体](https://opencode.ai/docs/models/) | 前者分开调用名称和实际部署，后者按提供方、模型、变体依次应用参数。Alia 已有相近结构。建议先复用现有档案，等重复项难以维护时再增加共享模型定义，避免新增一层代理。 |
| [OpenRouter 模型目录](https://openrouter.ai/docs/guides/overview/models)与[提供方选择](https://openrouter.ai/docs/guides/routing/provider-selection) | 目录可按输出类型、支持参数筛选，但聚合服务可能把未知参数忽略。需要特定参数时可评估 `require_parameters`，仍要检查实际请求和返回。该选项不能照搬给其他网关。 |
| [OpenAI 结构化输出](https://developers.openai.com/api/docs/guides/structured-outputs) | 合法 JSON 与符合指定字段约束是两种能力。记忆、语气和分类要分别校验字段、可选值和业务约束，处理拒绝与不完整响应。 |
| [DeepSeek 思考模式](https://api-docs.deepseek.com/guides/thinking_mode/) | 思考模式会影响采样参数是否生效及工具回合需保留的上下文。安装配置走 Magpie，不能直接拿 DeepSeek 直连接口的规则证明网关行为。 |
| [Anthropic 工具回执](https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls)和 [Gemini 思考签名](https://ai.google.dev/gemini-api/docs/thinking#signatures) | 接口对回执顺序、多轮状态有不同要求。工具循环内保留原生消息和同一模型绑定。发生故障时先查执行记录，不应换模型重发设备动作。[Alia 已有协议回放测试](../../packages/alia-server/src/providers/llm/service/http_tests.rs)。 |
| [Home Assistant 本地语音](https://www.home-assistant.io/voice_control/voice_remote_local_assistant/) | 识别、理解和合成可以分别替换。Alia 的连续输入还要把“说完了吗”与转写一起交给 Easy-Turn。只把向量放在本地，仍可能把对话发往外部聊天服务。 |
| [RouteLLM 研究](https://arxiv.org/abs/2406.18665)及[项目的阈值校准方法](https://github.com/lm-sys/RouteLLM) | 强弱模型搭配需要依据真实请求分布评估质量和成本。Alia 当前安装配置的两档使用同一款模型，论文里的节省比例不能直接套用。 |

**Jev 的版本选择。** [OpenRouter 的 System One 接口](https://openrouter.ai/docs/guides/community/typesafe-sdk)提供独立决策协议。[2026-12-21 公开目录](https://openrouter.ai/api/v1/models?output_modalities=decisions)列出 `typesafe/jev-1.14` 和 `typesafe/jev-1.16`，对应的完整标识分别为 `typesafe/jev-1.14-20261014` 和 `typesafe/jev-1.16-20261216`。[本机摘录](../../run/model-roles-20261221/decision-models.json)仅证明目录映射。如果要复现既有对比，先保留 1.14 及其固定响应标识，1.16 单独建档。避免静默跟随别名。[身份校验代码](../../packages/alia-server/src/config.rs#L2554)

当时的历史对比用 10 条预先标注的合成中文，旧分类器答对 6 条、Jev 1.14 答对 10 条，分类中位耗时约 808 ms 和 428 ms。只测了一次分类。今天的完整链路还包括话题判断、上下文、回答、可能的工具轮次、语音合成和播放，不能从该表推算开口提速。

## 6. 实施和验收顺序

1. **先修模型切换。** 将第 3 节的三种切换变成长期回归测试，检查实际 HTTP 目标。要求服务重建前后只出现 A/original 或 B/new，切换失败可见，关闭快答后普通分流不得选中它。另测 default 独立绑定、共享档案只初始化一次、未绑定与显式 noop、旧快照冲突和并发请求。
2. **再补声明校验和诊断。** 默认拒绝新配置里的拼写错误、不兼容角色和不能满足的强制输出要求。用同维不同模型、同名不同端点、工具文案变化、查询中切换档案验证索引失配。工具图像不受支持时不给模型原图，明确保留可读文本或提示限制。验证诊断接口不返回密钥和对话原文。
3. **最后做是否拆模型的对照。** 先固定聊天模型、提示、语音服务和工具集合，分别测双档旧分类、双档 Jev、仅主答。仅主答改变了技能和焦点路径，应单列能力差异。随后固定最佳可用路线，只替换主答，比较复杂任务结果。不要同时改路由和主答后把改善归给其中一项。

建议先用六组独立中文样本，每组 20 条做初筛，包含日常陪伴、上下文追问与换题、目标不明、单步工具、多步推理、记忆与隐私。对同一句交替顺序测各方案，分开记录冷启动、缓存命中、取消和超时。预先写好期望行为，保留独立复验集。以下均为建议指标，尚无本轮实测值。

| 要回答的问题 | 怎么比较 |
|---|---|
| 用户是否更早听见回答？ | 分别记录分类、首个文字片段、首段合成和设备实际开始播放的中位数与 P95。没有设备播放证据时只报告服务端阶段。 |
| 回答是否更好？ | 盲评任务完成、上下文串题、澄清是否必要、身份与语气一致性。分别列出快答升级率和升级后的改善率。 |
| 动作是否可靠？ | 用隔离工具替身核对漏选、误选和执行次数。澄清轮执行、越权、重复副作用或错误写入敏感记忆，出现一次即暂停切换。 |
| 拆模型是否值得？ | 每个成功任务统计分类、筛选、生成、升级、记忆、语气的请求次数和费用。若没有稳定收益，保持同模型分档。 |

### 本轮验证范围

- [常规测试记录](../../run/model-roles-20261221/tests.log)包含 45 项集成测试和 38 项定向单元测试，均通过。嵌套子进程没有重复计数。另跑了[执行器重启对照和诊断用例](../../run/model-roles-20261221/isolated.log#L38)，以及[样例和未知字段检查](../../run/model-roles-20261221/validate.log#L5)。诊断用例通过表示读到了可复现的现象，不表示问题已修复。
- [诊断源码](../../run/model-roles-20261221/probe.rs)和[隔离运行脚本](../../run/model-roles-20261221/run.py)保留在本机。脚本临时复制现有测试框架，只用新建的 PostgreSQL 17 实例和本机模拟路径，结束后关闭并清理。[样例检查](../../run/model-roles-20261221/validate.py)只用示例配置副本。
- 没有运行全部工作区测试，没有用真实供应商验证参数、模型效果、价格或模型返回版本。未验证 Mac 安装二进制的设置切换、R1 真机、扬声器时延，也未复现同维度向量切换故障。
- 取证限制。沙箱最初阻止了 `initdb` 创建共享内存和 `ps` 查询，获得权限后两项均已完成。辅助排查遇到过 `mise` 缓存写入受限。预查的 `packages/alia-server/` 下 `tests/support/mod.rs`、`src/settings/service.rs` 和 `examples/` 不存在，实际代码见上文。一个 [OpenRouter 文档地址](https://openrouter.ai/docs/api/reference/models/get-models)无法打开，目录事实均来自已打开的[模型文档](https://openrouter.ai/docs/guides/overview/models)和公开接口。
