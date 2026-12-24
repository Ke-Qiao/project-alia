# 全双工：从离线验证到第一次上机

2026-11-18。本轮未连接设备、未修改线上数据库、未更换模型。交付包只有程序和校验值，不含账号、模型、密钥或生产配置。

## 离线观察

- [会话日志](../../run/duplex-field-candidate-20261118/session.log)：第二次重连后保持在线，追加提醒仍是同一条。测试在提醒占用播放位置时写入回执；不再输入也不再重连，提醒释放位置后，会话主动交出**一条待播的原订票结果**。另一条用例中订票成功、邮件未确认时不报全部完成；邮件取消后才报两项各自的结果。
- 同一份日志的 `result interrupted`：结果已经开始、播放未完成时再断线，新会话按原语音任务和原请求补报整段短结果，不重新执行订票。收到播放完成后再次重连没有重播，订票执行记录始终只有一条。这不是从上次听到的字开始续读。
- [播放与传输](../../run/duplex-field-candidate-20261118/transport.log)、[本地断句模型](../../run/duplex-field-candidate-20261118/audio.log)、[Linux ARM64 虚拟串口和绑定](../../run/duplex-field-candidate-20261118/pi-virtual-io.log)。这些分别测了软件播放顺序、合成中文断句、虚拟唤醒和绑定变更；不能替代扬声器、麦克风和真人判断。
- [订票用例](../../packages/alia-server/src/grpc/voice_session.rs#L1991)注入转写，从语音输入队列直接取任务，再用 SQL 创建一条已派发记录并更新为成功。日志的 `simulated_dispatches=1` 是用例打印的设定；实查的是账本行数和重复认领被拒，不是接收方收到的 HTTP 请求数。[修复前后及播放帧顺序](session-recovery-2026-11-18.md)另有记录。

## Jev 没有在这轮语音测试中运行（11 月 19 日更正）

11 月 18 日验证了任务和播放顺序，没验证“稳定语音输入 → Jev 选 minor 或 major → 实际回答”。纠正、追加、附和由 VoiceSession 根据判轮结果和转写规则处理，不是 Jev 的三个输出。11 月 4 日的[十条真实 Jev 分类记录](decision-routing.md#本轮实际结果)从准备好的文本开始，没有生成回答，不能移作这次的语音验收。

**11 月 19 日更新：已通过本机 Magpie 实调 OpenAI Decisions，不用 Jev。** 只换业务分类，不换 minor／major 回答模型，不改附和、纠正、追加或回执恢复。Alia 发到 `http://127.0.0.1:3425/v1/decisions`，显式选 `openai/gpt-6-luna`，只接受实际返回的 `gpt-6-luna`；密钥留在 Magpie。官方[协议说明](https://developers.openai.com/api/docs/guides/decisions)。[这次的 Magpie 记录](../../run/magpie-decisions-RnwUjV/magpie.csv)显示四条成功调用均为 `provider=openai`、`host=api.openai.com`、`swapped=false`。两条直接请求用于确认网关协议，另两条来自 Alia 的隔离语音测试。

同一会话的两段合成中文经本地 Easy-Turn 得到完整转写，然后送入正式的已识别语音入口。问“一周有几天”选 minor，比较端云架构选 major。两轮均未降级；按同一 Alia 请求关联到 OpenAI 请求 ID、最终回答角色和已保存的回答 ID。[逐轮日志](../../run/magpie-decisions-RnwUjV/voice-routing.log)。回答角色用测试替身计数，没测试真实聊天模型生成、设备 gRPC 收音、扬声器或真人抢话；分类耗时不是用户听到回答的延迟。

本次只在隔离运行时启用。复用时，将[配置片段](../../config/magpie-decisions.example.toml)放入测试 Server 的 `server.d`，保留原 minor／major；如有持久化的路由设置，须让实际生效的 `core.llm.roles.routing` 为 `magpie_decision`。生产服务未重启，11 月 18 日打过包的程序不含这一改动，不能拿旧包验新接口。重跑带费用的测试须显式指定独立的 `ALIA_TEST_DATABASE_URL` 和只含合成 `minor.pcm` / `major.pcm` 的 `ALIA_DECISION_PCM_DIR`（16 kHz 单声道 PCM16），再运行 `cargo test -p alia-server --test server_runtime classifier::magpie_routes_recognized_speech_to_the_selected_answer_role -- --exact --ignored --nocapture`。

**11 月 19 日：完整 VoiceSession 已验证真实回答。** 新建隔离 Server；同一个 gRPC 流连续送两段合成语音，未绕过收音或直接提交转写。两轮的 OpenAI Decisions 分别选 minor、major，核对两条实际回答的供应商响应 ID，均为原配置经 Magpie 调用的 DeepSeek Flash（输出预算分别为 1024／4096），没有分流降级、缓存命中或兜底回答。该项验证到真实回答落库为止，没有验证设备声学或扬声器。复杂轮将“端侧”听成“端测”。[逐轮原文和失败记录](../../run/full-voice-magpie-wWEHR4/REPORT.md) · [JSONL](../../run/full-voice-magpie-wWEHR4/turns.jsonl) · [回答上游对账](../../run/full-voice-magpie-wWEHR4/magpie-answer-receipts.csv)。

## 上机顺序与停止条件

1. 先只读核对 Mac、Pi、设备绑定、现用程序路径、配置、模型目录和数据库目的地；在解包目录执行 `shasum -a 256 -c SHA256SUMS`，Pi 本机用 `ldd` 核对候选程序依赖。目标不符、缺库或无法分清测试库与业务库就停。保留旧程序和配置；数据库若要升级，先备份并确认可恢复。旧登录在此次迁移后须重新登录，回退程序不能撤销数据库迁移。
2. 用测试账号、隔离库和测试绑定。不要为跑用例解绑正在使用的设备或更换其密钥。使用正常启动链，核对实际生效的 `policies.duplex.conversational`；在协议事件确认 Ready 协商了 `dialogue_tasks=true`，或实际观察到独立的追加受理和澄清。仅有 `continuous voice session ready` 日志不能证明这一点。旧的 `r1_live` 使用测试配对和受控检测器，不能拿它代替这一轮。
3. 先不接订票服务。真人让系统生成较长回复，在它说话时依次说“嗯嗯”“不是周五，是周六”“还有，提醒我带身份证”，等它问时间再说“明早八点”。分别记录是否误停、是否还念旧日期、是否只有一个提醒，以及听到澄清的时机。若持续自我打断、声音重叠或识别错对象，留双端时间和任务 ID，先停，不用重复唤醒来掩盖问题。
4. 订票只用可延迟回执、能计数的测试接收方，没有就不做真实订单代替。让订单一直不回执，断开**测试语音连接**并重连一次，追加提醒，再断开并重连一次。第二次恢复后等提醒开始播放再补原订单成功回执，不说话、不再重连。通过条件：提醒完整播完后主动报订票结果一次；提醒一条；测试接收方只收到一次提交；结果关联原任务及请求。
5. 另起一轮，在结果已经听到但尚未说完时断线。重连允许从头补报结果，不允许下第二单。听完再重连应静默。双端保留时间、会话/任务/请求/操作 ID、播放开始及完成事件；测试接收方单独记提交次数和回执时间，人工另记实际听到的顺序。导出日志不带令牌、原始麦克风录音或私钥。
