# M0 验证记录：2026-09-07

范围以 [M0 可靠性里程碑](m0-reliability.md) 为准。本记录针对当前未提交工作区，不表示所有既有实现均由本轮新增，也不代替 MVP-E1 的真机和产品验收。

状态：M0 补漏修复完成，`pnpm run check` 最终退出 0；PostgreSQL 专项最初因测试环境不可访问退出 101，后在 2026-09-07 的 M1 启动准备中补跑，32 项全部通过、退出 0，数据库验证缺口已补齐。下文保留首次执行证据，并补记恢复结果。

## 本轮复核与修复

- Server subagent 复核现有 OOBE 写入目标、Unix 目录替换防护与音频 ingress 上限，未发现本范围内需要追加修复的确证缺陷。
- 音频 subagent 复现外层发送取消后 TTS producer 未释放的问题；首轮 `pnpm run check` 在对应 Server 回归失败，library tests 为 377 通过、1 失败，后续检查没有执行。
- 音频复核另发现未进入上传的播放准备会话没有过期恢复。修复限定为未 claim 的准备阶段，采用 10 秒惰性租约；已开始上传不受该租约影响。
- 前端 subagent 复现 Voice 回执接受无时区、无效日历日期及数字式日期字符串的问题。修复限定 Voice 时间校验，保留合法小数秒与时区偏移，以及独立的 Web 回执结果。
- 已有设置草稿保护与严格 pending `completed_at: null` 校验保留，不重复修改。
- 独立 Server reviewer 复核音频改动，未发现本次 Drop guard 与准备会话租约中的确证缺陷。
- 整合检查还发现两个既有 M0 回归断言的格式差异，仅调整这两处换行后重新完成统一检查。

本轮实际修改文件：

| 文件 | 本轮改动 |
| --- | --- |
| `packages/alia-server/src/channels/embedded/channel.rs` | 音频 producer 的取消生命周期保护 |
| `packages/alia-server/src/channels/embedded/playback_tests.rs` | 测试服务正确响应首块音频前的取消，保留上游释放断言 |
| `packages/alia-embedded/src/grpc/audio_service.rs` | 未认领播放准备会话的有限租约与四项行为回归 |
| `packages/alia-frontend/lib/cognition-inspector/view-model.ts` | Voice 专用严格日期时间校验 |
| `packages/alia-frontend/tests/cognition-inspector.test.cjs` | 非法日期、有效日期与 Web 独立状态回归 |
| `packages/alia-embedded/tests/audio_playback.rs` | 一处测试断言换行 |
| `packages/alia-server/src/oobe/storage.rs` | 一处测试断言换行 |
| `docs/milestones/m0-validation-2026-09-07.md` | 本次验证记录 |

## 速度与 Alia 表现的验收口径

- 取消时释放音频生产任务，不等待下一块 TTS；准备会话过期检查在本地状态锁内执行，不新增逐块网络往返或后台计时任务。
- 保留音频逐块生成、逐块发送，不改为收齐整段后再发送。已 claim 的上传不因准备租约到期而截断。
- 不修改 persona、Prompt、模型、主动触发条件或冻结 utterance。Voice 失败不回滚 Web，也不因不确定播放结果自动重播。
- 自动测试验证任务释放、错误传播与数据合同。真实首响应、打断延迟、流式听感和人格自然度尚未在固定设备与 Provider 上测量，本轮不声称性能提升。

## 验证结果

以下均为本轮实际执行结果。首轮取消回归失败、修复后整合检查中的格式失败均已整改；最终统一入口退出 0。

| 命令 | 最终结果 |
| --- | --- |
| `pnpm run check` | 通过，退出 0；完整执行下列九项 |
| `pnpm test` | 545 通过、0 失败、32 ignored；被忽略的 PostgreSQL 测试不算通过 |
| `pnpm run test:embedded` | 131 通过、0 失败、0 ignored；默认 features |
| `pnpm run test:frontend` | 85 通过、0 失败、0 skipped |
| `pnpm run fmt:check` | 通过 |
| `pnpm run lint` | 通过；Server library 166 条 warning、binary 1 条 warning |
| `pnpm run lint:embedded` | 通过；27 条 warning |
| `pnpm --filter alia-frontend run typecheck` | 通过 |
| `pnpm --filter alia-frontend run build:web` | 通过，成功导出 Web 产物 |
| `cargo build -p alia-proto` | 通过 |
| `git diff --check` | 通过 |
| `pnpm run test:postgres` | 退出 101；首个 affective_shadow 测试程序的 18 项均在测试库初始化处失败，后续测试程序未执行 |

定向回归也完成先失败再通过：外层取消在修复前等待上游释放超时，修复后 Server playback 5/5；准备租约修复前 2/4 失败，修复后 Embedded audio_service 5/5，真实本地 gRPC audio_playback 8/8；Voice 日期回归修复前 1/2 失败，修复后 2/2。

PostgreSQL 环境预检：`ALIA_TEST_DATABASE_URL` 未设置；`docker ps` 和 `docker --context default ps` 均因 socket 不存在失败。尝试通过已有 OrbStack 应用恢复容器运行时，系统返回 `kLSNoExecutableErr`（应用可执行文件缺失）。本机 PATH 也未提供 PostgreSQL CLI。本轮没有把产品数据库用作测试库，也没有更改本地服务配置。

专项关键错误为 `ALIA_TEST_DATABASE_URL is not set`，发生在测试库初始化而非本轮业务断言。恢复本地容器运行时后，创建支持 `pgcrypto`、`vector` 的独立测试数据库，将 `ALIA_TEST_DATABASE_URL` 指向该库，再执行 `pnpm run test:postgres`；测试账号需要创建扩展与 schema 的权限。

本机日志位于 `/tmp/alia-m0-validation-XXBsDV/`：`check.log` 保留格式失败轮次，`check-final.log` 保留最终完整通过记录，`postgres.log` 保留数据库专项环境失败记录。临时日志不作为仓库文件提交。

### PostgreSQL 补验：2026-09-07

用户确认 OrbStack 正常后，主代理在具备本机 socket 访问权限的执行环境中成功运行 `docker ps`，确认已有产品 PostgreSQL 正常运行。先前的沙箱内 socket/应用检查结果不足以证明本机 OrbStack 损坏；本次不需要用户修复或重装容器运行时。

主代理用本机已有 `pgvector/pgvector:pg17` 镜像创建独立的临时容器，端口仅发布到 `127.0.0.1` 的随机端口，未挂载产品数据卷。专用测试账号通过环境变量注入该次命令，不修改仓库配置，也不对已有 `alia-postgres` 执行测试。

| 命令/测试程序 | 实际结果 |
| --- | --- |
| `pnpm run test:postgres`，设置独立库的 `ALIA_TEST_DATABASE_URL` | 通过，退出 0，32 通过、0 失败、0 ignored |
| `affective_shadow` PostgreSQL 专项 | 18 通过 |
| `auth` PostgreSQL 专项 | 2 通过 |
| `phase3b_natural_initiative` PostgreSQL 专项 | 7 通过 |
| `settings_api` PostgreSQL 专项 | 1 通过 |
| `skills` PostgreSQL 专项 | 4 通过 |

本次日志：`/tmp/alia-m1-postgres-20260907.log`。该结果补齐 M0 的数据库验证；不代表 M1 的 Mac 收放音、真实 Provider、速度和现场听验已经完成。

## 验收边界

- Embedded 默认 features 的自动检查与真实 Raspberry Pi 音频播放分别验收；模拟 backend 不能证明扬声器实际发声。
- ingress 的 10 分钟上传限制是资源上限，不是鉴权保证时长；PCM 内容上限为 5 分钟。实际鉴权继续遵守现有 token 的时效规则。
- 后续联合验收需记录设备、Provider、同文单次播放、静音与失败表现，并由用户确认人格和表达体验。
