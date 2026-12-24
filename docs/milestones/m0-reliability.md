# M0：现有版本可靠性修复与质量基线

确认日期：2026-09-06。

用户确认里程碑与验收标准；主代理负责里程碑内的技术决策、subagent 分工、实现和整合。技术决策同时考虑运行速度与 Alia 的表现。本文件定义验收范围，不将历史测试记录当作当前版本通过证据；实际结果见对应交付记录。

## 目标与范围

在现有功能基础上修复初始化、音频传输与前端失败处理的可靠性问题，建立覆盖 Server、Embedded、Frontend 和共享协议的统一检查入口。已有未提交实现先复核和测试，缺口才修改，不重复重写。

| 工作包 | 负责范围 | 验收标准 |
| --- | --- | --- |
| Server | 首次配置写入、音频 ingress 与对应测试 | 请求不能选择任意写入目标；Unix 目录替换不能将配置写入重定向目录；有效初始化保留；音频帧、总量、时长、空闲等待与元数据有明确边界，异常流不进入 STT |
| Embedded / 协议 | 播放请求身份、上传、取消与两端契约测试 | 并发请求不串线；停止或取消不误报发送成功；取消外层任务同时释放其音频生产任务；旧端兼容边界明确 |
| Frontend | AI Runtime 设置提交、Voice 回执校验与行为测试 | 失败保留草稿；成功只清除已接受且未再次编辑的值；非法 Voice 回执不可信且不污染 Web 回执 |
| 整合 | 任务文件归属、代码复核、检查命令与验收证据 | 保留无关改动；完整报告各检查结果、平台限制和需要真机验证的内容 |

## 运行速度与表现约束

- 语音快路径不等待后台认知、工具或审计工作。可靠性修复不增加模型调用或为每块音频增加网络往返。
- 流式发送保持逐块处理，不因修复改成等待完整生成后再发送。用户打断不等待音频自然播放结束。
- 取消测试使用受控的待处理音频源，验证释放和错误传播；这些测试证明生命周期行为，不等于真实首响或打断延迟的测量。
- 不改变 persona、Prompt、模型选择、主动触发策略或冻结 utterance。Voice 继续复用 Web 的同一内容，失败不回滚 Web；无法确定是否已播放时不自动重播。
- 不通过缩短有效输入、降低音频质量、减少必要上下文或放宽可信校验来换取速度。若需改变这些产品取舍，另行提交里程碑确认。
- 本轮不设未经实测的毫秒级性能承诺。端到端首响、打断延迟、听感和人格自然度在固定设备与 Provider 的联合验收中记录。

## 验证入口

运行 `pnpm run check`，顺序执行以下检查；首个失败会使该入口失败：

```bash
pnpm test
pnpm run test:embedded
pnpm run test:frontend
pnpm run fmt:check
pnpm run lint
pnpm run lint:embedded
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
cargo build -p alia-proto
```

`pnpm test` 保留原 Server / Proto / Transport 测试范围；完整跨端验收使用 `pnpm run check`。Embedded 使用默认 features；可选 OpenCV、真实硬件和外部模型服务不属于这个自动入口。Rust 和 Expo 构建会生成各自的构建产物，这些产物不提交。

PostgreSQL 回归使用独立入口：

```bash
pnpm run test:postgres
```

执行前检查 `packages/alia-server/tests/support/postgres.rs` 的隔离数据库要求，使用可创建测试库的本地测试服务，不把运行中产品数据库用作测试库。数据库服务不可用时报告阻塞原因，不把被忽略的测试算作通过。

## 后续验收边界

M0 自动检查不能替代 [MVP-E1 真机验收](../mvp-e1-web-embedded-dual-channel-initiative-confirmation.md)。真实设备仅播放一次、内容一致、静音和故障表现，仍需在单一设备上保留证据；人格观感由用户验收。真实传感器接入、表达动作和新主动行为属于后续里程碑。
