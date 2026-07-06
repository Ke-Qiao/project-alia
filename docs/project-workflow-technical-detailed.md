# Project Alia 详细工作流（当前代码路径）

这份文档是“工程细节版”，用于给需要追问实现细节的人讲解。它比非技术版更细，会标出关键包、文件和方法名。

> 重要纠正：当前语音入口不是“ASR 先接收关键词”。当前代码里先由 `WakeWordEngine::detect` / `SherpaOnnxKws::detect` 做关键词唤醒；唤醒后进入语音捕获和 VAD；捕获完成后才由 `EdgeSttEngine::transcribe_short` 做本地短句 STT。如果本地直响规则没有命中，再上传给 server 侧 STT + LLM pipeline。

![Project Alia 详细工作流](./project-workflow-technical-detailed.svg)

为了讲解清晰，下面还有两张分段图：

- 语音热路径：![语音热路径](./project-workflow-technical-voice.svg)
- Agent 热路径：![Agent 热路径](./project-workflow-technical-agent.svg)

## 当前主路径总览

```text
麦克风 PCM
  -> embedded wakeword 检测
  -> direct response 提示音
  -> post-wake 语音捕获
  -> VAD 判断说话结束
  -> edge STT 尝试本地短句识别
  -> 本地 direct response 或上传 server
  -> server audio ingress
  -> server STT
  -> transcript correction
  -> process_text
  -> memory/persona/history/cache/router/tools/LLM
  -> final answer
  -> expression plan + TTS
  -> embedded playback / future motion
  -> conversation events + memory capture + cache trace
```

文本聊天入口从前端 `ChatScreen::sendMessage` 开始，经过 `/api/v1/conversations/{id}/messages`，然后直接进入同一个 `process_text`。也就是说语音和文本不是两套大脑，只是入口不同。

## 0. 启动与模块装配

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 0.1 | `packages/alia-embedded/src/module/builder.rs` | `EmbeddedBuilder::build` | 创建 `EmbeddedStore`、`EventBus`、`AudioBus`、音频调试器、传感器注册表等共享资源。 |
| 0.2 | `packages/alia-embedded/src/module/factory.rs` | `create_wakeword` / `create_edge_stt` / `create_vad` | 根据 `config.modules.*` 创建具体模块，例如 `sherpa_onnx` 或 `noop`。 |
| 0.3 | `packages/alia-embedded/src/module/builder.rs` | `init_embedded_module` / `start_embedded_module` | 初始化并启动 wakeword、edge STT、VAD、direct response、audio capture、audio playback、motion、discovery。 |
| 0.4 | `packages/alia-embedded/src/module/speech.rs` | `SpeechPipeline::new` / `SpeechPipeline::start` | 启动语音状态机，订阅 `AudioBus` 和 `EventBus`。 |
| 0.5 | `packages/alia-embedded/src/module/builder.rs` | `audio_capture.start_capture(&ctx.audio_bus)` | 麦克风采集模块开始持续写入 `AudioFrame`。 |
| 0.6 | `packages/alia-embedded/src/module/builder.rs` | `EmbeddedNode::run` | 启动 embedded gRPC 服务，包括 `AudioStreamService`、settings、sensor、expression。 |

## 1. 语音入口：从唤醒词到上传 server

| 步骤 | 位置 | 方法 | 输入 | 输出 / 下一步 |
| --- | --- | --- | --- | --- |
| 1.1 | `module/traits.rs` | `AudioCaptureBackend::start_capture` | 麦克风原始音频 | PCM `AudioFrame` 写入 `AudioBus`。 |
| 1.2 | `module/speech.rs` | `SpeechPipeline::start` loop | `rx.recv()` 得到音频帧 | 进入唤醒词检测。 |
| 1.3 | `module/traits.rs` / `module/sherpa.rs` | `WakeWordEngine::detect` / `SherpaOnnxKws::detect` | PCM 帧 | 检测到关键词时返回 `WakeWordEvent`。 |
| 1.4 | `module/speech.rs` | `play_direct_response_action_or_keyword(ACTION_WAKEWORD, keyword, ...)` | `WakeWordEvent.keyword` | 播放唤醒提示音。 |
| 1.5 | `module/speech.rs` | `play_direct_response_action(ACTION_LISTENING_START, ...)` | listening_start action | 播放“开始听你说话”的本地提示音。 |
| 1.6 | `module/speech/capture.rs` | `PendingSpeechCapture::wakeword` | `WakeWordEvent` | 创建等待捕获状态。 |
| 1.7 | `module/speech/capture.rs` | `prepare_vad_for_capture` | VAD engine | `vad.reset()` 成功则启用 VAD，失败则固定窗口兜底。 |
| 1.8 | `module/speech/capture.rs` | `SpeechCapture::new` / `SpeechCapture::push` | 后续 PCM 帧 | 累积用户唤醒后说的内容。 |
| 1.9 | `module/traits.rs` / `module/sherpa.rs` | `VoiceActivityEngine::accept` / `SherpaOnnxVad::accept` | PCM 帧 | 返回 `Silence`、`Speech`、`Finished` 或 `Unavailable`。 |
| 1.10 | `module/speech/capture.rs` | `SpeechCapture::completion_reason` | timestamp + VAD 状态 | 决定 `vad_finished`、`max_duration`、`no_speech_timeout` 等结束原因。 |
| 1.11 | `module/speech/utterance.rs` | `handle_utterance` | 完整 `SpeechCapture` | 进入本地 STT 与直响判断。 |
| 1.12 | `module/traits.rs` / `module/sherpa.rs` | `EdgeSttEngine::transcribe_short` / `SherpaOnnxStt::transcribe_short` | 捕获后的 PCM | 尝试本地短句转文字。 |
| 1.13 | `module/traits.rs` | `DirectResponseEngine::match_keyword` | 本地 STT 文本 | 如果命中 cancel / goodbye / 本地指令，则本地播放并结束或继续跟听。 |
| 1.14 | `module/speech/utterance.rs` | `upload_or_play_fallback` | 未被本地处理的捕获音频 | 优先上传 server，失败则播放 fallback。 |
| 1.15 | `module/speech/transport.rs` | `upload_to_server` | `SpeechCapture` | 读取绑定状态，推导 server audio ingress endpoint。 |
| 1.16 | `module/speech/transport.rs` | `ingress_auth` | device keypair | 创建 embedded ingress bearer token。 |
| 1.17 | `module/speech/transport.rs` | `upload_pcm16_to_server` | PCM + auth | gRPC 调用 `ServerAudioIngressClient::upload_captured_audio`，发送 `CapturedAudioChunk`。 |

## 2. 语音打断路径

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 2.1 | `module/speech.rs` | `WakeWordEngine::detect` | 如果播放 TTS 或等待 server 思考时再次检测到唤醒词，进入打断判断。 |
| 2.2 | `module/speech.rs` | `playback.stop_playback` | 本地立即停止当前播放。 |
| 2.3 | `module/speech/transport.rs` | `interrupt_server_active_turn` | 向 server 发送 `InterruptActiveTurnRequest`。 |
| 2.4 | `packages/alia-server/src/grpc/audio_ingress.rs` | `ServerAudioIngressService::interrupt_active_turn` | 发布 `ChannelEvent::InterruptActiveTurn`。 |
| 2.5 | `packages/alia-server/src/channels/pipeline.rs` | `process_event(ChannelEvent::InterruptActiveTurn)` | `VoiceTurnRegistry::interrupt` 取消当前语音轮次，并调用 channel stop playback / cancel expression。 |

## 3. Server 接收语音并转成文本

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 3.1 | `packages/alia-server/src/grpc/audio_ingress.rs` | `ServerAudioIngressService::upload_captured_audio` | 校验 bearer token，并确认 channel 是 embedded channel。 |
| 3.2 | 同上 | `stream.message().await` loop | 收集所有 `CapturedAudioChunk`，合并为 `AudioPayload`。 |
| 3.3 | 同上 | `event_bus.publish` | 发布 `ServerEvent::ChannelInput(ChannelEvent::AudioInput)`。 |
| 3.4 | `packages/alia-server/src/channels/pipeline.rs` | `spawn_pipeline` | 订阅 `EventBus`，收到 `ChannelInput` 后并发调用 `process_event`。 |
| 3.5 | 同上 | `process_event(ChannelEvent::AudioInput)` | `VoiceTurnRegistry::begin` 注册当前语音轮次，支持后续打断。 |
| 3.6 | 同上 | `prepare_audio_for_stt` | 把 PCM/Opus/WAV 转成 server STT 需要的 `AudioEncoding`。 |
| 3.7 | 同上 | `modules.stt.transcribe_result` | 调用 server 侧 STT provider，得到 `TranscriptionResult`。 |
| 3.8 | 同上 | `correct_stt_transcript` | 可选地让 LLM 做保守转写纠错；风险高时要求用户澄清。 |
| 3.9 | 同上 | `process_text` | 把修正后的文本送入统一 Agent Pipeline。 |

## 4. 文本聊天入口

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 4.1 | `packages/alia-frontend/app/(app)/chat.tsx` | `ChatScreen::sendMessage` | 创建前端 pending turn、生成 `turnId`、清空输入框。 |
| 4.2 | 同上 | `ensureConversation` | 没有会话时调用 `useCreateConversation` 创建 `web` channel 会话。 |
| 4.3 | 同上 | `openStream` / `connectConversationStream` | 打开 WebSocket，准备接收 `stream_chunk` 和 `stream_end`。 |
| 4.4 | 同上 | `apiRequest` | POST `/api/v1/conversations/{id}/messages`，body 包含 `content`、`stream`、`turn_id`。 |
| 4.5 | `packages/alia-server/src/api/conversations.rs` | `send_message` | 校验用户权限，设置 active session，创建 `ApiChatChannel`。 |
| 4.6 | 同上 | `run_text_chat_turn` | 文本入口进入 `process_text`，与语音入口复用同一套后半段。 |

## 5. 统一 Agent Pipeline

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 5.1 | `packages/alia-server/src/channels/pipeline.rs` | `process_text` | 统一处理文本输入，无论来自语音还是前端。 |
| 5.2 | 同上 | `stable_user_uuid` | 把 channel user id 变成稳定 UUID，用于记忆、缓存和会话。 |
| 5.3 | 同上 | `build_base_system_messages` | 生成基础 system messages，包含 persona、runtime memory、skill context。 |
| 5.4 | 同上 | `build_runtime_prompt_context` | 从 memory backend 取 `MemoryContextPack`，渲染成私有上下文。 |
| 5.5 | 同上 | `conversation.get_or_create_active_session` | 找到或创建当前用户/通道的 active session。 |
| 5.6 | 同上 | `conversation.get_history` | 拉取历史消息作为上下文。 |
| 5.7 | 同上 | `AgentTrace::record(turn_started)` | 写入 agent event，前端可用于 trace 面板。 |
| 5.8 | 同上 | `modules.cache.get` | exact cache 命中且安全时直接返回。 |
| 5.9 | 同上 | `semantic_cache_candidates` | 可选语义缓存候选，安全时直接返回，否则作为参考上下文。 |
| 5.10 | 同上 | `modules.router.route` | 决定走 `CacheHit`、`Skill`、`MinorLlm` 或 `MajorLlm`。 |
| 5.11 | 同上 | `modules.skills.resolve` | Skill 路线下解析技能 prompt、cacheable、preferred tools。 |
| 5.12 | `packages/alia-server/src/channels/pipeline/tools.rs` | `select_all_tools` / `select_tools_for_skill` | 从工具注册表选出本轮可见工具。 |
| 5.13 | 同上 | `select_ranked_or_llm_filtered_tools` | 使用 routing text/keywords/embedding 排序，必要时小模型再过滤。 |
| 5.14 | `packages/alia-server/src/channels/pipeline.rs` | `execute_llm_response` | 根据是否有工具、是否可流式，选择普通 LLM、流式 LLM 或工具循环。 |

## 6. 工具循环与确认

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 6.1 | `channels/pipeline/tools.rs` | `run_llm_tool_loop` | 注入 `TOOL_USE_SYSTEM_PROMPT`，告诉模型如何调用工具。 |
| 6.2 | 同上 | `llm.chat_with_tools` / `llm.chat_stream_with_tools` | 使用 provider 原生 tool/function calling。 |
| 6.3 | 同上 | `normalize_tool_response` / `parse_text_tool_calls` | 如果 provider 不支持原生工具，则解析严格 JSON fallback。 |
| 6.4 | 同上 | `tool_requires_confirmation` | 检查工具定义和 policy，判断是否需要用户批准。 |
| 6.5 | 同上 | `create_tool_confirmation` | 对高风险工具写入 pending confirmation，保存 continuation。 |
| 6.6 | `frontend/app/(app)/chat.tsx` | `ToolConfirmationCard` | 在聊天界面展示确认卡片。 |
| 6.7 | `frontend/lib/api/hooks.ts` | `useApproveToolConfirmation` / `useRejectToolConfirmation` | 调用 approve/reject API。 |
| 6.8 | `server/src/api/tool_confirmations.rs` | `approve_chat_confirmation` | 批准后调用 `resume_confirmed_tool_confirmation`。 |
| 6.9 | `channels/pipeline.rs` | `resume_confirmed_tool_confirmation` | 还原工具循环上下文，从被暂停的工具调用处继续。 |
| 6.10 | `channels/pipeline/tools.rs` | `execute_confirmed_tool_call` | 给 arguments 加 `confirmed: true` 后执行工具。 |
| 6.11 | 同上 | `execute_pipeline_tool_call` | 普通工具走 timeout 包裹后调用 `modules.tools.execute`。 |
| 6.12 | `server/src/tools/builtin.rs` | `BuiltinToolRegistry::execute` | 找到具体 `ToolExecutor`，发布 ToolCallStarted/Completed event。 |
| 6.13 | 同上 | `SandboxWriteFile::execute` / `SandboxRunCommand::execute` 等 | 真正执行受控文件写入、命令、记忆、传感器、调度等能力。 |
| 6.14 | `channels/pipeline/tools.rs` | `tool_result_message` | 把工具结果塞回 LLM message，让模型继续生成最终回复。 |

## 7. 回答、表达、TTS 和回放

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 7.1 | `channels/pipeline.rs` | `observe_assistant_affect_for_turn` | 根据路由、工具使用、是否 fallback 等更新表达运行时。 |
| 7.2 | 同上 | `plan_expression_for_response` | 生成 `ExpressionPlan`、`ExpressionInput`、TTS trace。 |
| 7.3 | `channels/pipeline/streaming.rs` | `deliver_tts_audio` | 如果 channel 支持语音，调用 TTS 并发送给 channel。 |
| 7.4 | 同上 | `modules.tts.synthesize_stream_request` | 优先尝试 streaming TTS。 |
| 7.5 | 同上 | `modules.tts.synthesize_request` | streaming 不可用或失败时使用 buffered TTS。 |
| 7.6 | `server/src/channels/embedded/channel.rs` | `EmbeddedChannel::send_audio_stream` / `send_audio` | 通过 `AudioStreamClient` 调用 embedded 的 `play_audio` 和 `upload_audio`。 |
| 7.7 | `embedded/src/grpc/audio_service.rs` | `AudioStreamService::play_audio` | 在 Pi 端登记 pending playback，并返回 ack。 |
| 7.8 | 同上 | `AudioStreamService::upload_audio` | 接收音频 chunk，调用 `playback_chunk`。 |
| 7.9 | 同上 | `playback_chunk` | PCM 解码后调用 `AudioPlaybackBackend::play`。 |
| 7.10 | `server/src/channels/pipeline.rs` | `execute_expression_and_trace` | 若有动作/表情计划，调用 channel `execute_expression` 并记录 trace。 |
| 7.11 | `server/src/channels/embedded/channel.rs` | `execute_action(\"execute_expression\")` | 通过 embedded expression gRPC 交给动作/身体表达适配器。 |

## 8. 持久化、记忆和复盘

| 步骤 | 位置 | 方法 | 做什么 |
| --- | --- | --- | --- |
| 8.1 | `channels/pipeline.rs` | `persist_text_interaction` | 写入 user message 和 assistant message。 |
| 8.2 | `channels/pipeline/memory_capture.rs` | `capture_turn_memory` | 根据 memory policy 提取可长期保存的事实、偏好、项目、边界。 |
| 8.3 | `channels/pipeline.rs` | `record_memory_capture_trace` | 把 memory capture 的结果写入 agent event。 |
| 8.4 | `channels/pipeline.rs` | `cache_write_for_response` | 判断是否可以创建 pending cache entry。 |
| 8.5 | `channels/pipeline.rs` | `AgentTrace::record(turn_completed)` | 记录最终路由、是否 stream、是否用工具、响应长度。 |
| 8.6 | 同上 | `event_bus.publish(ConversationTurnCompleted)` | 通知前端、后台 insights 或其他订阅方。 |

## 给外行讲时的精简解释

- `wakeword` 是“叫醒它”：只判断有没有关键词，不理解完整句子。
- `VAD` 是“判断你说完没有”：不负责理解内容。
- `edge STT` 是“本地先听懂一点”：只用于短句和本地直响，不是完整大脑。
- `server STT + process_text` 是“正式进入大脑”：从这里开始语音和文本共用同一条 Agent 路径。
- `router` 是“分诊台”：判断走缓存、技能、小模型、大模型。
- `tools` 是“手”：能读传感器、写沙箱、跑受控命令、记忆、调度。
- `confirmation` 是“刹车”：高风险动作需要用户明确批准。
- `TTS/expression` 是“嘴和身体”：把最终回答变成声音和未来动作。
- `AgentTrace/memory` 是“复盘和长期记忆”：让人能看懂它为什么这么做，也让下次更连续。
