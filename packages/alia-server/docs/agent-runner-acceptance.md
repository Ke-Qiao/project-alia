# AgentRunner 重构验收

> 本文保留 2026 年 11 月的设计与验证记录。现行[按轮宿主](runtime-systems.md#tool-calling)统一推进模型请求和工具调用。可信回执只接受带 `parts` 的对象格式。

2026-11-20 在 `codex/api-contract-errors` 的本地工作树施工。起点是 `16fa5c1` 及当时未提交的修改。服务端使用 Rust，Rig fork 固定在 `c2ff3e30`。数据库检查使用本次专建的 PostgreSQL 17 / pgvector 容器，每个测试隔离自己的数据。协议和语音使用合成输入。下表按[计划书](agent-runner-execution-plan.md)的编号对应。

| 项 | 实际观察 |
|---|---|
| 1 · 设置重启 | 通过 HTTP 写入 `noop`，运行中的 Rig 继续开放工具；重启后实例关闭工具。写回 `rig` 后再次重启，实例重新开放工具。精简构建会拒绝不可用的选择。 |
| 2 · 语音 | 对同一个语音入口设置 `noop`、模型不支持工具、选择 `none`、指定工具不可用、深度为零或工具数为零，六种情况各发 1 次模型请求、产生 0 笔操作、交付 2 个音频包。指定可用工具时，即使用户没提工具名也执行 1 次，第二轮总结并交付音频。`auto` 连续完成两笔独立操作，第三轮总结并交付音频。 |
| 3 · 每轮工具范围 | 模型违反 `None` 或在合法调用后混入 `Specific` 以外的调用，整批新增 0 行。适配器篡改工具定义时模型请求数为 0。重复兑现同一引用共 1 行，过期引用新增 0 行，批内取消只保留取消前的 1 行。工具被撤下后，下次模型请求数为 0；同名定义被替换时设备调用数为 0。 |
| 4 · 原生历史 | Rig 和自定义 Runner 都经过 Gemini 编码器。第二次实际编码的请求保留第一轮的合成签名。总结时保留重放所需的工具声明，并发送 `NONE`。模型强行再调工具时，账本仍只有第一笔操作。 |
| 5 · 调用配对 | 同名两个调用，一个省略 ID，一个由供应商给 ID。逆序提供的回执在第二次请求中按原调用顺序配对，每笔都拿到自己的结果。 |
| 6 · 暂停和撤权 | 暂停时撤权并恢复，尚未启动的模型请求计数为 0，已经在途的请求计数为 1，向 Runner 释放的结果为 0。将上一回合的原生历史和回执送入下一回合，新增模型请求和操作均为 0。模型文本流结束后，在送往 TTS 前撤权产生 0 次合成请求，在合成途中撤权保留原有的 1 次请求，两种情况均交付 0 个音频包。 |
| 7 · 缓存 | 自定义 Runner 只返回回答文本。宿主记录到一次工具操作和两次模型请求，待审核缓存实际新增 0 行，普通工具追踪中没有回执正文。 |
| 8 · 装配 | 配置省略后端时，带 `harness-rig` 的构建选 Rig，精简构建选 noop。精简构建显式选 Rig 得到含配置键与修复办法的错误。程序注入的 Runner 优先。 |
| 9 · 历史回执 | 已核实的旧格式账本回执中，文本、JSON 和图片按原顺序重放，PNG 到达模型编码的 `inlineData` 字段。同形状的第三方 JSON 仍作为数据传递。原账本内容和首次模型 ID 均保留。 |
| 10 · 拒绝、确认丢失 | 模型遗漏 `query` 时，下一轮实际收到 `invalid_input` 和原因，操作新增 0 行，解释经过 TTS 到达音频通道。真实数据库故意延迟提交，第一次按身份核查时 0 行，提交后 1 行，worker 调用 0 次。受理待核实后，后续同批调用及模型新发的重试合计没有新增提交。两次语音重连也没有重派。 |
| 11 · 操作身份 | 同一意图换模型标签后仍只有 1 行，原回执保留首个标签，新模型收到自己的关联 ID。同键改参数被拒。同一轮内每个工具调用都有独立的操作键。 |

## 代码与运行方式

自定义 Rust 后端实现 `AgentRunner::run`，用 `ServerBuilder::with_runner` 注入。Runner 只能请求模型或兑现宿主交给它的引用，工具结果由 Execution 记录。外部配置、feature 和健康项的名称以及持久设置优先级见[服务架构](architecture.md)。可运行的[自定义 Runner 示例](../src/agent_runner/tests.rs)展示了如何保留协议历史。

语音恢复使用[数据库迁移](../migrations/m20261120_000001_voice_tool_admission.sql)，保存最后一次尝试的操作键和各次明确拒绝的错误码。设备已收到操作时，取消回合仍允许 Execution 保存迟到回执。遇到待核实的操作时，本轮收起后续工具并允许模型总结，以免用新键再发一次。

## 验证记录

本轮联合验证 25 项通过，Execution 数据库验证 32 项通过，语音重连 4 项通过。默认与精简构建均通过全目标编译和 HTTP 设置重启验证。各组有重叠，计数分别列出。

本地原始日志在仓库的 `run/agent-runner/`。编译和测试使用 Cargo 1.96.0。[参与验证的本地源码指纹](../../../run/agent-runner/source-sha256.txt)可用来辨认包含未提交修改的版本。数据库使用一次性 `ALIA_TEST_DATABASE_URL`，语音测试使用软件音频通道。供应商协议检查使用本机合成响应。

| 验证 | 命令或入口 | 日志 |
|---|---|---|
| Interaction、协议和语音 | `cargo test --offline --locked -p alia-server --lib -- modules::interaction::integration_tests::memory_search modules::interaction::integration_tests::runner_voice native_replay voice_recovery_distinguishes_rejection configured_runner_lifecycle --nocapture --test-threads=2` | [整合验证](../../../run/agent-runner/integrated.log) |
| Execution | `cargo test --offline --locked -p alia-server --test execution_service -- --nocapture` | [32 项数据库验证](../../../run/agent-runner/execution-final.log) |
| Gemini 签名和回执 | `cargo test --offline --locked -p alia-server --lib native_tool_round_preserves -- --nocapture` | [两种 Runner 的正常与违规总结轮](../../../run/agent-runner/both-runners-wire.log) |
| 在途工具回执与撤权 | `cargo test --offline --locked -p alia-server --lib publication_while_receipt_is_held` | 核对关联 ID、代次和输出权限。 |
| 语音和撤权 | `cargo test --offline --locked -p alia-server --lib -- voice_respects_runner held_sentence_rechecks_context --nocapture` | [十种工具选择](../../../run/agent-runner/runner-voice-final.log) · [排队和在途音频](../../../run/agent-runner/tts-revocation.log) |
| 语音恢复 | `cargo test --offline --locked -p alia-server --lib -- voice_recovery_distinguishes_rejection conversational_reconnect_reads_effect two_reconnects_with_late_booking_receipt booking_partial_receipts_and_disconnect --nocapture` | [4 项重连与交付检查](../../../run/agent-runner/voice-reconnect-final.log) |
| HTTP 设置与重启 | `cargo test -p alia-server --test server_runtime persisted_runner_selection_controls_the_next_server_instance -- --nocapture`，再加 `--no-default-features` 重跑 | [默认构建](../../../run/agent-runner/runner-restart.log) · [精简构建](../../../run/agent-runner/runner-restart-lean.log) |
| 编译范围 | `cargo check -p alia-server --locked --offline --all-targets`，默认与 `--no-default-features` | [默认构建](../../../run/agent-runner/all-targets-default.log) · [精简构建](../../../run/agent-runner/all-targets-lean.log) |
| 工具排序与模型配置 | `cargo test --offline --locked -p alia-server --test interaction_tools --test llm_providers` | [路由和提供方配置](../../../run/agent-runner/routing-providers.log) |
| 模块边界 | `python3 scripts/check-server-boundaries.py` | [检查结果](../../../run/agent-runner/boundaries.log) |
