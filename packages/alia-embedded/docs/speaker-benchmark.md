# 嵌入端声纹模型 benchmark

本工具用于执行声纹方案 Phase 0：在完全相同的注册集和测试集上比较多个 sherpa-onnx Speaker Embedding 模型。它只读取本地 WAV、执行 1:N 检索并输出 JSON，不接入在线 STT、Server、SQLite 或设备控制链路，因此 benchmark 失败不会影响 Alia 现有功能。

当前候选模型：

- CAM++：优先验证的低资源基线；
- ERes2Net-base：精度候选，用于评估额外延迟是否值得。

阈值 `0.60` 与 Top-1 margin `0.05` 只是起始参数，不能直接作为量产阈值。最终值必须用目标设备、目标麦克风和真实房间数据标定。

## 1. 数据准备

仅使用得到明确同意的语音。注册音频、测试音频和 benchmark 报告可能包含敏感身份信息，不要提交到 Git，也不要复用日常私密对话。

建议每位注册用户准备至少 3 段、每段 3–8 秒的注册音频；测试集要与注册音频分离，并覆盖：

- 近讲、远讲、侧向说话；
- 安静、音乐/电视背景、设备自身播放；
- 正常语速、轻声、疲劳或感冒状态；
- 已注册用户与未注册用户；
- 不同日期采集，避免只测试同一次录音条件。

所有输入必须是 16 kHz、单声道 WAV。可选的 ffmpeg 转换命令：

```bash
ffmpeg -i input.wav -ac 1 -ar 16000 output.wav
```

复制示例 manifest 到仓库外或被忽略的位置，然后替换 WAV 路径：

```bash
cp packages/alia-embedded/docs/speaker-benchmark.example.json /tmp/alia-speaker-manifest.json
```

相对 WAV 路径以 manifest 所在目录为基准。`expected_profile_id: null` 表示未注册用户。manifest 限制为最多 128 个注册用户、每人 32 段注册音频和 10,000 个 trial，避免误载入无界数据。

## 2. 下载候选模型

```bash
bash scripts/download-speaker-models.sh
```

默认下载到 `config/models/speaker/`。该目录属于本地模型目录，不应提交。脚本会打印实际文件的 SHA-256；模型确定后，应把审核过的哈希固定到发布清单，并在设备安装阶段强制校验。

## 3. 执行 benchmark

```bash
cargo run -p alia-embedded --bin alia-speaker-benchmark -- \
  --manifest /tmp/alia-speaker-manifest.json \
  --model campplus=config/models/speaker/3dspeaker_speech_campplus_sv_zh-cn_16k-common.onnx \
  --model eres2net-base=config/models/speaker/3dspeaker_speech_eres2net_base_200k_sv_zh-cn_16k-common.onnx \
  --threshold 0.60 \
  --min-margin 0.05 \
  --warmup 1 \
  --iterations 3 \
  --num-threads 1 \
  --output /tmp/alia-speaker-benchmark.json
```

不指定 `--output` 时，JSON 写到 stdout，执行进度写到 stderr。每个模型独立执行：某个模型加载或推理失败时，其他模型仍会继续，报告内该模型标记为 `status: failed`，命令最终以非零状态退出。

时延统计从创建 sherpa stream 开始，到 embedding 计算完成结束，不包含 WAV 文件读取；`--iterations` 会对每个 WAV 重复推理，只把最后一次 embedding 用于检索。`--warmup` 不计入时延。

## 4. 报告解读

每个模型报告包含：

- `enrollment_extraction_latency`、`trial_extraction_latency`：min/mean/P50/P95/P99/max；
- `correct_known_accepts`：已注册用户被正确本地接受；
- `false_rejects`：已注册用户进入低置信度远端复核；
- `misidentifications`：已注册用户被错误识别为另一个本地用户；
- `false_accepts`：未注册用户被错误接受，是最重要的安全指标；
- `correct_unknown_reviews`：未注册用户正确进入远端复核；
- 每个 trial 的 Top-1/Top-2 分数、margin、判定原因和时延。

本工具把“低于阈值”或“Top-1/Top-2 margin 不足”标记为 `needs_remote_review`，对应未来 Server 复核路径；benchmark 本身不上传音频。

## 5. Phase 0 验收表

至少在 Raspberry Pi 5 的目标系统镜像上记录以下数据，不要用开发机结果替代：

| 指标 | CAM++ | ERes2Net-base | 约束/选择原则 |
| --- | ---: | ---: | --- |
| embedding P50 / P95 | 待测 | 待测 | 不应阻塞现有 STT/TTS 实时性 |
| 已注册用户正确接受率 | 待测 | 待测 | 结合远端复核率评估 |
| 未注册用户 false accept | 待测 | 待测 | 优先最小化，不因追求召回放宽 |
| misidentification | 待测 | 待测 | 必须单独观察，不能并入 false reject |
| 远端复核率 | 待测 | 待测 | 决定带宽、费用和离线体验 |
| 峰值 RSS / CPU | 待测 | 待测 | 与 STT、唤醒词并发实测 |
| 设备温度、持续运行降频 | 待测 | 待测 | 至少连续运行 30 分钟 |
| ONNX 文件大小 / 冷启动 | 待测 | 待测 | 纳入设备更新与启动预算 |

建议先以 false accept 与 misidentification 为硬约束，再比较远端复核率和 P95 时延。如果 ERes2Net-base 没有带来足够显著的错误率改善，优先选择 CAM++ 以保留嵌入端资源余量。

## 6. 与生产链路的边界

Phase 0 只负责模型选择与阈值数据。生产接入仍按架构文档分阶段完成：

1. 实现可替换的 `SpeakerEmbeddingEngine`，加载 Phase 0 选定模型；
2. 实现加密的本地 profile/embedding store 与注册状态机；
3. 在 VAD 之后旁路执行识别，不改变 STT 成功条件；
4. 仅在策略允许且网络可用时把低置信度片段提交 Server；
5. 模型、存储或 Server 任一模块失败时，返回 `unavailable/unknown`，现有语音请求继续按纯本地无身份路径执行。

完整设计见 [`docs/architecture/speaker-identity.md`](../../../docs/architecture/speaker-identity.md)。
