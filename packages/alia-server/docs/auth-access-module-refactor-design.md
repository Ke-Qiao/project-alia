# 认证、访问边界与模块归属的干净重构方案

日期：2026-11-11。研究起点：`16fa5c147d90b61bd7703718c8f946d55715811e`。

状态：设计建议，尚未实施。本轮只读研究源码与公开安全资料，编写本文件和设计问题记录；没有启动服务、执行测试、访问真实配置或操作设备。此前 988 项测试通过只说明此前实现的检查结果，不是本方案已经完成。

## 1. 推荐的最终形态

采用 PostgreSQL 保存的可撤销会话，Web 只使用同源 HttpOnly Cookie。删除用户登录 JWT、refresh token、轮换接口、浏览器 token 存储和刷新锁。账户当前状态、会话状态和业务权限都由服务端判断。

删除公开注册和按用户数量选管理员的规则。第一个管理员由本地安装流程创建，后续用户通过管理员邀请加入。浏览器登录、服务器身份、设备首次配对是三个不同的信任问题，各自明确入口。

服务器保持模块化单体：Identity 统一身份与会话；Automation 拥有规则和调度；Execution 拥有工具授权与持久副作用；Companion/Interaction/Delivery 分别拥有认知状态、表达协调和输出。真实 provider、channel 和工具适配实现保留在边缘。

选择理由：当前每个请求本来就查询 PostgreSQL，家庭中枢又需要即时停用、撤销及动作授权；继续增加短 JWT、轮换链、宽限期和黑名单，成本高于直接承认会话有状态。现有 iOS/Android 只有应用壳，没有需要保留的用户登录协议。

| 方案 | 收益与代价 | 决定 |
| --- | --- | --- |
| 数据库存储随机会话 | 一套凭证和撤销状态；每次请求查库，可与业务事务共同裁定权限 | 推荐 |
| 短 JWT + refresh family + 重用检测 | 适合独立资源服务器验签；要即时退出仍需会话查询/撤销传播，还要处理轮换丢响应 | 当前不采用 |
| 长 JWT + 每次查用户 + 单条 refresh 吊销 | 已承担查库成本，但退出不撤销访问凭证 | 整体删除 |

不增加 OAuth 服务、BFF 会话副本、Redis、通用 Repository 框架或旧接口适配层。同源反向代理只转发流量，不维护第二套登录态。

## 2. 当前事实与需要纠正的表述

| 核查项 | 当前代码事实 |
| --- | --- |
| 24 小时 JWT | [`server.example.toml`](../../../config/server.example.toml) 的配置值是 24 小时 access、30 天 refresh，不是不可变的期限。用户请求在 [`auth/middleware.rs:27`](../src/auth/middleware.rs) 验签后继续查询当前用户。 |
| 刷新与退出 | [`api/auth.rs:325`](../src/api/auth.rs) 在事务里原子消费旧 refresh 并新建凭证，已有并发保护；缺少会话/轮换家族。`:388` 退出只吊销提交的那一条。 |
| 前端 | [`session.ts:8,33`](../../../clients/web/lib/auth/session.ts) 使用 localStorage，Web Locks 不可用时直接刷新；[`sign-out.ts:8`](../../../clients/web/lib/auth/sign-out.ts) 清本地后吞掉退出请求错误。 |
| WS | [`ws/handler.rs:17,30,42`](../src/ws/handler.rs) 使用 URL token，仅开放管理员诊断订阅，有 30 秒复查和消息/发送期限。复查不查询退出状态。没有握手 Origin 校验。正式 runtime 未发现 URI 访问日志层，不能声称已发生 token 泄漏；外围代理记录 URL 的风险真实存在。 |
| 首管理员 | [`api/auth.rs:248`](../src/api/auth.rs) 有数据库表锁，不能说并发会产生两个首管理员。问题是任意可达者都可先注册认领，且依据用户数量推断安装状态。 |
| CORS、绑定与 TLS | [`runtime.rs:65,230`](../src/bootstrap/runtime.rs) HTTP/gRPC 共用 host，HTTP 使用 permissive CORS，进程内未配置 TLS。host 在 Rust 配置中必填，示例为 `0.0.0.0`；本轮未查实际部署、防火墙或外围代理。 |
| 登录限流 | 登录、注册、刷新路径未发现限流；[`middleware.rs:75`](../src/auth/middleware.rs) 的透传函数和限流注释不是实现。Argon2 每次直接 spawn_blocking，没有独立工作上限。 |
| 密码配置 | [`config.rs:90`](../src/config.rs) 定义三个 Argon2 参数，实际 [`password.rs:11,28`](../src/auth/password.rs) 使用 `Argon2::default()`，这些参数没有传给实现。 |
| 动作鉴权 | [`execution/repository.rs:219,529`](../src/modules/execution/repository.rs) 已在 claim 事务复查用户并取得共享行锁；缺的是发起/批准动作的浏览器会话身份，不是完全没有下发鉴权。 |
| 设备身份 | Server 的 [`voice_auth.rs`](../src/grpc/voice_auth.rs) 有独立设备签名和活跃 owner 校验，不能删除所有名为 Bearer 的认证。Embedded 的 [`grpc/auth.rs:33`](../../alia-embedded/src/grpc/auth.rs) 在未绑定时放行若干控制/传感器操作；[`binding/state.rs:199`](../../alia-embedded/src/binding/state.rs) 初次 bind 信任请求自带公钥的签名，没有证明设备所有权。 |
| 分层 | auth/users handler 直接写业务事务；旧 `expression/` 混有多个领域职责。但 `providers/`、`channels/` 与 `modules/` 并列本身合理。现有架构说明 Remaining 部分还有与当前源码不符的历史描述。 |

## 3. 设计必须消除的具体反例

1. 刷新已提交但响应丢失：旧 refresh 失效，客户端不知道后继凭证，锁无法补救。
2. A 刷新后，B 用旧 refresh 退出：接口成功，但后继 refresh 和原 access 继续工作。
3. 攻击者先刷新，用户再提交旧凭证：用户得到 401，攻击者的后继凭证没有被吊销。
4. 网页已显示退出，仍连接的管理员 WS 继续收到全局事件；或者新的 WS 恰好在撤销广播与连接登记之间建立。
5. 手动动作先入队，网页退出后才被 worker claim；只在 HTTP 入口检查会话不能确定此时是否仍允许执行。
6. cookie 改造只检查已登录接口，漏掉登录、邀请兑换或 WS Origin，留下跨站入口。
7. 初始化/邀请同时提交，或提交时恰好过期、撤销；拆成多个事务会产生半账户或重复消费。
8. 最后一个管理员被停用，或用户表被清空；系统不能自动重新开放无授权的安装认领。
9. 限流只看 X-Forwarded-For，攻击者换头即可绕过；限流 map 无界又可被随机邮箱撑满。
10. 请求取消后 Argon2 仍在后台运行，但并发许可已经释放；取消请求便能突破工作上限。
11. 未绑定设备接受陌生服务器的自签名 bind；签名只证明对方有自己的私钥，不证明它拥有设备。
12. 目录调整后规则/调度直接执行工具，或把来源验证移出 Memory 的写事务；原有幂等和隐私授权随之失效。
13. 登录在旧密码上完成 Argon2 校验，改密事务先提交并撤销会话，登录随后才插入新会话；若不复核密码版本，旧密码仍能越过撤销。
14. 升级前已有尚未 claim 的手动动作，没有 session 身份；停进程不等于清除了持久队列，缺失身份不能被解释成自动化豁免。

## 4. 会话与浏览器协议

### 4.1 存储与授权

`sessions` 至少包含 `id, user_id, token_hash UNIQUE, created_at, last_activity_at, idle_expires_at, absolute_expires_at, revoked_at`。凭证使用 32 字节密码学随机数，数据库仅保存 SHA-256 hash；随机会话凭证不做密码用的 Argon2。密码继续使用 Argon2id，参数必须真实生效且有配置范围限制。

每个请求读取有效会话和用户当前状态/角色，返回领域 `Principal { user_id, session_id, role }`。会话不存在、吊销、到期为 401；权限不符为 403；数据库查询超时/不可用为 503，不能放行，也不能让前端误以为需要重新登录。暂不做正向鉴权缓存，避免引入撤销延迟。

首版建议所有用户统一闲置 30 分钟、绝对 12 小时；这两个值是项目建议，不是标准要求。期限由数据库时间裁定。WS ping、自动健康轮询和被动事件推送不续闲置期；续期更新必须带未撤销、未过期条件，不能复活会话，也不突破绝对期限。服务端可合并 last_activity 写入频率，但不能延迟撤销读取。

登录成功创建新会话，固定凭证在该会话有效期内使用，不做周期性 refresh。普通读取/续闲置期不发送新的 Set-Cookie。修改密码、账户停用/删除、权限变更吊销该用户会话；管理员变更不能绕过最后一个活跃管理员保护。高风险管理操作可直接要求本次密码确认，避免另造一套自动延期的长期管理凭证。

密码计算在数据库事务外执行；创建会话的事务随后锁定用户行，复核当前状态以及校验时读取的密码 hash/凭据版本仍一致，才允许插入会话。改密、停用和权限变更取得相冲突的用户行锁，在同一事务更新账户并撤销会话。已变化的旧凭据不能签发新会话。高风险命令的本次密码确认遵守同一规则，不接受早先校验结果越过新的账户变更；退出全部会话与并发登录也由用户行锁确定先后，之后重新验证密码发起的新登录属于新授权。

**局限明确保留**：随机会话仍是 bearer 凭证，被完整窃取后可被冒用到过期或撤销；没有 refresh 不等于获得盗用检测。HttpOnly 防止脚本直接读 cookie，但 XSS 仍可代用户请求。IP/UA 仅辅助审计，不作为强绑定或“已检测盗用”的证明。

### 4.2 同源、Cookie、CSRF 与日志

- 浏览器只访问一个 HTTPS origin。`/api/v1/*` 和 `/api/v1/ws` 由同一入口转发给 Rust；前端改相对 URL，删除公开的跨源 API base 配置。开发也提供支持 HTTP/WS 的同源入口，不保留 permissive CORS 退路。
- 使用 `__Host-alia_session`，属性 `Secure; HttpOnly; SameSite=Lax; Path=/`，不设置 Domain。浏览器只缓存用户和加载状态，不缓存 bearer、密码或会话秘密。
- JSON 状态变更接口统一要求固定自定义请求头、准确的 Origin 与配置 origin 匹配、正确 Content-Type；覆盖登录、邀请兑换、退出及已登录写接口。缺失、重复或 `null` Origin 的浏览器写请求拒绝；外部 origin 不能通过 credentials CORS 获准。GET/HEAD 不改变业务状态。
- 这是明确选择的同源 AJAX CSRF 防御方案，不能只靠 SameSite。如果以后支持表单/跨源浏览器访问，应重新设计 CSRF，不按个别路由临时豁免。设备 RPC 不属于浏览器 cookie 通道，不套用该规则。
- 所有认证响应和会话查询使用 `Cache-Control: no-store`。日志以路由模板、request ID、结果和非秘密主体标识记录；不输出密码、Cookie、Authorization、安装/邀请/配对秘密及完整 query。反向代理和应用都遵守。

相关依据：[OWASP Session Management][session]、[OWASP CSRF][csrf]、[NIST Session Management][nist]。这里借鉴安全机制，不宣称达到了某个 NIST 认证等级。

### 4.3 目标接口

以下均为目标协议；不保留旧协议并行运行。

| 入口 | 语义 |
| --- | --- |
| 本地 `setup` / `recover-admin` | 从受控终端读取密码，创建安装所有者或执行审计过的恢复，不通过 shell 参数/URL 传秘密。 |
| `POST /auth/login` | 验证密码，建立会话并 Set-Cookie；响应只有用户/期限元数据。 |
| `GET /auth/session` | 查询当前用户和期限，不返回凭证明文。 |
| `POST /auth/logout` | 撤销当前会话并清 cookie；无效/已撤销凭证也幂等成功。 |
| `POST /auth/logout-all` | 撤销该用户当前所有会话，清当前 cookie；明确排除设备服务器密钥和自动化授权。 |
| `POST /users/invitations` | 管理员生成仅限普通成员的一次性邀请。 |
| `POST /auth/accept-invitation` | 原子消费邀请、创建用户/identity link/会话；无邀请不能加入。 |
| `PATCH /users/me` | 只允许本人资料字段；角色/状态归明确的管理员命令。 |

邀请只需本地展示供人工交付，不增加邮件服务。邀请秘密提交在受保护的请求体，避免 URL query；到期、撤销、用途、邮箱约束和单次使用由服务端校验。无账户时不会重新开放邀请或注册。

退出成功必须是服务端撤销已提交。网络错误时界面可以隐藏私有内容，但显示“退出未完成，可重试”，不能把清 UI 说成服务端退出；HttpOnly cookie 本来就不能由前端脚本删除。已撤销 cookie 因响应丢失仍留在浏览器时，下次请求会被服务端拒绝，重复退出可以安全清除它。

多标签页共享 cookie，不需要刷新互斥。BroadcastChannel 只同步界面状态，不参与授权。晚到的 `/auth/session` 响应不能把 UI 从退出状态改回登录；登录的晚到 Set-Cookie 可能代表另一个新会话，必须按新登录处理，不能承诺一次 logout 能撤销未来新建的会话。浏览器恢复/回到前台重新向服务器确认状态。

### 4.4 WS 与动作撤销

WS 只从 cookie 获取身份，握手单独校验准确 Origin，保留管理员诊断权限、消息大小和发送期限。URL 不接受会话秘密，也不提供旧 query token 适配。

登记 `session_id → connections` 后再次检查有效性，防止握手与退出交错。退出提交后关闭关联连接；账户撤销关闭其全部连接。仍定时检查会话/账户/绝对期限，并在鉴权不可用时关闭。已写入网络缓冲区的帧无法撤回。[OWASP WebSocket][ws]

首版明确单服务实例，每个 installation 只允许一个活跃 runtime；启动取得安装级独占锁，失去该所有权即停止新请求/派发。这样本地连接索引可兑现本实例的退出语义。若以后做多实例，必须增加可靠的跨实例撤销与重查，不能把内存广播描述成全局立即生效。

手动动作保存发起会话；需要批准的动作也保存批准会话。在最终 claim 的数据库事务里复查这些会话，并与 logout 锁同一会话记录；与现有用户、来源、策略、幂等校验一起执行，固定锁顺序，避免撤销与派发互锁。

- logout 先提交：该会话尚未取得派发权的手动动作不能继续取得派发权。
- claim 先提交：动作已经获得执行授权。退出不能保证撤回已经发送的物理或外部动作；需要停止时走现有 cancellation/lease/receipt 协议，保持未知状态的真实含义。
- 已明确创建的计划任务拥有持久的自动化授权，设备请求使用设备身份，不因关闭网页而集体停止；它们继续复查当前 owner 和自己的权限。不能把 `session_id = None` 当成绕过检查的通行证，应显式区分来源类型。

## 5. 所有权、网络入口和资源预算

### 5.1 安装与恢复

安装状态独立持久化，不能从 `users.count()` 推断。推荐本地 CLI 创建首管理员，安装记录与管理员同事务提交并互斥，成功后正式业务入口才可使用。已有账户的数据库升级时明确标记已认领；若没有活跃管理员则进入本地恢复，不自动打开网络认领。恢复操作保留审计并撤销旧用户会话。

现有 loopback OOBE 的 Host/Origin 检查保留。如果保留浏览器填写安装配置，本地启动时还应生成一次性 capability，经受控终端或 0600 文件交付；不可放 URL、日志，也不能仅凭“同机请求”允许配置写入。正式服务不提供公开的首管理员注册。

邀请、账户状态变化、最后管理员保护由 Identity 统一执行；所有会改变管理员集合的命令按同一安装记录串行裁定。客户端不能指定邀请权限升级为 admin。

### 5.2 网络边界

配置拆开 HTTP 控制入口与设备 RPC 入口，不再复用一个 `host` 同时打开二者。首版 HTTP 默认 loopback，由同机 HTTPS 入口统一服务 Web/API/WS；实际网卡、域名和证书由安装时明确选择。设备 RPC 默认不开放 LAN，操作者显式启用所需设备接口后才监听；发现广播默认关闭。

浏览器入口配置唯一 `public_origin` 和允许的 Host；不从请求 Host/Forwarded 动态推导受信任 origin。删除全开放 CORS。只有受信任的本机/专用代理连接可提供转发信息，代理必须覆盖外来 XFF/Forwarded；直连忽略这些头，不把整个私网网段视为代理。详见 [RFC 7239 §8.1][forwarded]。

LAN/远程浏览器入口必须有 TLS；正式配置不能靠 `secure=false` 绕过 cookie。设备 gRPC 单独提供 TLS/设备信任，现有签名证明身份但不加密音频/控制链路。可用经本地授权预置的证书指纹或受信任 CA，不能把发现广播返回的证书直接认作受信任。首次配对也必须通过已认证的加密通道或本地预置密钥建立信任，不能在明文网络上发送配对秘密后称为安全。

所有安全配置未知字段/缺失值在启动时报错。开发数据库 compose 改成本机发布或仅内部网络，开发示例不能作为正式固定凭据；启动应拒绝已知占位秘密。匿名 health 只提供简短存活信息，详细诊断/模块错误和 Scalar 仅管理员或显式开发入口可见。

不将用户 cookie 施加到 Home Assistant 出站连接或设备认证；HA 保持独立服务凭据，调用仍经过 Execution 的权限裁定。

### 5.3 设备首次配对

建议状态为 `Unclaimed → PairingWindow → Bound`：未认领只提供最少状态，不接受远程设置写入、音量控制或传感器内容读取。设备本地命令/物理操作开启短时窗口，窗口凭据单次有效；正确的设备标识、预置信任/证书指纹和一次性授权共同确认目标服务器。

绑定事务/持久写入必须先成功，才能对外报告 Bound；失败不能留下“内存已绑定、磁盘未绑定”的假成功。已绑定后的 server key、签名 scope、owner、epoch、handoff 与输出撤销规则继续存在。解绑后返回 Unclaimed，不自动开启配对窗口；恢复/换主机必须由旧 owner 授权的 handoff 或新的本地授权完成。

这里是独立的设备信任工作包。本轮只记录代码事实与设计，未触发配对、传感器读取、音频采集或执行器动作。

### 5.4 限流与实际资源上限

当前缺少认证限流，必须补在密码工作之前；既限制猜密码，也限制资源消耗。建议初值如下，正式数值须按部署机器的 Argon2 内存/耗时预算核对，不把它们写成安全标准规定。

| 层级 | 建议初值/规则 |
| --- | --- |
| 账号失败预算 | 规范化 identity 每 15 分钟 10 次失败，短时退避，无永久远程锁号；不存在的账号同样处理。 |
| 来源与全局 | IP 每分钟 20 次、突发 5；实例每秒 10 次、突发 20；IPv6/可信代理来源规范化，不能只靠 IP 一层。 |
| 邀请兑换 | IP 每 15 分钟 10 次失败，全局每分钟 30 次；明显无效的邀请先于 Argon2 拒绝。 |
| 密码工作 | 首版最多 2 个在执行，无无限队列；许可由 blocking 工作实际持有到结束，取消 HTTP 请求不会提前释放。 |
| 输入 | 认证 JSON 8 KiB、密码 1 KiB 上限；保留长密码支持，不静默截断。 |
| WS | 每会话最多 4 个、实例最多 64 个；保留 16 KiB 上限，再加消息速率/idle 期限；设备连接预算独立。 |

账户失败状态持久化，来源/全局预算用有容量上限和 TTL 的本机结构，满时拒绝新 key 而不是无限增长或驱逐后放行。对不存在的用户做受限 dummy hash，统一错误响应；不要把具体存在性和精确剩余次数暴露给匿名请求。返回结构化 429 和 Retry-After。无须为单实例引入 Redis。[OWASP Authentication][authentication]

## 6. 模块归属与依赖规则

```text
src/
  api/、ws/、grpc/               请求解析、协议鉴权适配、DTO/OpenAPI/响应映射
  modules/
    platform/identity/           账户、会话、邀请、身份断言、权限规则
    platform/device_identity/    服务器密钥与设备身份契约，独立于用户会话
    automation/                 rules、scheduler、actions、conditions
    execution/                  工具契约、权限、幂等、effect、dispatch
    companion/                  affect、appraisal、regulation、relationship
    interaction/                会话用例、表达规划与协调
    memory/                     来源、隐私、context 及其事务参与者
    delivery/                   输出记录、控制、回执
  providers/、adapters/          真实模型/第三方实现
  channels/、tools/、plugins/    真实协议与工具执行适配，不拥有业务授权规则
  bootstrap/                    选择和组装具体实现、生命周期和退出所有权
```

Identity 首版可用 `service.rs / repository.rs / policy.rs / session.rs / password.rs / types.rs`，按实际规模合并文件，不为目录图制造空层。具体 PostgreSQL repository 负责原子用例，不提供让 handler 拼事务的通用 CRUD。领域错误不依赖当前带 Axum 的 `AppError`，在 HTTP/WS 边缘映射；不顺带重写全项目错误体系。

`AuthUser` extractor 只提取 cookie 并调用 Identity；WebSocket、用户管理、channel owner 和 identity assertion 共用同一账户规则。领域层不接收 HeaderMap、Axum Json、AppState 或全量 ModuleRegistry。

Execution 的 claim 需要身份检查参与同一个事务，不能调用另开事务的普通 Identity 查询后就认为检查有效。允许明确的身份事务参与方法和跨域 coordinator，保持既有锁/来源验证；API 不得拿数据库自行协调。

`providers/adapter.rs` 里的 Rule/Schedule/Action 移给 Automation，ToolContext/ToolResult/Registry 等契约移给 Execution，删除旧转发 export。Automation 继续通过 Execution 执行工具，不能直接调用具体工具跳过授权。

旧 `expression/` 按状态拆：认知归 Companion，规划协调归 Interaction，动作/音频投递归 Delivery 及已有设备执行边界，Wasm 实现归 plugin adapter。Memory 的来源/撤销验证留在事务中。实施该工作包前列出每张表的写入者和事务参与者；不通过先搬整个目录来假装消除了循环。

最终 HTTP adapter 不直接访问 ORM、entity 或事务；领域类型不引用 Axum/Tonic/SeaORM DTO；域不得反向依赖 bootstrap/AppState；外部适配器不拥有领域契约。`check-server-boundaries.py` 按完成的工作包新增禁用项并提供能被规则拒绝的反例；它通过不等于行为正确。现有 `architecture.md` 的过时 Remaining 描述在对应包同步重写，历史 handoff 保留。

## 7. 执行顺序、删除清单与完成条件

| 工作包 | 一次完成的纵向范围 | 必须成立的验收结论 |
| --- | --- | --- |
| A：身份与控制入口 | Identity、安装/邀请、会话、auth/users/WS、claim 会话约束、限流、同源/TLS/代理配置、Web、OpenAPI/SDK/mock/fixture 一起切换 | 无公开首管理员抢占；无 JWT/refresh 旧路径；退出与 claim/WS 竞争有确定结果；认证不可用为 503；同源/CSRF/输入与资源预算有效。 |
| B：设备信任 | 独立监听/TLS配置、未绑定访问收口、授权配对窗口、绑定持久化、原有签名/owner/handoff 调用方 | 陌生自签名不能认领；不认识的设备证书不受信任；窗口只能消费一次；未配对不读传感器或改设置。先用假 transport 和独立测试资源，实机另行授权。 |
| C：Automation 与工具归属 | rules/scheduler、工具核心契约、bootstrap、所有消费者/测试与边界规则 | 调度重试不重复外部副作用，始终经过 Execution，旧目录和 forwarding export 归零。 |
| D：表达与剩余 API 归属 | Companion/Interaction/Memory/Delivery 逐状态与事务拆分，其余 API 收回所属服务，架构说明同步 | 来源撤销与写入原子性、持久事实和 shutdown ownership 保持；无领域循环入口；API 不直接访问业务 ORM/entity/事务，读写均经所属服务。 |

A 的内部提交可以分开，但整包完成后才切换运行；不靠双认证路径维持中间状态可部署。B 与 A 都是开放家庭设备网络前必须完成的安全边界，不应因为换了 cookie 就宣布整体完成。

A 删除用户 JWT 实现、JWT/refresh 配置、旧 refresh 表和接口、TokenResponse、旧 bearer OpenAPI scheme、Web localStorage token 与 refresh/Web Locks 逻辑、公开 register 页面/API，以及仅服务这些机制的依赖。保留设备签名协议的 Bearer 与服务器密钥。所有生成客户端均由 OpenAPI 重新生成，不手改 generated。

切换时停止旧服务，执行新的向前数据库迁移，保留 users、identity links、密码 hash、会话历史、记忆、审计、设备绑定、effect/outbox、Response/Delivery、自动化任务及配置。旧用户登录态全部失效，不导入会话、不保留协议适配；用户重新登录建立新会话。已应用迁移不改写，不重置整库。旧 Web localStorage 键做一次删除处理，不再读取凭证；这是清理残留，不是兼容旧协议。

持久待执行工作需要单独切换，不能在完成 schema 迁移后直接恢复所有 worker：

- 旧 `proposed/approved` 等尚未 claim 的手动动作或依赖旧浏览器批准的动作，迁移为取消/授权失效，并在同一事务处理 outbox 与审计；保留原记录和原因。用户重新登录后重新提交或批准，不能为旧记录伪造 session，也不能把缺失 session 归类为自动化。
- 已 dispatched 或结果未知的动作保留事实，继续既有回执/核对/恢复协议；不能因为新会话缺失而重放、伪装成从未执行，或声称已经物理停止。
- 旧计划任务按真实的持久授权、当前 owner 和策略核对，来源无法证明的任务停用并记录原因。保留任务数据不等于默认继续运行。

迁移和 worker 恢复之间有明确完成标志；中途失败保持派发关闭。验收覆盖旧队列、迁移重启和重复执行，确保没有一条未授权动作在切换后取得派发权。

需要更新的调用范围包括 auth/users/WS、channel owner 与身份解析、tools/effects/Execution、bootstrap/AppState/config、所有相关授权 fixture、OpenAPI 安全声明和生成 SDK、Web provider/guard/登录/邀请/退出/mock、示例配置、部署入口及架构文档。原生应用没有现成认证实现，本轮不预先新增原生登录 API。

以后实现时围绕第 3 节反例收集完整日志：真实 HTTP + 独立 PostgreSQL、cookie/CSRF 的真实浏览器验证、并发撤销/邀请/claim、WS 关闭、代理头伪造、取消后 Argon2 槽位、日志凭证检查、设备协议假端点。保留初次失败与重跑；不操作业务库，不用真实设备来验证边界逻辑。

## 8. 当前交付与产品取舍

本设计建议明确采用：单实例模块化单体、服务端会话、同源 HTTPS、30 分钟闲置/12 小时绝对期限、当前/全部会话退出、退出阻止尚未 claim 的手动动作、本地首管理员、管理员邀请、设备本地授权配对。无需用户逐项决定实现细节。

实际部署时仍需要操作者选择可访问的域名/网卡、证书与设备配对方式；源码研究无法代替现场网络/设备确认。长期免登录、跨源 Web、多实例和公网直接部署不是这版的隐含目标。若产品确实要求其中之一，应在实施前显式调整方案，而不是加入兼容开关。

本轮未修改实现、运行测试或推送设计文档。新增发现同时记录在 [API 设计待考察事项](api-design-follow-ups.md)，旧问题没有因为写了方案而被标记为已修复。

## 参考资料

[session]: https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html
[csrf]: https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html
[ws]: https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html
[authentication]: https://cheatsheetseries.owasp.org/cheatsheets/Authentication_Cheat_Sheet.html
[nist]: https://pages.nist.gov/800-63-4/sp800-63b/session/
[forwarded]: https://www.rfc-editor.org/rfc/rfc7239.html#section-8.1

短 JWT 备选的 refresh 关联/重用检测依据为 [RFC 9700 §4.14](https://www.rfc-editor.org/rfc/rfc9700.html#section-4.14)。它是 OAuth 安全规范，不能推导出 Alia 必须引入 OAuth。轮换重用检测需要保留后继关联；宽限窗口不是天然正确答案，会削弱旧凭证重用检测。若还要求丢响应后重发同一后继结果，就需要额外的短期结果保存和幂等约束，本方案通过不签发 refresh 直接去掉这一复杂度。
