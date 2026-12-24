# 1:N 声纹识别与 Server 复核技术设计

状态：内部实施暂停，等待用户的独立声纹项目交付后再规划集成（2026-09-07）。

用户已明确声纹识别由另一个项目负责。当前不安排本设计的实现、模型评测或占位接入，也不将其作为语音陪伴里程碑的前置依赖。下文保留为历史设计参考；其中接口、模型选择、身份映射和分阶段路线均不构成当前实施授权，外部成果到位后重新核对。已有代码与实验资料保留。

## 1. 目标

Project Alia 需要在现有 Embedded 语音链路中增加模块化的 1:N 说话人识别能力：

- 已授权用户可以为自己或经对方同意的朋友注册声纹档案；
- Embedded 使用本地 sherpa-onnx 模型完成低延迟、离线可用的初次识别；
- 本地结果置信度不足、候选人接近、音频不足或本地模块不可用时，将同一段语音交给 Server 复核；
- Server 声纹复核必须与原有 Server STT 解耦，声纹模块失败不得中止正常语音轮次；
- Server 或网络不可用时，Embedded 继续执行现有 edge STT、本地安全响应和 fallback 行为；
- 任一声纹模块均可替换为 `noop` 或 `local_only`，不要求重写语音主链路；
- 声纹识别只提供“说话人线索”和个性化身份，不作为账户登录或高风险操作的唯一认证因子。

本文描述目标架构、模块接口、状态机、数据模型、协议、降级策略、测试与分阶段上线方案，不包含本次代码实现。

## 2. 非目标

第一阶段不实现：

- 多人重叠语音的说话人分离或 diarization；
- 基于声纹直接解锁门锁、支付、查看私密数据或授予管理员权限；
- 声纹防伪、活体检测或对抗合成语音；
- 在本地长期保存注册原始录音；
- 跨家庭或跨租户共享声纹；
- 自动将一个声纹档案等同于已经登录的 Alia 账户；
- 用声纹结果替代现有设备绑定、请求签名或权限检查。

如果后续需要高风险语音授权，应在本设计之上增加随机挑战词、登录账户确认、手机近场确认或其他第二因素。

## 3. 术语与身份边界

| 术语 | 含义 |
| --- | --- |
| Voice profile | 一个人的声纹档案，包含稳定 ID、展示名、模型版本和多条 embedding。 |
| Local profile ID | Embedded SQLite 中的设备级声纹档案 ID。 |
| Canonical profile ID | Server 中跨会话稳定的声纹档案 ID。 |
| Auth user | 已通过账户、设备绑定或其他正式机制认证的用户。 |
| Known guest | 有声纹档案但没有 Alia 账户的朋友或访客。 |
| Anonymous guest | 无法可靠识别的当前说话人；兼容现有 `embedded-user`。 |
| Local assertion | Embedded 产生的候选人、分数、margin、模型和原因码。 |
| Remote resolution | Server 使用自己的模型和档案对原始语音进行复核。 |

声纹档案与正式账户是两个不同概念。Server 应将最终结果规范化为：

```text
ResolvedActor {
    subject_id,
    subject_kind: RegisteredUser | KnownGuest | AnonymousGuest,
    auth_user_id: Option<UserId>,
    voice_profile_id: Option<VoiceProfileId>,
    source: Local | Remote | Fallback,
    confidence,
}
```

其中：

- `subject_id` 可用于对话上下文和个性化记忆分区；
- `auth_user_id` 只在档案已被显式关联到真实账户时存在；
- 工具授权继续使用现有认证上下文，不使用 `subject_id` 或声纹分数；
- Known guest 可以拥有独立的称呼和非敏感偏好，但默认没有账户权限。

## 4. 现有链路与插入点

当前主要链路为：

```mermaid
flowchart LR
    Mic["Microphone PCM"] --> KWS["Wake word"]
    KWS --> Cue["Wake/listening cue"]
    Cue --> VAD["VAD-guided capture"]
    VAD --> EdgeSTT["Edge STT"]
    EdgeSTT --> Match{"Local direct response?"}
    Match -->|Yes| Local["Local playback/action"]
    Match -->|No| Upload["Upload captured audio"]
    Upload --> ServerSTT["Server STT and normal pipeline"]
```

声纹推理不得加入 KWS 同步回调。KWS 运行在实时采集路径中，而声纹 embedding 需要完整且足够长的语音。推荐在 VAD 完成、得到 `SpeechCapture.pcm` 后运行。

目标链路为：

```mermaid
flowchart LR
    Capture["Completed SpeechCapture"] --> LocalID["LocalSpeakerIdentifier"]
    Capture --> EdgeSTT["EdgeSttEngine"]
    LocalID --> Policy["SpeakerResolutionPolicy"]
    EdgeSTT --> SpeechPolicy["Speech routing"]
    Policy -->|Accepted| SpeechPolicy
    Policy -->|Needs remote review| Upload["Single audio upload"]
    SpeechPolicy -->|Remote route| Upload
    SpeechPolicy -->|Guest-safe local route| Local["Local response"]
    Upload --> RemoteID["ServerSpeakerResolver"]
    Upload --> ServerSTT["Existing server STT"]
    RemoteID --> Actor["ResolvedActor"]
    ServerSTT --> Pipeline["Existing LLM/tool/TTS pipeline"]
    Actor --> Pipeline
```

本地声纹和 edge STT 默认并行执行，避免串行增加等待时间。两者都必须使用有界的 blocking worker 或 semaphore，不能占用音频采集回调，也不能无限创建 ONNX 推理任务。

## 5. 决策模型

### 5.1 本地结果

所有 provider 输出统一结果，不允许调用方通过字符串或异常文本推断状态：

```rust
pub enum SpeakerIdentityDecision {
    Known {
        local_profile_id: String,
        score: f32,
        second_score: Option<f32>,
        margin: Option<f32>,
        model_id: String,
    },
    NeedsRemoteReview {
        candidate_profile_id: Option<String>,
        score: Option<f32>,
        second_score: Option<f32>,
        reason: SpeakerReviewReason,
        model_id: Option<String>,
    },
    Unknown {
        reason: SpeakerUnknownReason,
    },
    Unavailable {
        reason: SpeakerUnavailableReason,
    },
}
```

建议原因码至少覆盖：

- `below_accept_threshold`
- `insufficient_margin`
- `insufficient_voiced_audio`
- `no_local_profiles`
- `model_not_ready`
- `model_version_mismatch`
- `profile_store_unavailable`
- `inference_timeout`
- `invalid_audio`

### 5.2 本地接受条件

本地结果只有同时满足以下条件才进入 `Known`：

1. 音频格式和有效语音时长满足模型要求；
2. 第一候选分数大于等于 `accept_threshold`；
3. 第一、第二候选都存在时，差值大于等于 `min_top1_margin`；
4. 候选档案处于 active 状态；
5. embedding 模型 ID、维度和 normalization 版本与索引一致；
6. 推理在本地 deadline 内完成。

否则默认进入 `NeedsRemoteReview`。只有用户明确配置为 `local_only` 时，低置信结果才直接转为 `Unknown`。

阈值必须按模型和真实设备数据校准。sherpa 示例中的数值只能作为实验起点，不能直接作为生产安全阈值。

### 5.3 Server 复核

低置信度语音只上传一次。Server 收到完整音频后并行启动：

- Server speaker recognition；
- 现有 Server STT。

在进入用户记忆、个性化 profile 或用户作用域工具之前，Server 等待声纹复核至 `speaker_resolution_deadline_ms`：

- 远端确认已知档案：使用对应 `ResolvedActor`；
- 远端明确 unknown：使用 Anonymous guest；
- 远端超时、崩溃或 provider 不可用：使用 Anonymous guest；
- STT 失败：沿用现有语音错误路径，与声纹结果无关；
- 声纹失败但 STT 成功：继续原有 LLM/tool/TTS，不返回整轮错误。

Server 复核失败绝不能把低置信本地候选提升为 Known。

## 6. 语音路由与降级

声纹状态与语音执行状态必须正交。声纹不能成为整个 `SpeechPipeline` 的必经成功条件。

### 6.1 默认路由表

| 本地声纹 | 本地规则 | Server | 行为 |
| --- | --- | --- | --- |
| Known | 命中 | 任意 | 执行本地规则，并携带本地 assertion 记录身份来源。 |
| Known | 未命中 | 可用 | 上传一次，Server 可接受高置信本地 assertion 并继续正常链路。 |
| NeedsRemoteReview | 任意 | 可用 | 暂缓身份相关本地动作，上传一次，由 Server 并行复核和执行原有语音链路。 |
| NeedsRemoteReview | guest-safe 规则命中 | 不可用 | 以 Anonymous guest 执行 guest-safe 本地规则。 |
| NeedsRemoteReview | 身份敏感规则命中 | 不可用 | 不执行敏感动作，播放安全 fallback。 |
| NeedsRemoteReview | 未命中 | 不可用 | 沿用现有 fallback cue。 |
| Unknown | guest-safe 规则命中 | 任意 | 以 Anonymous guest 执行本地规则。 |
| Unavailable | 任意 | 可用 | 不阻塞上传；Server 尝试复核，失败则 guest。 |
| Unavailable | 任意 | 不可用 | 声纹视为 noop，继续现有纯本地能力。 |

`guest-safe` 必须是显式策略属性。不能通过 action 名称猜测，也不能默认所有本地动作安全。

### 6.2 降级层级

```mermaid
flowchart TD
    Normal["Hybrid: local ID + remote review"] -->|Remote speaker provider fails| D1["Server STT/LLM continues as guest"]
    Normal -->|Server or network unavailable| D2["Embedded local-only guest-safe flow"]
    Normal -->|Local speaker model fails| D3["Speaker Noop + existing upload flow"]
    D3 -->|Server unavailable too| D4["Existing edge STT/direct response/fallback"]
```

具体要求：

- Embedded speaker 模块初始化失败时由 factory 注入 `NoopSpeakerIdentity`；
- 本地 profile store 打不开时只禁用声纹，不影响 wake word、VAD、STT 和 playback；
- Server speaker provider 初始化失败时模块健康状态为 degraded，Server audio ingress 继续启动；
- 远端 RPC/推理 timeout 必须有界，不能等待到整个语音轮次超时；
- 用户删除全部档案后系统自然退化为 guest，不视为错误；
- 低置信复核失败时不得返回“识别失败，请重试”并中止普通聊天；
- 所谓“纯本地继续”仅包含项目当前已有的 edge STT、本地 direct response 和 fallback，不承诺离线运行 Server LLM。

### 6.3 防止双重响应

每段完成的 `SpeechCapture` 生成稳定 `utterance_id`。Embedded 和 Server 必须以它进行去重：

- 同一 `utterance_id` 只能触发一次最终响应；
- Server 接受上传后，Embedded 不再执行同一 utterance 的本地响应；
- 上传在最后一个 chunk 后返回不确定错误时，标记为 `delivery_unknown`；
- `delivery_unknown` 不执行带副作用的本地动作，只允许播放无副作用的提示音；
- Server 对重复上传返回先前接受状态，不重复运行工具或生成第二次回复。

## 7. Embedded 模块设计

### 7.1 模块划分

```text
SpeechPipeline
  -> SpeakerIdentityCoordinator       stable orchestration
       -> SpeakerEmbeddingExtractor   sherpa-onnx | noop
       -> SpeakerProfileStore         sqlite
       -> LocalSpeakerIndex           in-memory, rebuildable
       -> SpeakerResolutionPolicy     thresholds and reason codes
       -> RemoteReviewClient          server | noop
  -> EdgeSttEngine                    existing
  -> DirectResponseEngine             existing
  -> AudioIngressClient               existing
```

职责要求：

- `SpeakerEmbeddingExtractor` 只负责 PCM 到 embedding；
- `SpeakerProfileStore` 只负责档案、embedding 和状态持久化；
- `LocalSpeakerIndex` 只负责 1:N 检索，不访问网络；
- `SpeakerResolutionPolicy` 只将模型结果转为 Known/Review/Unknown；
- `RemoteReviewClient` 只表达远端能力，不决定本地动作；
- `SpeakerIdentityCoordinator` 组合这些能力并处理 deadline、健康状态和指标；
- `SpeechPipeline` 只消费统一 decision，不依赖 sherpa 类型。

### 7.2 建议 trait

```rust
#[tonic::async_trait]
pub trait SpeakerEmbeddingEngine: ModuleLifecycle {
    fn model_descriptor(&self) -> SpeakerModelDescriptor;

    async fn extract(
        &self,
        pcm: &[i16],
        sample_rate: u32,
    ) -> anyhow::Result<SpeakerEmbedding>;
}

#[tonic::async_trait]
pub trait SpeakerIdentityEngine: ModuleLifecycle {
    async fn identify(
        &self,
        pcm: &[i16],
        sample_rate: u32,
        utterance_id: &str,
    ) -> anyhow::Result<SpeakerIdentityDecision>;
}

#[tonic::async_trait]
pub trait SpeakerProfileRepository: Send + Sync {
    async fn list_active(&self) -> anyhow::Result<Vec<SpeakerProfile>>;
    async fn create_pending(&self, input: NewSpeakerProfile) -> anyhow::Result<SpeakerProfile>;
    async fn add_embedding(&self, profile_id: &str, embedding: SpeakerEmbedding)
        -> anyhow::Result<()>;
    async fn activate(&self, profile_id: &str) -> anyhow::Result<()>;
    async fn revoke(&self, profile_id: &str) -> anyhow::Result<()>;
}
```

所有外部输入都需要检查：

- PCM 非空、单声道、受支持 sample rate；
- 最大音频时长和最大样本数；
- embedding 中没有 NaN/Inf；
- embedding 维度与模型一致；
- profile ID、展示名和 metadata 长度有界；
- 模型文件是普通文件且位于允许的模型目录；
- 每次推理和数据库访问都有 deadline。

### 7.3 sherpa-onnx provider

第一版使用当前依赖已提供的：

- `SpeakerEmbeddingExtractor`
- `SpeakerEmbeddingExtractorConfig`
- `SpeakerEmbeddingManager`
- `add_list`
- `get_best_matches`

模型候选：

- `3dspeaker_speech_campplus_sv_zh-cn_16k-common.onnx`
- `3dspeaker_speech_eres2net_base_200k_sv_zh-cn_16k-common.onnx`

实施前应在 Raspberry Pi 5 上对两者做真实音频 benchmark，再冻结默认模型。模型文件、checksum 和许可证信息由下载脚本管理，不提交到仓库。

Extractor 和 manager 放在独立的有界 blocking worker 中。初始 `num_threads = 1`，是否与 edge STT 并行以及线程数通过真机数据决定。不能因 `spawn_blocking` 自动扩容而允许无限并发。

### 7.4 索引更新

本地索引从 SQLite 重建，不是事实源：

1. 启动时加载 active profiles；
2. 校验每条 embedding 的模型 ID、维度和版本；
3. 对每个 profile 使用全部有效 embedding 注册到 manager；
4. 单条坏记录只隔离该 profile，并报告 degraded；
5. 新增或删除 profile 后原子替换索引快照；
6. 索引重建期间旧快照继续服务；
7. 无有效档案时返回 `no_local_profiles`，不 panic。

## 8. Server 模块设计

### 8.1 模块划分

```text
ServerAudioIngress
  -> AudioValidation
  -> RemoteSpeakerResolutionCoordinator
       -> SpeakerRecognitionProvider  sherpa/onnx provider | noop
       -> ServerSpeakerProfileStore   PostgreSQL
       -> ActorResolver               voice profile -> actor/user mapping
  -> Existing STT Provider
  -> Existing Channel Pipeline
```

`RemoteSpeakerResolutionCoordinator` 是普通可降级模块。其 lifecycle 或 health check 失败不得阻止 `ServerAudioIngress`、STT、LLM、TTS 或其他 channel 启动。

### 8.2 并行与等待边界

Server 收齐音频后：

1. 校验音频和 authenticated channel；
2. 启动 speaker resolution future；
3. 启动现有 STT future；
4. STT 成功后，在首次读取用户作用域 memory/profile 前等待 speaker future；
5. speaker future 超过 deadline 时取消或丢弃，并构造 Anonymous guest；
6. 使用最终 `ResolvedActor` 进入现有 pipeline；
7. speaker provider 错误只记录结构化 reason code，不转成整轮 pipeline error。

### 8.3 本地 assertion 的信任

Server 只接受来自已经通过 embedded ingress token 验证的设备 assertion，但仍需校验：

- `device_id` 与 profile device link 一致；
- `model_id` 和 policy version 在允许列表；
- score 和 margin 是有限值且在合法范围；
- local profile 没有 revoked；
- assertion 只出现在该 utterance 的第一帧或所有帧完全一致；
- utterance timestamp 没有超出允许时钟偏差。

高置信本地 assertion 可直接用于普通个性化，但不能授予工具权限。低置信 assertion 只作为远端候选提示，不能作为最终 Known 结果。

## 9. 注册新说话人

### 9.1 权限与同意

“让 Alia 记住朋友”必须是显式流程：

- 由当前已认证的 owner/admin 发起；
- 设备播放清晰提示，说明将创建声纹档案；
- 被录入者明确同意并主动朗读；
- 注册音频不得进入普通聊天、LLM、记忆或工具链；
- 展示名只是用户提供的标签，不能据此推断真实身份；
- Known guest 默认没有账户或工具权限；
- 提供列出、重命名、撤销和删除档案的入口。

声纹识别本身不能证明发起注册的人是 owner，因此网络 API 仍依赖现有账户/设备绑定认证。

### 9.2 注册状态机

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> AwaitingConsent: BeginEnrollment
    AwaitingConsent --> Capturing: ConsentConfirmed
    AwaitingConsent --> Cancelled: Reject or timeout
    Capturing --> Validating: Sample captured
    Validating --> Capturing: More samples needed
    Validating --> LocalReady: Local quality passed
    Validating --> Failed: Repeated invalid samples
    LocalReady --> RemoteSyncing: Server available and remote sync enabled
    LocalReady --> LocalOnly: Server unavailable or sync deferred
    RemoteSyncing --> Ready: Remote profile ready
    RemoteSyncing --> LocalOnly: Remote failure or timeout
    LocalOnly --> RemoteSyncing: Explicit later sync
    Ready --> Revoked: Delete or revoke
    LocalOnly --> Revoked: Delete or revoke
    Cancelled --> [*]
    Failed --> [*]
    Revoked --> [*]
```

关键约束：

- 同一设备同一时间只允许一个 enrollment session；
- session 具有总超时、单样本超时和取消 token；
- enrollment 独占其采集片段，普通 speech pipeline 不消费这些音频；
- 每条样本先经过 VAD、时长、静音、削波和格式检查；
- 建议采集至少 3–5 条不同文本、不同说话节奏的有效样本；
- 注册时搜索现有索引，发现高度疑似重复档案时要求 owner 确认，不自动合并；
- Local 注册成功不依赖 Server；远端失败时状态为 `local_only`；
- 不默认持久化原始注册 WAV。

### 9.3 本地与远端档案建立

本地和 Server 可以使用不同模型，因此不能假设同一 embedding 可直接复用。

推荐流程：

1. Embedded 对每条有效样本生成本地 embedding；
2. Embedded 先提交本地 SQLite transaction，达到样本要求后激活 local profile；
3. 如果用户允许远端复核且 Server 可用，将注册样本通过已认证的 enrollment stream 临时上传；
4. Server 用自己的模型生成 remote embeddings；
5. Server 不持久化原始音频，成功或失败后释放缓冲；
6. Server 返回 canonical profile ID 和 remote readiness；
7. Embedded 保存 local-to-canonical link；
8. Server 不可用时不阻塞本地注册，后续由用户重新录制同步样本。

默认不为离线同步长期缓存原始音频。如果产品决定支持短期重试缓存，必须单独确认加密、TTL、磁盘额度和删除保证。

### 9.4 前端与 API 编排

推荐由 Frontend 通过 Server 发起，Server 再使用现有绑定关系控制目标 Embedded：

```mermaid
sequenceDiagram
    participant UI as Frontend
    participant S as Server
    participant E as Embedded
    participant P as Person

    UI->>S: Create enrollment request
    S->>E: BeginEnrollment(profile metadata)
    E->>P: Consent and sample prompt
    P->>E: Speaks sample
    E->>E: VAD + quality + local embedding
    E-->>S: Progress event
    loop Until enough valid samples
        E->>P: Next prompt
        P->>E: Speaks sample
        E->>E: Validate and extract
    end
    E->>E: Activate local profile
    opt Server available and remote sync allowed
        E->>S: Ephemeral enrollment audio stream
        S->>S: Remote embeddings and profile
        S-->>E: Canonical profile link
    end
    E-->>S: LocalReady or Ready
    S-->>UI: Enrollment result
```

需要新增专用 speaker profile API，而不是把二进制 embedding 塞进通用 settings：

- `BeginSpeakerEnrollment`
- `GetSpeakerEnrollmentStatus`
- `CancelSpeakerEnrollment`
- `ListSpeakerProfiles`
- `RenameSpeakerProfile`
- `DeleteSpeakerProfile`
- `RetryRemoteSpeakerSync`

所有写操作使用现有 authenticated embedded control 权限。未来若允许语音命令发起注册，语音命令也只能创建待确认 session，不能绕过 owner 确认。

## 10. 数据模型

### 10.1 Embedded SQLite

建议使用 additive migration，禁止重置现有数据库。

#### `speaker_profiles`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | TEXT PK | 设备本地稳定 UUID。 |
| `canonical_profile_id` | TEXT NULL | Server profile ID。 |
| `display_name` | TEXT | 有界展示名，不是认证名称。 |
| `created_by` | TEXT | 发起注册的认证用户引用。 |
| `state` | TEXT | pending/local_only/ready/revoked/degraded。 |
| `local_model_id` | TEXT | 模型 family、版本和 checksum。 |
| `embedding_dim` | INTEGER | embedding 维度。 |
| `policy_version` | TEXT | 生成档案时的质量/阈值策略版本。 |
| `created_at` | TEXT | UTC timestamp。 |
| `updated_at` | TEXT | UTC timestamp。 |
| `revoked_at` | TEXT NULL | 撤销时间。 |

#### `speaker_embeddings`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | TEXT PK | embedding UUID。 |
| `profile_id` | TEXT FK | 所属本地 profile。 |
| `model_id` | TEXT | 必须与 profile 兼容。 |
| `embedding_blob` | BLOB | 版本化、加密的 float vector。 |
| `quality_json` | TEXT | 有界质量指标，不含 transcript。 |
| `created_at` | TEXT | UTC timestamp。 |

#### `speaker_profile_sync`

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `profile_id` | TEXT PK/FK | 本地 profile。 |
| `remote_state` | TEXT | disabled/pending/ready/failed/delete_pending。 |
| `last_error_code` | TEXT NULL | 稳定原因码，不存原始 provider 错误。 |
| `last_attempt_at` | TEXT NULL | 最近一次同步时间。 |

### 10.2 Server PostgreSQL

建议增加：

- `voice_profiles`
- `voice_profile_embeddings`
- `voice_profile_device_links`
- `voice_profile_user_links`

Server profile 必须以家庭/租户和创建者作用域隔离。通过展示名不能跨作用域搜索，embedding 不能进入通用全文搜索或日志。

### 10.3 加密与删除

- embedding 按敏感生物特征数据处理；
- at-rest encryption 使用独立的数据加密密钥接口，不直接复用 Ed25519 签名私钥；
- 数据库备份也必须遵守同样的访问和删除策略；
- 删除本地 profile 后立即从 active index 移除；
- 远端删除失败时保留 tombstone 和 `delete_pending`，UI 明确展示未完成；
- 原始注册音频默认只存在于内存和流式缓冲中；
- 日志不得记录 embedding、原始音频或完整私人 transcript。

## 11. Proto 与事件契约

### 11.1 音频上传扩展

对 `CapturedAudioChunk` 使用向后兼容的 optional message 字段：

```protobuf
message SpeakerAssertion {
  string local_profile_id = 1;
  SpeakerAssertionDecision decision = 2;
  float score = 3;
  float second_score = 4;
  float margin = 5;
  string model_id = 6;
  string policy_version = 7;
  string reason_code = 8;
  uint64 evaluated_at_us = 9;
}

message CapturedAudioChunk {
  AudioChunk chunk = 1;
  string channel_id = 2;
  string user_id = 3; // compatibility fallback only
  uint32 sample_rate = 4;
  uint32 channels = 5;
  string utterance_id = 6;
  SpeakerAssertion speaker_assertion = 7;
}
```

约束：

- assertion 和 `utterance_id` 只需出现在第一帧；
- 如果多帧重复出现，内容必须完全一致；
- 老 Embedded 不发送新字段时 Server 保持现有 `embedded-user` 行为；
- 新 Embedded 连接老 Server 时仍能使用旧字段完成上传；
- `user_id` 不由本地声纹候选直接覆盖。

### 11.2 内部事件扩展

Server `ChannelEvent::AudioInput` 应携带：

```text
AudioInput {
    channel_id,
    compatibility_user_id,
    utterance_id,
    audio,
    speaker_assertion,
}
```

在 speaker resolution 完成后再构造最终 user/actor scoped pipeline input。所有后续 memory、persona、session 和 trace 使用同一个 `ResolvedActor`，不能在一轮中途改变身份。

## 12. 配置设计

示例配置只提供实验起点，实际阈值必须通过真机数据确认：

```toml
[modules]
speaker_embedding = "sherpa_onnx" # sherpa_onnx | noop
speaker_remote_review = "server"  # server | noop

[speaker_identity]
enabled = true
mode = "shadow"                   # shadow | hybrid | local_only | disabled
model_path = "models/speaker/campplus.onnx"
model_id = "campplus-zh-cn-16k-v1"
provider = "cpu"
num_threads = 1
min_voiced_duration_ms = 2000
max_utterance_duration_ms = 15000
accept_threshold = 0.60            # lab bootstrap only
min_top1_margin = 0.05             # lab bootstrap only
local_inference_timeout_ms = 500
remote_resolution_deadline_ms = 1200
max_profiles = 32
max_embeddings_per_profile = 8
allow_guest_safe_local_responses = true
```

配置边界：

- module/provider 选择和模型路径需要重启；
- 阈值、margin、deadline 和运行模式可以设计为热更新；
- threshold 更新必须记录 policy version；
- `disabled` 和 `noop` 都必须恢复现有语音行为；
- 最大档案数、每档案 embedding 数、录音时长和队列容量必须有硬上限；
- Server 有独立的 speaker provider、模型和 deadline 配置，不共享 Embedded TOML。

## 13. 连续对话

连续对话不能永久继承第一次声纹身份。建议：

- 首轮高置信 Known 后建立短期 `speaker_session_hint`；
- 每个 follow-up 仍执行本地声纹；
- 与 session hint 一致时继续；
- 高置信识别为另一个人时，以新 actor 开始新的身份作用域；
- 低置信 follow-up 交给 Server 复核；
- Server 失败时 follow-up 作为 Anonymous guest，不能沿用旧 Known 身份；
- session hint 只优化候选排序，不降低接受阈值。

这样可以处理朋友在连续对话中接话的场景，同时避免第一位用户的身份错误地粘连到后续说话人。

## 14. 可观测性

允许记录：

- 本地/远端推理次数；
- Known、NeedsReview、Unknown、Unavailable 计数；
- 原因码分布；
- p50/p95/p99 推理耗时；
- profile 数和索引重建状态；
- remote review timeout/error 计数；
- local-only、guest fallback 和双重响应抑制计数；
- 模型 ID、policy version 和设备级资源指标。

禁止记录：

- embedding vector；
- 原始注册录音；
- 为声纹调试额外保存的完整私人对话；
- 未经脱敏的展示名与分数组合；
- provider 返回的可能包含路径、内部请求或音频内容的原始错误。

调试日志可以记录匿名 profile hash、分数区间和原因码。音频 debug 功能继续由现有显式配置控制，不能因启用声纹而自动开启。

## 15. 测试计划

### 15.1 单元测试

- threshold 等于边界值；
- top-1/top-2 margin 边界；
- NaN、Inf、负分和越界分数；
- 无 profile、单 profile、多 profile；
- embedding 维度或模型版本不一致；
- revoked profile 不进入索引；
- profile store 单条坏数据的隔离；
- local timeout 转为 NeedsRemoteReview；
- remote timeout/error 转为 guest；
- `noop` provider 保持旧路由；
- guest-safe 与 identity-sensitive action 分流；
- utterance ID 去重和 delivery_unknown；
- enrollment 超时、取消、重复名称和重复声纹；
- 删除后立即不可识别；
- 日志结构不包含 embedding 或原始音频。

### 15.2 Embedded 集成测试

- 高置信 Known + 本地规则命中，不请求远端；
- 高置信 Known + 未命中，上传 assertion；
- 低置信结果上传一次并不执行本地副作用；
- Server 拒绝/超时后执行 guest-safe 本地降级；
- local model 缺失时 wake word、VAD、edge STT 继续；
- SQLite 不可用时 speech pipeline 不退出；
- enrollment 音频不进入普通 chat upload；
- local profile 在 Server 离线时仍能注册；
- remote sync 失败状态可观察且可重试；
- follow-up 说话人切换不继承旧身份。

### 15.3 Server 集成测试

- 老客户端无 assertion 时保持 `embedded-user`；
- 高置信、有效且已绑定设备的 local assertion；
- 伪造/未知 profile、非法模型 ID、NaN 分数；
- 低置信 assertion 触发远端复核；
- speaker provider 失败但 STT/LLM 继续；
- speaker timeout 发生在 memory/profile 加载前并降级 guest；
- 同一 utterance 重传不重复执行工具；
- Known guest 不获得 auth user 权限；
- voice profile 与租户/家庭作用域隔离；
- revoked/delete_pending profile 不再产生 Known。

### 15.4 真机测试

至少在目标 Raspberry Pi 5、实际麦克风和预期安装位置测试：

- 安静、风扇、电视、音乐和多人背景；
- 近场、正常距离、偏离麦克风和不同音量；
- 中文、英文和中英混合短句；
- 同一个人不同日期；
- 不同注册用户之间的混淆；
- 未注册用户；
- 手机播放已注册用户录音；
- TTS playback 后的回声残留；
- edge STT、KWS、VAD、视觉同时运行时的 CPU、RSS、温度和 p95 latency；
- 断网、Server 重启、speaker provider 重启和本地模型损坏。

阈值验收应基于项目采集的正负样本 ROC/FAR/FRR，而不是只引用公开模型 EER。第一阶段建议把准确率目标记录为待确认指标，先通过 shadow 数据冻结阈值。

### 15.5 仓库检查

实现阶段至少执行：

```bash
pnpm test
pnpm run fmt:check
pnpm run lint
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
cargo build -p alia-proto
cargo test -p alia-embedded
cargo clippy -p alia-embedded
```

涉及真实模型的测试使用显式 ignored/integration target，不让普通单元测试依赖下载模型、真实麦克风或网络。

## 16. 分阶段实施

### Phase 0：模型与阈值实验

- 增加独立 CLI/检查入口；
- 比较 CAM++ 与 ERes2Net-base；
- 建立匿名化正负样本集；
- 测量 Pi 5 资源与延迟；
- 冻结第一版 model ID、音频质量门槛和 shadow 阈值。

仓库已提供 Phase 0 benchmark 入口、manifest 示例和执行说明，见
[`packages/alia-embedded/docs/speaker-benchmark.md`](../../packages/alia-embedded/docs/speaker-benchmark.md)。
该入口与在线链路隔离；没有真实授权音频和 Raspberry Pi 5 环境时，只验证工具正确性，不填写或推测真机指标。

退出条件：模型可在目标设备稳定运行，坏音频不会 panic，性能预算已记录。

### Phase 1：Embedded local shadow

- 增加 trait、sherpa provider、noop、SQLite store 和索引；
- 在完成的 SpeechCapture 上并行运行声纹与 edge STT；
- 只记录匿名化 decision，不改变现有 `embedded-user` 和路由；
- 模型、存储或推理失败时验证旧链路不变。

退出条件：shadow 数据足够评估阈值，现有语音回归测试全部通过。

### Phase 2：注册与本地 1:N

- 增加 enrollment state machine；
- 增加 Frontend/Server/Embedded 管理 API；
- 支持本地 profile 新增、列出、重命名、撤销和删除；
- 启用 Known/guest 区分，但仅用于非敏感个性化；
- Server 不可用时允许 `local_only` 注册完成。

退出条件：用户能明确同意并管理档案，删除和离线注册可验证。

### Phase 3：Server 复核

- 扩展 proto assertion 和 utterance ID；
- 增加 remote speaker provider、Server profile store 和 ActorResolver；
- 与 Server STT 并行执行；
- 声纹失败强制 guest，但正常聊天继续；
- 增加 remote enrollment 和 local/canonical profile link。

退出条件：低置信、本地故障、远端故障、网络故障全部符合降级矩阵。

### Phase 4：连续对话与个性化记忆

- 增加每轮 speaker re-check；
- 支持说话人切换；
- 将 ResolvedActor 接到 session/memory/profile；
- 保持工具授权与声纹身份分离。

退出条件：多人轮流说话不会串用记忆或权限。

## 17. 回滚方案

回滚不依赖删除数据库或撤销 proto：

1. 将 Embedded `speaker_identity.mode` 设置为 `disabled` 或 provider 设置为 `noop`；
2. Server speaker provider 设置为 `noop`；
3. 新 proto 字段保持 optional，旧路径继续使用 `embedded-user`；
4. 保留 additive 数据表但停止读取；
5. Frontend 隐藏 enrollment 入口，不自动删除用户数据；
6. 如需删除档案，走正式本地和远端删除流程，不通过数据库 reset。

## 18. 实施前需要确认的产品参数

以下参数会改变行为，应在进入代码实施前确认：

1. Known guest 是否拥有独立长期记忆，还是只保存展示名和当前会话上下文；
2. 谁可以注册、重命名和删除朋友声纹；
3. 是否允许将声纹档案关联到已有 Alia 账户；
4. 低置信时是否总是上传，还是 guest-safe 本地响应可以跳过远端复核；
5. Server 不可用时身份敏感本地动作的确切拒绝提示；
6. 原始 enrollment 音频是否允许短期加密缓存以便稍后同步；
7. 单设备最多 profile 数和每 profile 样本数；
8. shadow 阶段需要达到的 FAR、FRR 和 p95 latency；
9. 首发只支持单台 Embedded，还是要求多设备同步；
10. 声纹数据的导出、保留期限和家庭成员撤销流程。

在这些参数冻结前，可以安全实施 Phase 0 和 Phase 1；Phase 2 之后的数据、权限和用户体验需要产品确认。

## 19. 推荐默认决策

如果没有额外产品约束，建议第一版采用：

- 架构按 1:N 实现，首轮测试允许多个本地 profile；
- Embedded 模型使用 benchmark 胜出的 CAM++ 或 ERes2Net-base；
- 每人 3–5 条 embedding，最多 8 条；
- `shadow` 上线后再启用 `hybrid`；
- 所有低置信和 insufficient audio 在 Server 可用时复核；
- Server 声纹失败时以 Anonymous guest 继续正常语音链路；
- Server 整体不可用时只执行 guest-safe 本地规则或现有 fallback；
- 本地注册先成功，远端 profile 可稍后通过重新录制完成；
- Known guest 可以获得称呼和非敏感个性化，不获得账户或工具权限；
- 原始注册录音不持久化；
- 连续对话每一轮重新验证，session hint 不降低阈值。

该默认方案满足“允许用户注册朋友声纹、低置信交给 Server、任何声纹模块失败都不破坏现有链路”的目标，同时保留未来替换模型、增加多设备同步或第二因素的扩展点。

## 20. 参考资料

- [sherpa-onnx Speaker Identification](https://k2-fsa.github.io/sherpa/onnx/speaker-identification/index.html)
- [sherpa-onnx Rust speaker embedding manager example](https://github.com/k2-fsa/sherpa-onnx/blob/master/rust-api-examples/examples/speaker_embedding_manager.rs)
- [sherpa-onnx C speaker embedding API](https://k2-fsa.github.io/sherpa/onnx/c-api/html/speaker_embedding.html)
- [3D-Speaker models and benchmark](https://github.com/modelscope/3D-Speaker)
