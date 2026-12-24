# Alia 非前端项目盘点 · 2026-11-18

范围是 `16fa5c1` 加本地未提交修改，不是正在部署的版本。按入口和关键调用链检查 Rust Server、Embedded、共享协议/传输、插件宿主、Python Easy-Turn、配置、数据库检查脚本和发布记录；不是逐行证明每个驱动或第三方依赖都正确。此次只读代码和已有记录，没有启动服务、连接数据库或设备。下文路径从仓库根目录算起。

## 先修：权限和数据

| 问题 | 什么时候出错 | 建议与完成条件 |
|---|---|---|
| 首管理员没有安装者身份证明。`packages/alia-server/src/api/auth.rs:236`，`bootstrap/runtime.rs:230`（相对于 Server `src`） | 空库时按注册先后决定管理员；事务锁能防两个首管理员，不能证明先到的人是安装者。正式 HTTP 还使用宽松 CORS。不是说当前实例已经暴露公网。 | 首次认领只走本地安装许可；认领后停止公开自助认领。分别配置 HTTP 和设备监听，不靠 CORS 鉴权。 |
| 未绑定设备部分 RPC 默认放行。`packages/alia-embedded/src/grpc/auth.rs:33`、同目录 `sensor_service.rs:32`、`settings_service.rs:78` | 新设备和尚未重新配对的设备，未绑定分支在读凭据前就返回成功；这不影响已绑定设备已有的签名检查。 | 未绑定只开放必要发现和带本地一次性许可的配对。未绑定、解绑后、已绑定三态分别列出准许的 RPC；可在软件中验证。 |
| 退出与刷新并发时，新凭据可以留下。`packages/alia-server/src/api/auth.rs:320`、`:388` | 刷新先完成，再提交旧 refresh token 登出，后者可返回成功但没有撤销新 token。密码成本配置也没有生效：`src/auth/password.rs:9`、`:25` 各自用默认 Argon2，没有独立计算并发预算。 | 给同一登录会话的轮换 token 共同标识；退出撤销该会话，不影响其他设备。落实密码成本配置和计算上限。 |
| 开发库和验证库都容易被用错。`docker-compose.yml:6`、`scripts/verify-software.sh:24`、`packages/alia-server/tests/plugin_storage.rs:103` | 开发 Compose 没有将端口限制到回环，且采用固定开发凭据。验证脚本仅在未设置数据库 URL 时创建隔离库；已有 URL 时，插件检查会在连接默认 schema 安装表和扩展。这是两条独立风险，本次没有运行它们。 | 开发端口默认只绑回环；验证默认只用自建临时库。保留外部测试库能力时要显式选择并确认可丢弃；测试表使用独立 schema。 |

## 直接影响连续交谈的问题

- **接得住追加，不等于能马上办追加。** `packages/alia-server/src/grpc/voice_session.rs:655` 的待办在会话内存里；`:684` 等旧输出结束才取下一项。因此查票拖得很久时，第二项“提醒我”的澄清也得等；断线时待办不能靠这段队列恢复。先把独立任务的受理/澄清与播报顺序分开。需要跨断线保留时持久化任务身份，不能简单重放涉及副作用的请求。
- **纠正和附和仍有文字规则兜底，不是普遍理解。** `grpc/voice_session/dialogue.rs:134、196、245`（相对于 Server `src`）。例如旧任务只有一个，“不是所有车都有座位吗？”可能按前缀改写旧任务；“对对对”不在附和兜底名单，若上游返回 Respond 就不能靠这层避免新增任务。多件事时按任务原文是否包含主题来定位，换同义词会要求澄清。优先处理带问句的否定、同义指代和附和后接正文；不确定时保留原任务，别只扩关键词表。
- **模型线程卡住和服务存活是两回事。** `services/easy-turn/src/alia_easy_turn/app.py:113、121、183、196`：一次只容许一项推理，HTTP 超时不终止原生运算；它不退出，后续请求就一直 busy，但 health 仍报 ready。保留单并发保护，分开报告“进程活着”“当前忙”“超时多久仍未释放”；不要一超时就放进下一次推理。同类问题还有 Server `src/api/health.rs:52`：模块 unhealthy 写在 JSON，但只看 HTTP 成功码的探针看不出来。
- **提交播放不等于听到了。** `packages/alia-server/src/channels/embedded/playback.rs:273` 和 `crates/proto/src/output_control.rs:490` 明确保留物理呈现时钟限制。11 月 18 日的 `run/duplex-dialogue-20261118/README.md` 区分了真实本机 Easy-Turn + 合成 PCM 与受控播放回环；真实回放曾超时，也曾把更正、追加合成一句。不要用最终成功样例替代首错，更不要把它写成真人叠音已通过。模型不用换。

## 其余值得处理的事项

| 模块 | 已核实的边界 | 下一步 |
|---|---|---|
| 会话 API | `packages/alia-server/src/api/conversations.rs:176` 按创建时间从早到晚截取，最多 5000 条，无继续读取的位置。长会话尾部不能靠调大 limit 访问。部分接口的参数错误还混用纯文本和 JSON。 | 先加带稳定次序的游标；错误体在公共提取层统一，保留各域的具体原因。 |
| Memory | `packages/alia-server/src/modules/memory/service.rs:2851` 把部分列读取错误当空数组或 None，包括来源事件和过期时间；`service/context_read.rs:114` 也用此映射。列缺失或类型错与合法 NULL 因而无法区分。不是已观察到数据丢失。 | 可空值照常解析，读取失败明确报错；验证有问题的投影不会伪装成无来源或无过期时间。 |
| 数据库兼容 | `packages/alia-server/docs/api-design-follow-ups.md` 第 9 项记录 PG18 非空约束旧名残留，项目脚本选 PG17。不是历史命令丢失或重放。 | 当前发布明确写 PG17；若承诺 PG18，用向前迁移处理已安装库，不修改已经执行的迁移。 |
| 发布证据 | `.gitignore:26` 默认忽略 `run/`；本机存在本轮语音 README 和日志，但这份目录没有 Git 跟踪文件。只交付源码时，同事无法从仓库打开这些引用。 | 每个候选保留随源码走的脱敏摘要、版本、复现条件与校验值；受控归档原始日志，不把原声、凭据或数据库内容整体提交。 |
| 模块归属 | `packages/alia-server/docs/auth-access-module-refactor-design.md` 是方案，不是实现。身份判断仍分散在 handler、middleware、platform；rules/scheduler 与模块目录并存。 | 先统一真实权限行为及事务，再搬目录；不要为整齐而重写 Execution、插件或全部适配层。 |

## 不能算“坏了”的部分，以及真正还没收尾的部分

- Execution worker 已限制并发、持有进行中的任务并处理持久化失败；WASM 宿主已有执行超时、运行与初始化 fuel 限制（`packages/alia-server/src/modules/execution/worker.rs:15`、`crates/alia-plugin-runtime/src/lib.rs:211`）。两者不应因为交互改造就推倒重来；不能把聊天取消等同于已撤销外部动作。
- 现行 `docs/todo.md` 的 V01/V02/V05 分别是 Companion 等待恢复、Harness 时间/数据库截止、Linux Resume 缺回执与同时出现的 SQL 等待。**没有确认三者同因。** V03 已修过安全巡检停止和健康不恢复，不能笼统说“数据库断一下所有模块就死”；原部署恢复及关闭仍有尾项。V06 已补上传提前结束的诊断，不是已确定根因。下一次有对应首错再沿同一请求核对 worker、回执、数据库阻塞者，不重复整套测试碰运气。
- V04/V07、AEC、真实升级回退和持续运行属于待验证，不是今天发现的新代码错误。已有隔离备份恢复、旧版本真人对话和 Pi 阶段记录，不能替当前工作区的发布验收。具体 ROS/具身适配器、通用设备、多实体及暂缓的 R1 固件工作按 `docs/todo.md`、`docs/refactor/deferred.md` 的恢复条件处理，不在本轮启动。

**处理顺序：** 先堵住测试误写库、默认网络暴露及设备未认领权限；随后落实安装认领和会话撤销。语音线上保持模型不动，优先解开任务受理对播放结束的依赖，并能看见模型卡忙。再处理会话分页、Memory 读取错误和发布证据。实机留到用户明确开启，不用等设备才能推进这些软件工作。
