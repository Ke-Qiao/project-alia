# AGENTS.md

本文件适用于整个 `/Users/ke-qiao/Developer/project-alia` workspace。后续代理在本仓库工作时，必须优先遵守这里的约束；如果用户的最新明确指令与本文件冲突，先向用户确认后再执行。

## 项目概览

- Project Alia 是个人 AI 助手系统，分为中心服务端、嵌入式边缘节点和前端应用。
- Rust workspace 位于根目录 `Cargo.toml`，成员包括：
  - `packages/alia-server`：Rust / Axum 服务端，负责 API、WebSocket、AI pipeline、模块编排、Provider、Channel、调度、规则、插件和持久化。
  - `packages/alia-embedded`：Rust / Tonic 嵌入式边缘运行时，负责 Raspberry Pi 或本地开发节点的音频、唤醒词、gRPC、绑定、传感器、动作和插件服务。
  - `crates/proto`：共享 protobuf/gRPC 契约与生成代码入口。
  - `crates/transport`：服务端和嵌入端共用的传输与认证辅助代码。
- pnpm workspace 位于根目录 `package.json` 与 `pnpm-workspace.yaml`，当前包含：
  - `packages/alia-frontend`：Expo / React Native / TypeScript 前端，使用 Expo Router、Uniwind、React Native Reusables、SWR，并包含本地 Expo native module `modules/alia-discovery`。
- 主要文档入口：
  - `README.md`
  - `docs/README.md`
  - `docs/operations/local-development.md`
  - `packages/alia-server/docs/README.md`
  - `packages/alia-embedded/docs/README.md`

## 工作规则

- 用户确认里程碑的目标、范围和验收标准；里程碑内的具体技术决策、任务拆分、subagent 分工和修复实施由主代理负责，无需逐项重复确认。这是用户于 2026-09-06 明确确认的协作方式。
- 实现前明确接口、数据流、边界条件、测试命令和验收标准。超出已确认里程碑或改变产品行为合同的方案，先向用户确认。
- 技术决策必须同时考虑运行速度与 Alia 的表现：保护语音首响应、流式连续性与打断响应，避免后台工作阻塞交互；保持人格、表达内容与主动时机的既有合同。性能收益只在实际测量后声称，不能用降低表达质量换取未经确认的速度优化。
- 声纹识别由用户的独立项目负责，当前不安排 Alia 内的声纹实现、模型评测或占位集成，也不把它作为当前里程碑的前置依赖。保留已有相关代码与设计；用户提供外部成果后，再单独确认集成里程碑。这是用户于 2026-09-07 明确说明的范围边界。
- 保护用户现有改动。开始修改前查看 `git status --short`；不要还原、覆盖或格式化与当前任务无关的未提交改动。
- 搜索文件和文本优先使用 `rg` / `rg --files`；只有不可用时再换用其他工具。
- 手工编辑文件使用 `apply_patch`。不要用 shell 重定向、heredoc、临时脚本等方式写入仓库文件。
- 保持改动范围小。只修改完成任务必需的文件，不做无关重构、依赖升级或格式化 churn。
- 默认不要修改或提交本地配置、密钥、运行态和生成物，包括：
  - `config/*.toml`，但不包括 `config/*.example.toml`
  - `config/server.d/`
  - `config/models/`
  - `run/`
  - `target/`
  - `node_modules/`
  - `packages/alia-frontend/.expo/`
  - `packages/alia-frontend/dist/`
  - `packages/alia-frontend/android/`
  - `packages/alia-frontend/ios/`
  - `*.key`
- 如果需要运行会改写文件的命令，例如 formatter、codegen、prebuild、native build 或迁移生成，必须先确认这些改写属于当前任务。

## 子系统边界

### Server

- `alia-server` 使用 Axum、SeaORM、PostgreSQL、tokio、utoipa、rustyline。
- 启动配置由 `config/server.toml` 和按排序递归加载的 `config/server.d/**/*.toml` 合并而来。
- `config/server.toml` 主要负责服务端监听、数据库、认证、`[modules]` Provider 选择和 `[[channels]]` 拓扑；`config/server.d/` 主要负责 providers、policies、profiles、resources、plugins。
- API、模块生命周期、Provider、Channel、规则、调度、工具、技能、记忆、表达系统和迁移改动都可能影响运行时契约，必须同步补充或更新测试。
- 数据库结构变更应放在 `packages/alia-server/migrations/`，并考虑实体、API、前端类型和已有测试的联动影响。

### Embedded

- `alia-embedded` 使用 Tonic/gRPC、tokio、SQLite runtime state，并面向 Raspberry Pi 和本地开发两类环境。
- 硬件、BLE、音频、OpenCV、sherpa-onnx、ALSA、NetworkManager 等能力具有平台依赖；改动前确认目标平台和 feature flags。
- `config/embedded.toml` 是本地用户配置；运行态状态和资源通常落在 `run/` 或设备本地路径，不应作为普通代码改动提交。
- 直接响应、绑定、传感器、动作控制、插件服务和 gRPC 服务改动，需要同时考虑 server channel、proto 契约和前端可见状态。

### Frontend

- `alia-frontend` 使用 Expo Router、React Native、TypeScript strict mode、Uniwind、SWR 和本地 UI 组件。
- Web 构建必须能避开 native-only 依赖；mDNS/BLE discovery 必须通过 `lib/discovery` 和 `modules/alia-discovery` 这类适配层隔离。
- UI 改动应复用现有 `components/ui`、`components/app`、`components/settings` 等组件风格，不引入不必要的新设计体系。
- 前端 API 形状变化需要同步检查 `lib/api/types.ts`、`lib/api/hooks.ts`、session/discovery 相关代码以及 server API 返回结构。

### Proto

- `crates/proto/proto/*.proto` 是 server 与 embedded 的共享 gRPC 契约源头。
- proto 改动是 workspace 级改动，必须同时考虑：
  - `crates/proto/build.rs`
  - `crates/proto/src/lib.rs`
  - server gRPC/channel 调用方
  - embedded gRPC 服务实现
  - 相关文档和测试
- 修改 proto 后至少运行 `cargo build -p alia-proto`，并按影响范围运行完整检查。

## 测试闭环

每一次代码更新都需要完整跑一遍测试并完成闭环检查。交付前必须运行并报告以下结果：

```bash
pnpm test
pnpm run fmt:check
pnpm run lint
```

如果涉及前端代码、前端配置、前端依赖或前端可见 API，还必须运行：

```bash
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
```

如果涉及 protobuf/gRPC 契约，还必须运行：

```bash
cargo build -p alia-proto
```

如果某个检查因本地缺少系统依赖、平台硬件、外部服务或既有未提交改动失败，需要在最终回复中明确说明：

- 运行了什么命令
- 失败的具体原因或关键错误
- 是否与本次改动有关
- 建议用户如何复现或修复

## 常用命令

```bash
mise install
docker compose up -d
pnpm dev
pnpm dev:backend
pnpm frontend:web
pnpm test
pnpm run fmt:check
pnpm run lint
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web
cargo build -p alia-proto
```

## 交付说明

- 最终回复必须列出实际修改的文件、运行过的检查命令和结果。
- 如果只新增或修改文档，也仍然按本文件的完整测试闭环执行。
- 不要声称检查通过，除非命令已经实际运行并成功退出。
