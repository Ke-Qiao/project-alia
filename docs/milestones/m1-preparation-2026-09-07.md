# M1 启动准备与软件证据：2026-09-07

用户已确认 [M1 合同](roadmap-2026-09-07.md)，本轮 Embedded 使用 Mac 麦克风。本文记录实际完成的准备及剩余条件；[六场景验收包](m1-mac-acceptance.md) 中的现场样本尚未执行，M1 尚未验收通过。

## 已核实的环境

| 项目 | 实际证据与边界 |
| --- | --- |
| PostgreSQL | OrbStack 可访问；独立临时 pgvector PostgreSQL 的 32 项专项全部通过，见 [M0 补验](m0-validation-2026-09-07.md#postgresql-补验2026-09-07)。产品数据库没有用于专项测试 |
| Mac 设备 | 沙箱外 `system_profiler SPAudioDataType` 确认默认 MacBook Pro 麦克风 44,100 Hz、扬声器 48,000 Hz；这不是 CPAL 真实收放音验证 |
| Embedded 音频配置 | CPAL、默认输入输出、16 kHz 单声道采集、24 kHz 单声道播放；系统设备原生速率与应用目标速率分别记录 |
| 绑定与音频留存 | 当前 SQLite 只读摘要没有绑定记录；`dev.skip_binding=false`；`audio_debug.enabled=false`，没有启动录音 |
| 现有监听 | 检查时 50051 有用户其他项目的 Python 服务；未终止该进程。已实现监听与发现广播共同使用可配置端口，尚未启动替代端口的 Embedded |
| 主 LLM | 主模型使用 DeepSeek `deepseek-v4-flash`；用户明确授权后的一次 `GET /models` 返回 HTTP 200，目标模型在列表中。未发送聊天请求，未输出秘密值 |
| 当前 STT/TTS 选择 | `config/settings.toml` 覆盖基础 TOML，实际为 `noop` / `noop`。服务已就绪与 Alia 已切换使用该服务必须分别验证 |
| Whisper | 复用本机已有 `whisper.cpp` 和 `ggml-large-v3-turbo.bin`，仅回环启动；`GET http://127.0.0.1:8080/health` 返回 `{"status":"ok"}`。未发送音频，未测识别质量；实际加载模型为 `large-v3-turbo`，不是基础配置中的 `large-v3` 标识 |
| TTS | 用户提供 `/Users/ke-qiao/Developer/GPT-SoVITS` 后，已加载现成 Juno v2ProPlus、CPU/fp32，回环 9880 的 OpenAPI 返回 HTTP 200。明确参考音频仍待核对，尚未合成或播放 |

先前沙箱内 Docker socket 和音频枚举的失败不代表本机容器运行时或麦克风损坏，已通过具备本机访问权限的只读检查纠正。

## 本轮实现

- Embedded 的 Cargo package 增加 `default-run = "alia-embedded"`，解决已有多个 binary 时正常启动命令无法选择目标的问题。没有修改另一个 binary 的实现。
- 普通语音使用已有 VoiceTurn UUID 关联单调计时，专用 `alia_server::voice_timing` 日志为 DEBUG，默认 info 不输出。只记录 `voice_turn_id`、`stage`、`event`、`elapsed_us` 和固定 message。
- 计时覆盖 STT/路由等已有阶段、首个非空 LLM chunk、单句 TTS、首个非空音频 payload、发送及取消结果。没有新增数据库写入、网络请求或模型调用，也未修改人格、句长、句间静音和表达策略。
- 新增 `discovery.grpc_port`，默认仍为 50051。gRPC listener、mDNS 和 BLE 共同使用此值；开发模式继续只监听回环。非法端口在写盘前拒绝，合法远程修改要求重启，重启前广告不提前改成新端口。

语音计时采集过滤器：

```text
RUST_LOG=warn,alia_server::voice_timing=debug
```

`elapsed_us` 从 Server pipeline 接受完整 AudioInput、创建 VoiceTurn 开始，不包括设备 VAD、采集和上传。单句 TTS 的 started/completed 只包合成调用，不含前面的表达解析和后面的 WAV decode。首 chunk 是 pipeline 消费端观察时间。

`first_audio_ready` 仅为非空软件 payload 就绪：完整 TTS 流中的首块可能只是 WAV 容器头；句级路径则在 WAV decode 后观察 PCM。不能把它统一当作首个可播放采样。`audio_delivery/completed` 仅为 channel 发送 future 成功，不能证明实际听到。

`voice_turn_id` 是语音取消生命周期的身份，不保证等于持久化 AgentTrace 的 `turn_id` 或设备播放 request ID。本轮没有改变这些现有身份合同或增加跨端关联字段。日志只比较同一 `voice_turn_id`、同一单调时钟域的阶段，不能直接减去 Embedded 墙钟。终态缺失保留为未知，不推断成功。当前没有现场延迟样本，不声称速度提升。

## 临时语音资源

仓库脚本指定的 KWS、SenseVoice、Silero VAD 原始资源已下载到 `/tmp/alia-m1-models-53cYBU`。三份下载的大小与 SHA256 均匹配官方 release asset 元数据；压缩包完整读取并检查解包路径。来源、摘要与文件列表记录于该目录 `manifest.json`，未修改用户 `config/models`。

原配置的两个唤醒词“你好阿利亚”“Hey Alia”均保留在临时 `sherpa-kws/keywords_raw.txt`。中文词已经官方转换器转为词表内 token，结果为 `keywords.zh.txt`。英文 `ALIA` 不在原英文词典中，转换器会跳过整条英文词，即使退出码为 0；因此没有生成会被误认为双词就绪的 `keywords.txt`。

下一轮可先用原有中文唤醒词建立中文场景基线；英文唤醒仍记为待处理，不能声称已通过。临时资源的下载与 token 校验不等于 Rust 模型加载成功或真实唤醒效果。声纹资源没有下载、评测或接入。

## 自动检查

| 命令 | 实际结果 |
| --- | --- |
| `cargo test -p alia-server --lib channels::pipeline::turn::tests` | 退出 0，6 通过 |
| `cargo test -p alia-server --lib channels::pipeline::streaming::tests` | 退出 0，6 通过 |
| 两个语音计时文件的 `rustfmt --check --edition 2024` | 退出 0 |
| `cargo test -p alia-embedded --test config --test settings_security` | 退出 0，23 通过 |
| `cargo test -p alia-embedded --lib grpc_` | 退出 0，6 通过 |
| `pnpm run check` | 最终退出 0，完整执行下列九项 |
| `pnpm test` | 551 通过、0 失败、32 ignored；忽略项另走 PostgreSQL 专项 |
| `pnpm run test:embedded` | 139 通过、0 失败、0 ignored，默认 features |
| `pnpm run test:frontend` | 85 通过、0 失败、0 skipped |
| `pnpm run fmt:check` | 通过，退出 0 |
| `pnpm run lint` | 通过；Server library 166 条既有 warning、binary 1 条既有 warning |
| `pnpm run lint:embedded` | 通过；27 条既有 warning |
| `pnpm --filter alia-frontend run typecheck` | 通过，退出 0 |
| `pnpm --filter alia-frontend run build:web` | 通过，Web 产物成功导出 |
| `cargo build -p alia-proto` | 通过，退出 0 |
| `git diff --check` | 通过，退出 0 |
| `pnpm run test:postgres` | 最终代码在独立库复验：32 通过、0 失败、0 ignored、退出 0 |

语音计时新增 6 项行为回归，验证字段白名单、单调计时、成功/失败/取消、关闭中断仍执行、无 turn 不输出、首次非空标记共享，以及取消时释放发送 future 且不伪报完成。

端口回归覆盖旧配置、新端口、非法输入不落盘，以及实际 mDNS/BLE init 与 Settings gRPC handler 的重启边界。Mac 上的 BLE 数据编码测试不代表 Linux BLE 硬件广播已经验证。

完整日志为 `/tmp/alia-m1-check-20260907.log` 和 `/tmp/alia-m1-postgres-final-20260907.log`。临时数据库容器 `alia-m1-pg-20260907-063226` 已在复验后停止并由 `--rm` 清理；现有产品容器保留。Whisper 仅回环运行在 8080，日志为 `/tmp/alia-m1-whisper-20260907.log`，供下一步联调复用。

## 本轮修改文件

| 文件 | 改动 |
| --- | --- |
| `packages/alia-server/src/channels/pipeline/turn.rs` | 语音阶段单调计时与回归 |
| `packages/alia-server/src/channels/pipeline/streaming.rs` | 首块、合成、发送与取消观测及回归 |
| `packages/alia-embedded/Cargo.toml` | 正常启动默认 binary |
| `packages/alia-embedded/src/config/types.rs` | gRPC 端口字段与校验 |
| `packages/alia-embedded/src/module/builder.rs` | listener 端口与接口策略回归 |
| `packages/alia-embedded/src/module/discovery.rs` | 发现端口及重启边界回归 |
| `packages/alia-embedded/tests/config.rs` | 配置兼容与非法端口回归 |
| `packages/alia-embedded/tests/settings_security.rs` | 设置更新原子性回归 |
| `config/embedded.example.toml` | 可配置端口示例 |
| `packages/alia-embedded/docs/configuration.md` | 端口与重启说明 |
| `docs/README.md` | 验收文档入口 |
| `docs/milestones/roadmap-2026-09-07.md` | 记录 M1 已确认及 Mac 平台 |
| `docs/milestones/m0-validation-2026-09-07.md` | PostgreSQL 补验结果与环境判断纠正 |
| `docs/milestones/m1-mac-acceptance.md` | 六场景步骤与未执行样本表 |
| `docs/milestones/m1-preparation-2026-09-07.md` | 本次准备、检查与剩余条件 |

## 下一步与用户参与

主代理核对真实 TTS 服务和音色后，准备独立体验配置、绑定与六场景。不得把当前 noop 配置启动成功当成语音就绪，也不得用软件回执替代现场听验。

用户已提供 TTS 项目并授权 DeepSeek 只读验证，无需重复提供。当前需核对参考音频；真实场景开始时，主代理给实际页面地址和原有中文唤醒词，用户负责说话、听验与人格评价。

DeepSeek 的首次只读请求曾被自动审批拒绝，理由是需要用户明确授权该凭据用途。用户随后明确回复“允许”，之后才执行一次 `GET https://api.deepseek.com/models`：TLS 验证开启，不跟随重定向，HTTP 200 且配置模型在列表中。没有绕过先前拒绝，也没有追加聊天请求；这不证明实际生成质量或首 token 延迟。

## 模型服务接通续记

- GPT-SoVITS 使用用户现有 `Juno-e30.ckpt` 与 `Juno_e16_s80.pth`，未下载、训练或切换模型。其初始化会回写传入 YAML，因此以 `/tmp/alia-m1-sovits-53etuxe9/tts_infer.yaml` 副本启动；原 dirty YAML 启动前后 SHA256 相同，源码未修改。
- 当前 TTS 进程 PID 16334，监听 `127.0.0.1:9880`。`/tts` 支持 GET/POST，但每次请求仍要求 `ref_audio_path`，仅加载权重或调用 `/set_refer_audio` 不能替代该字段。未把接口 HTTP 200 当作音频合成成功。
- 已准备 `/tmp/alia-m1-embedded-AYwglX/embedded.toml`，沿用 56 项现有语音参数，使用已校验模型和中文首批唤醒词；其工作目录必须是该临时目录，使 key、SQLite、plugins 和其他运行态不落入用户仓库。控制面使用既有仅回环 dev 绑定，音频 ingress 仍验证设备签名。
- 独立体验数据库为容器 `alia-m1-runtime-pg-20260907-072154`，回环端口 32769，未挂载用户数据卷。此库用于后续机械链路调试，不导入产品数据库的人格、记忆或对话；默认人格结果不能作为用户现有人格验收证据。
- `cargo build -p alia-server -p alia-embedded` 首次退出 101，原因是沙箱禁止解包 Cargo 缓存内已锁定的 `rustversion`；在正常缓存权限下重跑退出 0，耗时 54.65 秒。失败与业务代码无关，日志为 `/tmp/alia-m1-runtime-build-final-20260907.log`。

这批续记仍不代表麦克风收放音、唤醒质量、参考音色、真实 LLM 生成、六场景或端到端速度已通过。
