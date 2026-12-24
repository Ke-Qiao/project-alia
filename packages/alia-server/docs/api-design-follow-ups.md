# API 设计待考察事项

本轮只记录这些行为和影响，留待后续决定是否调整。未声明的接口另见 [OpenAPI 覆盖表](openapi-coverage.md)。

2026-11-18 更新：以下是历史检查结果。登出现在撤销整次登录，首管理员改为本地认领，设备初次绑定需要本地许可；并不代表邀请制、所有访问控制或整个重构方案均已实现。见[变更和验证记录](../../../docs/operations/session-recovery-2026-11-18.md)。

2026-11-11 已补充[认证、访问边界与模块归属的干净重构方案](auth-access-module-refactor-design.md)。它为第 1、5 及下方第 10–13 项提出目标设计，尚未实施；不能把设计结论当作修复完成。

## 1. 登出只吊销提交的 refresh token

**现状。** [`refresh`](../src/api/auth.rs) 在同一个事务中吊销旧 token 并签发新的 token；[`logout`](../src/api/auth.rs) 只查找并吊销请求中那一条 token，旧 token 已吊销时也返回成功。[刷新 token 数据模型 `Model`](../src/entity/refresh_token.rs) 没有会话或轮换链标识。[JWT `Claims`](../src/auth/jwt.rs) 也没有会话标识；[`AuthUser::from_token`](../src/auth/middleware.rs) 验签并查询账户状态，不查登出记录。

**影响。** 刷新先提交时，随后用旧 token 登出仍返回成功，但新 refresh token 仍可用。账户保持启用时，已签发的 access token 也不会因登出而立即失效。Web 的 [`signOut`](../../../clients/web/lib/auth/sign-out.ts) 先清本地会话再尝试登出，[`createTokenRefresher`](../../../clients/web/lib/auth/token-refresh.ts) 拒绝将晚到的刷新结果写回已清除的会话。网络失败时也可能只完成本地退出。

**待考察。** 明确定义退出当前设备、退出全部设备的含义，是否要求同一会话轮换出的 token 一起失效，是否要求 access token 即时失效，以及刷新和登出并发时由哪方决定最终状态。

## 2. 请求提取失败的状态码和响应格式不一致

**现状。** 会话 [`get_messages`](../src/api/conversations.rs) 的 `Path` / `Query` 和 [`logout`](../src/api/auth.rs) 的 `Json` 由 Axum 直接提取。参数反序列化失败或 JSON 语法错误默认返回纯文本 400；请求体超过提取器限制返回 413；媒体类型缺失或不匹配返回 415；JSON 合法但字段缺失或类型不符返回 422。相同类型的 JSON 提取错误在 [Execution 的 `ExecutionApiError`](../src/api/effects.rs) 会变成域错误 400，在 [Companion 的 `update_policy`](../src/api/companion.rs) 会变成通用校验错误 400。

**影响。** 客户端不能总用 `error.code` 或 `reason` 区分失败；类似的输入问题在不同接口可能得到不同 HTTP 状态。[OpenAPI](../../../clients/web/openapi/openapi.json) 为登录、注册和 `PATCH /api/v1/users/me` 的 400 同时声明了 `application/json` 和 `text/plain`，但当前 `@hey-api/openapi-ts` [生成的 `LoginErrors`、`RegisterErrors` 和 `UpdateMeErrors`](../../../clients/web/lib/api/generated/types.gen.ts) 将 400 类型都写成 `ErrorResponse`。Web 的 `toApiError` 仍需接收实际出现的纯文本。

**待考察。** 先定哪些提取错误应保留各自的 HTTP 状态，再统一结构化错误映射，并为受影响的操作逐一声明响应。验证生成器如何处理同一状态的多种媒体类型，保留真实的 OpenAPI 声明。

## 3. 通用错误和域错误的 `code` 缺少共同分类

**现状。** [通用 `ErrorCode`](../src/error.rs) 用大写下划线，[`ExecutionErrorCode`](../src/api/effects.rs) 和 [`DeliveryErrorCode`](../src/api/deliveries.rs) 用小写下划线；[`CompanionErrorDetail`](../src/api/companion.rs) 回执用大写下划线，并要求携带原操作 ID 或原修订号。例如，通用权限错误用 `AUTH_FORBIDDEN`，Execution 和 Delivery 的部分 403 用 `unauthorized`。

**影响。** 跨模块客户端不能只靠统一字符串规则判断错误含义或重试动作。有些域错误携带恢复所需的身份信息，合并时不能丢掉这些字段。Web 的 [`toApiError`](../../../clients/web/lib/api-error.ts) 接受任意字符串，却在类型上将其当成通用枚举成员；域错误、新代码或代理响应里的未知字符串仍可能出现，调用方不能把枚举当作运行时保证。

**待考察。** 明确通用错误分类与域内恢复语义各自的职责，统一服务端与生成客户端的类型，明确如何表示未知代码。

## 4. 无权访问和不存在的会话可以被区分

**现状。** [`load_authorized_session`](../src/api/conversations.rs) 先按 UUID 查记录。查无记录返回 404；查到记录，但调用者既非创建者也非管理员，返回 403。详情、删除、消息、事件和表达跟踪共用这条路径。

**影响。** 知道或猜到 UUID 的已登录用户可以判断记录是否存在，无法凭此读取内容。这个差异是否可接受取决于会话存在性是否也算私有信息。

**待考察。** 决定是否只在有权查看记录的情况下区分这两个状态；如需隐藏存在性，再考虑按权限过滤查询，并同步调整声明与调用方。

## 5. 管理员能通过更新入口把自己的账号标记为已删除

**现状。** [`update_user_me`](../src/api/users.rs) 直接调用按 ID 更新的 `update_user`。普通用户不能改 `role` 或 `status`；管理员可以改自己的这两个字段，`validate_status` 允许 `deleted`。同文件的 `delete_user` 明确阻止删除自己。

**影响。** 两个入口对同一个软删除状态的限制不同。管理员可以通过更新让自己失去访问权限；若是最后一个管理员，且没有另外的恢复入口，也可能锁住管理权限。这是策略不一致，不是普通用户可以提权。

**待考察。** 决定自助资料能改哪些字段，管理员是否能自行降权、停用或删除，以及最后一个启用的管理员是否要有保护和恢复流程。

## 6. 会话历史会截断，没有下一页；跟踪顺序也不等同于时间顺序

**现状。** [会话查询参数 `ListQuery` 和 `TraceQuery`](../src/api/conversations.rs) 提供 `limit`，表达跟踪另有 `turn_id` 过滤。`list_conversations` 按更新时间倒序，最多 500 条；`get_messages` 和 `get_events` 按时间正序，最多 5000 条。`get_expression_traces` 先截取至多 5000 个源事件，[`expression_traces_from_events`](../src/expression/trace.rs) 再按 turn UUID 分组并排序。

**影响。** 达到上限后不能用 API 接着读取；较长会话的后续消息和事件可能一直读不到。跟踪的截断点可能落在一个 turn 中间，返回数组的顺序也不能当作时间线。

**待考察。** 明确各列表的读取方向和稳定排序键，为超长历史提供继续读取的游标。表达跟踪另需决定分页单位是完整 turn 还是源事件，以及如何标记不完整的 turn。

## 7. 软件检查脚本直接信任外部测试数据库 URL

**现状。** [`verify-software.sh`](../../../scripts/verify-software.sh) 仅在 `ALIA_TEST_DATABASE_URL` 为空时创建独立 PostgreSQL 容器；非空时直接把该 URL 交给所有测试，不核对主机、数据库身份或是否为可丢弃实例。[`server_runtime::Fixture`](../tests/server_runtime.rs) 和其他数据库 fixture 根据它创建并删除 UUID schema。[`migrations::run`](../src/modules/platform/migrations.rs) 即使在独立 schema 下也会在数据库的 `public` 安装 pgvector。Cargo 的 `--offline` 只限制依赖获取，不限制测试连接数据库或网络。

**影响。** 环境变量误指向开发或正式数据库时，测试仍会发出 DDL、写入并清理数据；UUID schema 不能阻止数据库级扩展变更。2026-11-11 检查使用新建的独立原生 PostgreSQL 集群，没有使用旧数据库；地址和数据目录见[运行记录](../../../clients/checks/2026-11-11-api-contract-live/README.md)。

**待考察。** 明确脚本是否应始终创建自有临时实例，以及确需使用外部测试实例时应如何验证其身份和可丢弃属性。处理前保留当前行为；不能仅凭变量名含 `TEST` 就判断连接安全。

## 8. 插件存储测试在连接的默认 schema 安装表

**现状。** [`postgres_plugin_storage_round_trips_records_and_policy`](../tests/plugin_storage.rs) 直接 `Database::connect(ALIA_TEST_DATABASE_URL)`；`apply_plugin_storage_migration` 在同一连接执行 `CREATE EXTENSION IF NOT EXISTS pgcrypto` 和插件存储迁移，没有像 [`delivery_support::Fixture`](../tests/delivery_support/mod.rs) 那样建立 UUID schema。记录使用随机插件名，并在成功路径按插件清理，但建表和扩展仍留在该数据库，异常中断也可能留下测试记录。

**影响。** 即使其他用例都隔离 schema，这个测试也会改变连接默认 schema；将整组测试交给已有数据库会扩大影响范围。本轮使用独立集群，不会因此改变旧数据库。

**待考察。** 考虑复用已有临时 schema 方式，并在失败路径保证池和 schema 清理；同时保留真实 PostgreSQL 行为和现有存储策略断言。这是后续测试隔离设计事项，本轮只留档，不调整测试或实现。

## 9. PostgreSQL 18 新增的非空约束仍保留迁移前的名称

**现状。** 项目 [`verify-software.sh`](../../../scripts/verify-software.sh) 使用 `pgvector/pgvector:pg17`。[`m20261019_000001_rename_body_delivery.sql`](../migrations/m20261019_000001_rename_body_delivery.sql) 显式重命名两张表及已知的主键、外键、唯一和检查约束，没有处理非空约束。[`motion_rename_preserves_historical_json_and_unknown_without_replay`](../tests/migrations.rs) 最后统计所有 `conname LIKE 'body_%'` 的约束并要求为 0。[PostgreSQL 18 版本说明](https://www.postgresql.org/docs/18/release-18.html)记录了列的 `NOT NULL` 声明开始进入 `pg_constraint` 的变化。

**影响。** 2026-11-11 使用原生 PostgreSQL 18.6 执行该检查时，表已经成功改名，历史 `unknown` 状态、dispatch ID、command / progress JSON 和事件内容的前置断言均通过，但最后的名称统计返回 17。[目录查询](../../../clients/checks/2026-11-11-api-contract-live/logs/15-pg18-constraint-evidence-20261111T083208794620Z.log)确认全部为 `contype=n` 的 `NOT NULL` 约束，名称仍以 `body_` 开头。这是主版本变化带来的目录命名问题，不能据此声称历史命令重放或数据丢失；该用例在失败点之后的断言当次没有执行。

**待考察。** 明确 PostgreSQL 18 的支持范围；若要支持，决定这些目录名称是否也要按业务词汇统一，并通过新的向前迁移处理已安装实例，保持已应用迁移不可改写。相应测试应同时检查历史数据、非空约束本身和命名策略，不能仅过滤 `contype=n` 来隐藏差异。本轮只记录，保留原实现和原断言；按项目当前指定的 PostgreSQL 17 另建独立集群完整重跑，该用例和其余用例均通过，见[最终运行记录](../../../clients/checks/2026-11-11-api-contract-live/README.md)。这不关闭 PostgreSQL 18 的命名兼容事项。

## 10. 正式入口没有统一的安装所有权与网络策略

**现状。** [`api/auth.rs`](../src/api/auth.rs) 公开注册，按用户数量选首管理员，已有事务表锁防止并发选出多个首管理员，但没有操作者所有权凭据。[`bootstrap/runtime.rs`](../src/bootstrap/runtime.rs) 对正式 HTTP 使用 permissive CORS，HTTP 与设备 gRPC 共用 host，进程内没有 TLS；host 是必填配置，示例为 `0.0.0.0`。仓库未发现登录/注册限流或相应代理规则。已有 loopback OOBE 的 Host/Origin 保护不等于正式入口具有同样保护。

**影响。** 可访问注册入口的人能抢先认领管理员，用户表为空时还会再次触发该规则。一个 host 设置会同时改变两类入口的监听范围。CORS 不是身份验证，不能因此断言攻击者能直接读到别人的 bearer；也不能从示例推断实际服务已暴露公网。WS query 中携带凭证可能被外围日志收集，本轮没有检查实际日志泄漏。

**设计建议，未实施。** 删除公开注册，改本地首管理员、独立持久安装状态和管理员邀请；同源 HTTPS、cookie 会话、严格 Origin/Host、明确代理信任、独立设备监听与认证预算一起实施。详细 health/Scalar 收到管理入口。开发数据库 compose 的网卡发布与固定开发凭据也须在部署模板中明确收口。

## 11. 身份业务与部分领域契约仍没有唯一拥有者

**现状。** auth/users handler 直接包含验证规则、SeaORM、事务和权限判断；[`auth/middleware.rs`](../src/auth/middleware.rs)、[`auth/user_identity.rs`](../src/auth/user_identity.rs)、[`modules/platform/identity.rs`](../src/modules/platform/identity.rs) 又分别处理当前账户和身份有效性。旧 `rules/`、`scheduler/`、`expression/` 仍承载业务职责，`providers/adapter.rs` 含自动化与工具契约。`architecture.md` 的 Remaining 部分还保留了已过时的 ModuleContext 和固定 provider 服务描述。

**影响。** 单个入口抽 service 容易留下 WS/channel 的另一套规则；只搬目录可能丢失当前原子事务、Execution 入口或 Memory 来源校验。providers/channels 作为真实适配层与 modules 并列本身不是问题，不能据此批量归罪于所有目录。

**设计建议，未实施。** Identity 完整纵向收口，Automation 合并规则与调度，工具契约归 Execution，expression 按状态与事务分配给 Companion/Interaction/Delivery/Memory。逐包删除旧路径与转发层，补边界规则并更新当前架构说明，历史 handoff 不改写。不能用 API 收到领域服务以外的数据库连接来绕过新边界。

## 12. Embedded 未绑定状态把未知请求者当作可授权操作者

**现状。** [`alia-embedded/grpc/auth.rs`](../../alia-embedded/src/grpc/auth.rs) 的 `require_auth_if_bound` 在 Unbound 直接成功，部分设置写入/音量与传感器入口复用它。[`binding/state.rs`](../../alia-embedded/src/binding/state.rs) 初次 bind 校验请求提供的公钥签名，随后在未绑定状态接受该服务器；没有本地配对许可证明。Embedded 默认监听 `0.0.0.0:50051`。已绑定后的设备签名、owner、scope 与 epoch 检查是另外的机制，不能因此说它完全没有鉴权。

**影响。** 自签名只说明请求者持有自己的私钥，不能证明它有权认领这台设备。未知网络请求者可能先绑定，或在绑定前调用放行的读写入口。把浏览器换成安全会话不会自动修复这条设备入口。

Server 的 [`channels/embedded/channel.rs`](../src/channels/embedded/channel.rs) 中 `require_confirmation` 只检查本地 discovery candidate，不是设备端的配对许可；实际 BindRequest 没有该字段，直接访问设备 RPC 不经过这项检查。当前解绑入口仍要求已绑定身份签名，不能说匿名可以解绑；但成功解绑回到 Unbound 后，上述首次认领和未绑定放行路径重新出现。

**设计建议，未实施。** 未认领默认拒绝控制与传感器内容读取；本地打开短时配对窗口，通过单次许可与预置信任/证书验证完成认领。解绑不自动重新开放配对；保留原有已绑定认证与安全停止语义。TLS/受保护首次信任一并设计，不能明文发送配对秘密或直接相信广播得到的公钥。本轮只读源码，没有连接、配对或操作任何设备。

## 13. 密码验证没有独立工作预算，配置参数未进入实现

**现状。** [`auth/password.rs`](../src/auth/password.rs) 为每次哈希/验证直接创建 spawn_blocking 工作并使用 `Argon2::default()`。`config.rs` 和示例定义了 memory/iterations/parallelism，但当前源码没有将它们传给 Argon2。注册只检查密码最小长度，认证请求没有合适的密码长度上限或独立计算并发限制。

**影响。** 配置看似能调节密码成本，实际没有作用；认证洪水可占用 CPU/内存。仅限制 HTTP JSON 大小不能控制同时运行的哈希数量；若请求取消时提前释放许可，后台工作仍会继续，表面的并发限制也可失效。

**设计建议，未实施。** Identity 密码服务使用经验证的实际参数，输入/失败预算先于昂贵工作，blocking 闭包持有有限许可直到真实结束。对错误账号和不存在账号保持相同响应策略；限流存储有容量和期限，拒绝无限队列。参数取值和资源预算在实施时用目标机器核对，不为这次设计启动密码压力测试。
