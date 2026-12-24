# Project Alia MVP-E1 Web + Embedded 双渠道主动表达确认书

> **MVP 名称：** MVP-E1 Web + Embedded 双渠道主动表达
>
> **当前状态：** 技术实现与自动化测试完成；待真机手工验收与产品所有者确认
>
> **确认边界：** 本文不声称已经在真实 Embedded 设备上成功播放语音
>
> **文档日期：** 2026-08-01

## 1. 本次交付目标

在不改变现有 Web 主动消息可信语义的前提下，把同一条已经生成、已经保存到 Web Chat 的主动表达，附加投递到唯一可用的 Embedded 语音设备，并为 Web 与 Voice 分别提供可持久化、可审计的回执。

本 MVP 要证明的是：

1. Web Chat 仍是主动表达的规范记录和首要成功边界；
2. Voice 是 Web 成功后的附加副作用，不反向修改 Web 的成功状态；
3. 服务端只对已经冻结并持久化的同一条 utterance 合成和发送语音；
4. Voice 投递采用 at-most-once 语义：不能证明未播放时，宁可漏播，也不自动重播；
5. Web 与 Embedded 回执可以在 Cognition Inspector 和 Personality Lab 中独立检查。

## 2. 已冻结的产品规则

以下规则属于 MVP-E1 产品合同，后续实现和验收不应静默改变：

- [x] Web Chat 是规范记录。自动主动表达必须先成功生成并持久化 Web message 与 Web receipt。
- [x] Embedded Voice 是附加渠道。Voice 的 pending、skipped 或 failed 不得回滚、降级或伪造 Web 的成功状态。
- [x] Voice 只复用已冻结的 generated utterance，不允许为语音渠道再次生成、改写或补写内容。
- [x] 只有 `affective_automatic` 且 action 为可说话动作的记录进入该链路。
- [x] 每条 Voice reservation 与 Web delivery、generation、decision、episode、event 使用严格身份关联和同一内容指纹。
- [x] 只选择唯一一个 active、支持 `voice_output` 的 Embedded Channel。
- [x] 0 个合格设备或多个合格设备均不猜测目标，终态为 skipped。
- [x] 设备或 TTS 出错只影响 Voice 回执，不影响已经完成的 Web 回执。
- [x] 不把 Voice 播放结果聚合成新的 Chat event；本 MVP 只提供独立回执。
- [x] 对不确定的设备副作用采用 at-most-once：崩溃恢复时宁可漏播，不自动重播。

产品批注：

> _请在此补充需要调整的规则；若无调整，可在第 14 节勾选确认。_

## 3. 实现范围与不在范围

### 3.1 本次实现范围

- Web delivery 完成时，在同一持久化事务中创建独立的 Embedded Voice pending reservation。
- 为 Voice reservation 提供唯一身份、数据库约束、状态机、claim、终态持久化与崩溃恢复。
- 复核 Web receipt、generation、decision、内容指纹后才允许 claim Voice 工作。
- 检查 master mute、quiet hours、Embedded Channel 数量与能力、health、绑定、播放音量、TTS 和音频发送。
- 通过既有 Embedded Channel `send_audio` 边界发送 WAV 音频。
- 在 Cognition observation、timeline、initiative decision summary/detail API 中附加可选 `voice_delivery`。
- 在 Cognition Inspector 与 Personality Lab 中分别展示 Web Chat 和 Embedded Voice 回执。
- 提供 EN、ZH、JA 三语状态文案与前端 trust gate。

### 3.2 明确不在范围

- 不改变现有 Web `delivery` 或顶层 `delivery_status` 的含义。
- 不新增 Voice Chat message、Chat event 或 Chat 聚合视图。
- 不实现多设备优先级、房间选择、用户指定设备或多设备广播。
- 不实现“至少一次”重试、设备端播放去重协议或不确定副作用的自动重放。
- 不改变主动表达的情感推断、Arbiter、opening generation 或 Web Chat 主链。
- 不保证音质、扬声器响度、端到端听感或真实硬件时延；这些必须通过真机验收确认。

## 4. 精确数据流

```text
Observation / Opportunity
  → Cognition + Arbiter 形成 selected spoken Decision
  → Opening Generator 生成并冻结 utterance
  → 单个数据库事务：
      1. 写 Web Chat message / conversation event
      2. 写 completed Web delivery receipt
      3. 写 pending Embedded Voice reservation
      4. Decision 保持 delivery_status=web_chat_persisted
  → 事务提交；此时 Web 已经成功，Voice 尚未声明成功
  → Voice worker 在用户级 stream lock 下取 pending reservation
  → 严格复核：
      Web receipt completed
      + event/generation/decision/episode 身份一致
      + generation 是可信 generated 终态
      + Web/Voice content_fingerprint 一致
  → pending → in_progress，并在副作用前提交 claim
  → policy 与设备 preflight
  → 对冻结 utterance 执行一次 TTS
  → 对唯一 Embedded Channel 执行一次 send_audio
  → 写 completed / skipped / failed 终态
  → API 把内部 in_progress 映射为 pending，把 interrupted 映射为 failed
  → 前端独立显示 Web Chat 与 Embedded Voice 回执
```

关键不变量：

- Web message、Web receipt 和 Voice reservation 的创建具有事务原子性。
- Voice worker 不能绕过已完成的 Web receipt 单独播放。
- Voice 使用与 Web 相同的冻结内容指纹，不能生成渠道差异文本。
- Voice 失败后，Decision 与顶层 `delivery_status` 仍保持既有 Web 语义。

## 5. Web / Voice 状态矩阵

| Web 规范状态 | Voice 公共状态 | 前端 Web 行 | 前端 Voice 行 | 产品含义 |
| --- | --- | --- | --- | --- |
| 非 `web_chat_persisted` | absent | 未投递或既有 Web 状态 | Unavailable | 未创建 Voice reservation，不得声称播放 |
| `web_chat_persisted` | `pending` | Completed | Pending | Web 已成功；Voice 等待或正在执行 |
| `web_chat_persisted` | `completed` | Completed | Completed | Web 已成功；服务端收到 Embedded 发送成功返回 |
| `web_chat_persisted` | `skipped` | Completed | Skipped + reason | Web 已成功；策略或设备条件使 Voice 未尝试/未发送 |
| `web_chat_persisted` | `failed` | Completed | Failed + reason | Web 已成功；Voice 尝试链路失败或不确定 claim 被终止 |
| `web_chat_persisted` | malformed/unmatched | Completed 或既有 Web trust 结果 | Untrusted receipt | Voice 数据不可信，但不得污染独立验证后的 Web 结果 |

内部状态说明：

- 数据库 `in_progress` 对外归一为 `pending`，避免把内部 claim 细节暴露为新的产品状态。
- 数据库 `interrupted` 对外归一为 `failed`；这是 at-most-once 恢复产生的终态，不会自动重放。
- `completed` 必须有 `target_channel_id`，且没有 `reason_code`。
- `pending` 必须没有 `reason_code` 和 `completed_at`，合法情况下 `target_channel_id` 为 `null`。
- `skipped` / `failed` 必须有 `reason_code` 和 `completed_at`；claim 前失败或策略跳过时，`target_channel_id` 可以为 `null`。

## 6. 幂等、并发与崩溃语义

### 6.1 身份与幂等

- Voice receipt ID 由不可变的 user、source event sequence 和 decision identity 确定性派生。
- 数据库对 Web delivery、user/source event、user/decision、user/episode 建立唯一约束。
- Voice reservation 外键绑定 Web delivery 与 generation 的完整复合身份。
- 用户级 stream lock 与 `pending → in_progress` 条件更新保证同一 reservation 只被一个 worker claim。
- 相同 observation 的幂等重放返回相同的 Web 和 Voice receipt identity，不创建第二份语音工作。

### 6.2 at-most-once 决策

claim 在调用 TTS 或设备发送之前提交。若进程在 `send_audio` 之后、写 terminal receipt 之前崩溃，服务端无法证明设备是否已经接收或播放音频。恢复时，过期的 `in_progress` 会被终止为内部 `interrupted`、公共 `failed`，不会重新执行 TTS 或发送。

这意味着：

- 优先避免重复播报同一句主动关怀；
- 接受极端崩溃窗口内可能漏播；
- 不以“自动重试”掩盖不确定的物理副作用；
- 产品语义是“宁可漏播，不重播”。

## 7. 策略、设备与发送检查顺序

| 顺序 | 检查 | 成功条件 | 不满足时的 Voice 结果 |
| --- | --- | --- | --- |
| 1 | master mute | `master_mute=false` | skipped / `policy_master_mute` |
| 2 | quiet hours | `quiet_hours=false` | skipped / `policy_quiet_hours` |
| 3 | frozen utterance | 非空 | skipped / `utterance_empty` |
| 4 | Embedded 设备选择 | 恰好一个 active 且 `voice_output=true` | 0 个：`channel_not_configured` 或 `channel_disabled`；多个：`channel_ambiguous` |
| 5 | Channel health | 3 秒内返回 Healthy | timeout：failed；Degraded/Unhealthy：skipped |
| 6 | 绑定状态 | `binding_status.is_bound=true` | 无效响应：failed；未绑定：skipped / `device_unbound` |
| 7 | 播放音量 | `playback_volume` 有效且大于 0 | 无效响应：failed；0 或更低：skipped / `playback_muted` |
| 8 | TTS | 20 秒内返回非空音频 | 合成错误/超时：failed；空音频：skipped / `tts_empty` |
| 9 | Embedded 发送 | 30 秒内 `send_audio` 成功 | 错误/超时：failed |

音频边界：当前发送 WAV、24 kHz、单声道。真实设备的解码、音量和听感尚待真机验收。

## 8. Additive API 合同

本 MVP 不删除、不重命名、不复用现有 `delivery` 字段，也不改变顶层 `delivery_status`。以下响应仅附加一个可选字段：

- `CognitionObservationResponse.voice_delivery`
- `CognitionTimelineResponse.voice_delivery`
- `InitiativeDecisionSummary.voice_delivery`
- `InitiativeDecisionDetail.voice_delivery`

`voice_delivery` 为 `null` / absent，或包含以下单数身份与状态字段：

```json
{
  "id": "uuid",
  "source_event_sequence": 123,
  "generation_id": "uuid",
  "decision_id": "domain-id",
  "episode_id": "domain-id",
  "action": "comfort_statement",
  "delivery_kind": "affective_automatic",
  "observation_provenance": "operator_simulation",
  "channel": "embedded",
  "target_channel_id": null,
  "status": "pending",
  "reason_code": null,
  "accepted_at": "RFC3339 timestamp",
  "completed_at": null
}
```

公共 `status` 只使用 `pending | completed | skipped | failed`。前端对 identity、channel、action、时间顺序和状态字段组合执行独立校验；Voice 校验失败只把 Voice 行标记为 untrusted。

## 9. 前端展示与交互

### Cognition Inspector

- 保留原 Web `delivery_attempted`、`delivery_status` 和整体 delivery badge。
- 在 Decision 详情增加 Channel receipts，独立显示 Web Chat 与 Embedded Voice。
- Voice 展示 pending/completed/skipped/failed/unavailable/untrusted、目标 Channel 和 reason code。
- Web trust gate 与 Voice trust gate 分开计算，Voice failed 不会把 Web completed 改成 failed。

### Personality Lab

- Mock Timeline 和 Runtime Observation receipt 都显示独立的 Web / Voice 两行。
- 对最新 Decision 详情进行只读轮询，以观察 pending 到 terminal 的变化；轮询不会重新 POST observation。
- 已有“打开 Web 会话”动作仍指向 Web receipt，不因 Voice 结果自动跳转。
- 新增 EN、ZH、JA 三语回执文案。

## 10. 修改文件分组

以下为本 MVP 的主要审查入口。

### 10.1 Server：持久化、状态机与发送

- `packages/alia-server/migrations/m20260801_000001_create_initiative_voice_deliveries.sql`
- `packages/alia-server/src/entity/initiative_voice_delivery.rs`
- `packages/alia-server/src/entity/mod.rs`
- `packages/alia-server/src/initiative/voice_dispatcher.rs`
- `packages/alia-server/src/initiative/mod.rs`
- `packages/alia-server/src/affective_shadow/mod.rs`
- `packages/alia-server/src/module/builder.rs`

### 10.2 Server：API 实际修改

- `packages/alia-server/src/api/cognition.rs`
- `packages/alia-server/src/api/initiative.rs`

### 10.3 复用但未修改的既有边界

- `packages/alia-server/src/channels/embedded/channel.rs`：复用既有 `ChannelAdapter::send_audio` 实现。
- `crates/proto/proto/audio.proto`：复用既有 `PlayAudio` gRPC 合同，没有为 MVP-E1 修改 Proto。
- `packages/alia-server/src/openapi.rs`：复用 API DTO 的既有 OpenAPI derive / 注册机制，不作为本 MVP 的独立修改入口。

### 10.4 Frontend：类型、trust gate 与展示

- `packages/alia-frontend/lib/api/types.ts`
- `packages/alia-frontend/lib/cognition-inspector/view-model.ts`
- `packages/alia-frontend/components/data/delivery-receipt-rows.tsx`
- `packages/alia-frontend/app/(app)/cognition.tsx`
- `packages/alia-frontend/app/(app)/personality-lab.tsx`
- `packages/alia-frontend/lib/i18n/index.ts`

### 10.5 自动测试

- `packages/alia-server/src/initiative/voice_dispatcher.rs` 内单元测试
- `packages/alia-server/src/affective_shadow/mod.rs` 内单元测试
- `packages/alia-server/tests/affective_shadow.rs`
- `packages/alia-frontend/tests/cognition-inspector.test.cjs`
- `packages/alia-frontend/tests/observation-intent.test.cjs`
- `packages/alia-frontend/tests/mock-timeline.test.cjs`

## 11. 自动化验证结果

以下结果属于本轮 workspace 集成闭环，不等于真实设备播放验收。

| 检查 | 结果 |
| --- | --- |
| Rust workspace 测试 | 全部通过 |
| `alia-server` library tests | 354/354 通过 |
| 相关非数据库 integration tests | 全部通过 |
| 完整 PostgreSQL integration suite | 30/30 通过：`affective_shadow` 17/17、`auth` 2/2、`phase3b` 6/6、`settings_api` 1/1、`skills` 4/4 |
| PostgreSQL 新 Voice claim/recovery/不回滚 Web 测试 | 1/1 通过 |
| PostgreSQL 原 Web 自动投递回归 | 1/1 通过 |
| PostgreSQL Cognition observation API additive 回执 | 1/1 通过 |
| Frontend Node tests | 72/72 通过 |
| Rust / workspace fmt check | 通过 |
| Frontend typecheck | 通过 |
| Frontend `build:web` | 通过 |
| Clippy | exit 0；`alia-server` 有 167 条既有 warning，未作为本 MVP 无关重构处理 |

PostgreSQL 命令说明：完整数据库 suite 需要连接本机 PostgreSQL，因此执行时需要显式授权本机 DB 访问；获准后的最终结果为 30/30 通过。

包管理器说明：标准 `pnpm` 直接调用因本机签名校验失败，未能作为有效执行入口；使用项目已配置的 `mise exec -- pnpm ...` 运行相同脚本后全部通过。该差异属于本地工具链入口，不是本次代码或测试失败。

## 12. 真机手工验收步骤

> 当前尚未执行真机播放。以下步骤需要产品所有者或设备操作者完成并记录证据。

### 12.1 准备

- [ ] 启动当前 workspace 的 PostgreSQL、Server、一个 Embedded 节点和 Frontend。
- [ ] 确认 Server 已应用 `m20260801_000001_create_initiative_voice_deliveries.sql`。
- [ ] 确认只启用一个支持 Voice output 的 Embedded Channel。
- [ ] 确认设备已经绑定，health 为 Healthy，扬声器音量大于 0。
- [ ] 确认 master mute 关闭、当前不处于 quiet hours。
- [ ] 确认 initiative opening Provider 与 TTS Provider 可用；不要在记录中暴露密钥。
- [ ] 在 Cognition Inspector 记录验收前的 event、decision、generation、Web delivery 和 Voice delivery 数量。

### 12.2 正常双渠道路径

- [ ] 在 Personality Lab 提交一个能够形成 selected spoken action 的全新 Observation / Opportunity；不要复用旧终态记录冒充新验收。
- [ ] 确认 Web Chat 先出现且 Web receipt 为 completed / `web_chat_persisted`。
- [ ] 确认同一 Decision 下出现 Embedded Voice receipt，初始可见 pending，随后进入 terminal。
- [ ] 若 Voice 为 completed，现场确认真实设备只播放一次，并记录目标 Channel ID、听到的文本和时间。
- [ ] 对照 Web message 与设备听到内容，确认语义和文字来自同一冻结 utterance，没有第二次生成或渠道改写。
- [ ] 刷新 Cognition Inspector 和 Personality Lab，确认回执 ID 不变，页面刷新没有再次播放。
- [ ] 重放相同幂等请求，确认返回相同 receipt identity 且设备不重复播放。

### 12.3 安全与跳过路径

- [ ] 打开 master mute 后使用全新事件验证：上游可能在创建 Web delivery 前直接 hard stop；无论在哪一层停止，都不得发声或出现 Voice completed。若在隔离测试入口让带有 mute 快照的 reservation 到达 dispatcher，应为 skipped / `policy_master_mute`。
- [ ] 在 quiet hours 使用全新事件验证：上游可能先做 restraint；无论在哪一层停止，都不得发声或出现 Voice completed。若在隔离测试入口让带有 quiet-hours 快照的 reservation 到达 dispatcher，应为 skipped / `policy_quiet_hours`。
- [ ] 将设备音量设为 0 后使用全新事件验证：Voice 为 skipped / `playback_muted`，Web 不回滚。
- [ ] 解绑设备后使用全新事件验证：Voice 为 skipped / `device_unbound`，Web 不回滚。
- [ ] 若测试环境允许，启用第二个合格 Embedded Channel，确认 Voice 为 skipped / `channel_ambiguous`，不会猜测设备或广播。

### 12.4 失败与恢复路径

- [ ] 在测试 Provider 中安全模拟一次 TTS 失败，确认 Voice failed，Web 仍 completed。
- [ ] 在测试 Channel 中安全模拟一次发送失败或超时，确认 Voice failed，Web 仍 completed。
- [ ] 若要验证崩溃窗口，只能在隔离测试环境中进行：claim 后终止 worker，等待 reservation 过期，确认公共状态为 failed 且不会自动重播。
- [ ] 验收结束后恢复 master mute、quiet hours、音量、绑定和 Channel 配置，不保留测试态设置。

手工证据记录：

| 项目 | 记录 |
| --- | --- |
| 验收日期/操作者 |  |
| Server commit / build |  |
| Embedded commit / build |  |
| 设备与 Channel ID |  |
| Decision ID |  |
| Generation ID |  |
| Web delivery ID |  |
| Voice delivery ID |  |
| Voice terminal status / reason |  |
| 是否真实听到且仅一次 |  |
| 备注 |  |

## 13. 已知风险与假设

1. **尚未真机播放验收。** 自动测试只证明软件合同、持久化、API 和测试替身行为，不能证明真实设备已经发声。
2. **at-most-once 会接受漏播。** 设备发送后、终态写入前发生崩溃时不会自动重放，这是本 MVP 的明确产品取舍。
3. **只支持唯一设备。** 多个 active Embedded Channel 会 skipped；尚无用户偏好、房间路由或广播策略。
4. **策略来自冻结 Decision context。** master mute 与 quiet hours 使用该 Decision 的上下文快照；运行过程中策略状态改变的实时一致性不在本 MVP 内。
5. **设备能力依赖现有 Channel 合同。** health、binding、volume 和 `send_audio` 的真实性取决于 Embedded adapter 与设备实现。
6. **音频格式固定。** 当前为 WAV / 24 kHz / mono；不同硬件的解码兼容、音量和听感需要真机确认。
7. **公共状态经过归一化。** UI 不区分内部 `pending` 与 `in_progress`，也不区分普通 failed 与崩溃恢复的 interrupted；详细原因依赖 `reason_code`。
8. **无 Chat 聚合。** 用户在 Chat 中只看到规范 Web message，不会看到一条额外的“已播报”系统事件。
9. **Clippy 仍有既有 warning。** 本轮 exit 0，但 `alia-server` 的 167 条 warning 未纳入 MVP-E1 的无关清理范围。

## 14. 用户确认项

请逐项勾选；未勾选项可在下方写明修改要求。

- [ ] 我确认 Web Chat 是规范记录，Voice 是不回滚 Web 的附加渠道。
- [ ] 我接受 at-most-once 取舍：不确定是否已播放时，宁可漏播，也不自动重播。
- [ ] 我接受 MVP-E1 只选择唯一 active Embedded 设备；0 个或多个设备均 skipped。
- [ ] 我接受 master mute、quiet hours、绑定、音量、health、TTS、发送检查及其 fail-closed 结果。
- [ ] 我确认 additive `voice_delivery` 不改变既有 `delivery` / `delivery_status` API 语义。
- [ ] 我确认本 MVP 不新增 Voice Chat event，也不做 Chat 聚合。
- [ ] 我确认 Cognition Inspector 与 Personality Lab 的 Web / Voice 独立回执展示符合预期。
- [ ] 我已按第 12 节完成真机验收，并补全证据记录。
- [ ] 我确认当前 MVP-E1 可以验收通过。

确认结论：

- [ ] 通过
- [ ] 有条件通过，需完成下列事项
- [ ] 退回修改

批注 / 待修改项：

1. _待填写_
2. _待填写_
3. _待填写_

确认人：____________________

确认日期：____________________

## 15. 推荐下一 MVP

推荐进入 **MVP-E2：真机可观测性与用户可控设备路由**，建议范围：

1. 完成并固化至少一套真实 Embedded 设备端到端验收证据；
2. 增加用户可配置的首选 Voice 设备，替代“多设备直接 skipped”的临时策略；
3. 增加设备端可审计的 accepted / playback terminal identity，同时保持不确定副作用不自动重播；
4. 增加实时 master mute / quiet-hours policy snapshot 的产品定义与一致性测试；
5. 提供 Voice 时延、skip/failure reason 分布和设备健康的隐私安全运维视图；
6. 在明确产品需求后，再评估是否需要 Chat 中的 Voice 状态聚合，避免在 MVP-E1 静默扩展 Chat 契约。

MVP-E2 启动确认：

- [ ] 同意按上述范围进入设计确认
- [ ] 先完成 MVP-E1 真机验收再决定
- [ ] 需要重新定义下一 MVP 范围
