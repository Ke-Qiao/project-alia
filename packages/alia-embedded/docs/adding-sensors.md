# Adding Embedded Sensors

This document is the implementation standard for adding a physical or virtual
sensor to `alia-embedded`. It is intended for both human contributors and coding
agents.

Use it before changing code. The first phase produces an approved sensor
contract; the second phase implements that contract. Do not combine the two
phases when an unresolved decision could change an API, data model, hardware
behavior, dependency, or test plan.

## 1. Default Architecture

An ordinary embedded sensor follows the existing pull-based provider path:

```text
hardware worker -> cached device state -> SensorProvider
    -> embedded SensorRegistry -> EmbeddedSensor gRPC
    -> embedded channel -> server SensorRegistry
    -> sensor_read / scheduler / REST API / frontend
```

The embedded process owns hardware communication and the truth about whether a
device reading is usable. The server owns public namespacing, freshness policy,
time-series persistence, tools, automation, and frontend exposure.

For an ordinary sensor:

- do not add a new protobuf message or RPC;
- do not add a sensor-specific server registry;
- do not add a sensor-specific LLM tool;
- implement one `SensorProvider` per logical value;
- let one hardware module share cached state across those providers;
- register providers through `ModuleContext::sensors` during module `init`;
- keep acquisition bounded, cancellable, and independent from gRPC request
  handling.

The HMMD implementation in `src/module/hmmd_mmwave.rs` is the current built-in
reference.

## 2. Confirmation Gate

Before implementation, copy and complete this contract. Every field must either
contain a concrete decision or say `not applicable`. A coding agent must present
the completed contract to the user and wait for explicit approval before editing
production code.

```yaml
sensor:
  name: ""
  hardware_model: ""
  datasheet_or_protocol_reference: ""
  target_platform: "Raspberry Pi 5 | local development | both"

transport:
  kind: "UART | I2C | SPI | GPIO | USB | network | virtual"
  device_or_address: ""
  bus_parameters: ""
  operating_system_requirements: ""
  feature_flags: []

acquisition:
  model: "background cache | read on demand | push events"
  sample_interval_ms: null
  device_read_timeout_ms: null
  reconnect_delay_ms: null
  stale_after_ms: null
  startup_without_hardware: "degraded | fatal"

logical_sensors:
  - local_sensor_id: "family:measurement"
    display_name: ""
    value_type: "bool | int | float | string | json"
    unit: ""
    nullable: false
    value_semantics: ""
    quality_semantics: ""
    capabilities: ["read"]
    metadata: {}

commands: []
# Example command entry:
# - name: "calibrate"
#   args_schema: {}
#   result_schema: {}
#   safety_limits: ""
#   timeout_ms: 1000

configuration:
  section: ""
  enabled_by_default: false
  fields: {}
  requires_restart: true

consumers:
  llm_sensor_read: true
  scheduler_conditions: true
  event_driven_rules: false
  frontend_summary: true
  sensor_specific_ui: false

privacy_and_logging:
  contains_personal_data: false
  raw_values_may_be_logged: false
  retention_notes: "server default sensor retention"

acceptance:
  automated_cases: []
  hardware_cases: []
  supported_failure_cases: []
```

Do not infer electrical limits, register maps, frame formats, calibration
formulas, or safe command ranges from memory. Use the provided device protocol
or datasheet. If it is unavailable or ambiguous, stop and request it.

## 3. Decide Whether the Default Path Is Sufficient

| Requirement | Default action |
| --- | --- |
| Expose one or more current values | Add embedded providers only. |
| Continuously sample slow hardware but read it on demand | Run a cancellable worker and expose its cached state. |
| Use the value in `sensor_read` or scheduler conditions | No special server code; normal mirroring is sufficient. |
| Send every sample or edge immediately to the server | Stop and approve a push/event contract first. |
| Add batching or streaming | Stop and approve a protobuf change first. |
| Execute a sensor-local operation | Use `SensorProvider::invoke` if the operation is bounded and sensor-specific. |
| Add a general assistant capability | Review whether a normal tool or channel action is required. |
| Add a sensor-specific frontend workflow | Confirm the REST/frontend contract separately. |
| Store additional structured state | Confirm the owner and persistence format before adding a database or migration. |
| Add a crate or system package | Explain why existing dependencies are insufficient and obtain approval. |

`ServerAudioIngress.ReportSensorData` is a legacy push entrypoint, not the
default template for new sensors. Do not use it without explicitly defining
timestamp, quality, retry, deduplication, event, and backpressure semantics.

## 4. Naming and Data Contract

### Local sensor ids

- Use a stable, lowercase id in the form `<family>:<measurement>`, for example
  `bme280:temperature`.
- The id is local to one embedded node. Never include the server channel id.
- Do not derive ids from a mutable display name, serial path, network address,
  or localized label.
- Keep ids at or below 200 characters. Prefer ASCII letters, digits, `_`, `-`,
  and `:` even though the current registry validation is less restrictive.
- Treat an id as persistent once rules, schedules, or UI references may use it.
  Renaming is a compatibility change, not a refactor.

The server publishes the id as `{channel_id}:{local_sensor_id}` and records its
source as `component:{channel_id}`.

### Definitions

Each provider definition must include:

- a non-empty stable `sensor_id`;
- a concise `display_name`;
- a module-local `source`, such as `bme280`;
- a stable `value_type`: `bool`, `int`, `float`, `string`, or `json`;
- a stable unit, or an empty string when the value is unitless;
- capabilities that match implemented behavior;
- JSON metadata that helps explain provenance without exposing secrets.

Use one logical sensor per independently meaningful value. A combined `raw` JSON
provider may be added for diagnostics, but it does not replace typed providers
needed by tools and scheduler comparisons.

### Readings

- `value` must be valid JSON and match the declared `value_type`.
- Use JSON `null` only when the approved contract makes absence a valid value.
  Hardware failure or stale state must return an error instead.
- `quality` is finite and clamped to `0.0..=1.0`. Document what reductions mean;
  otherwise return `1.0` for a valid reading.
- `timestamp_us` must represent the time stated in the approved contract. The
  convenience `SensorReading::now` records provider read time, not acquisition
  time.
- Reject stale cached hardware state inside the provider. The server has a
  second freshness policy for values already mirrored to it; these checks serve
  different layers.

### Commands

- Do not advertise a command in `capabilities` unless `invoke` implements it.
- Validate command names and all arguments before touching hardware.
- Enforce documented ranges, timeouts, and safe defaults in code.
- Return structured JSON results and actionable errors.
- A read-only sensor should keep the default unsupported `invoke` behavior.

## 5. Hardware and Lifecycle Rules

- New hardware is disabled by default in `config/embedded.example.toml`.
- Never edit or commit the user's `config/embedded.toml`.
- Resolve configurable paths through the existing config path helpers.
- Do not block the Tokio runtime with serial, bus, camera, or vendor-library
  calls. Use an appropriate async API or a dedicated bounded worker thread.
- Every blocking read needs a timeout so shutdown can complete.
- Reconnect loops need a minimum delay and cancellation checks.
- `start` must be idempotent and must not create duplicate workers.
- `stop` must cancel and join owned workers without leaving hardware active.
- Missing hardware should normally produce `Degraded` health and unavailable
  readings, allowing the rest of the embedded node to run.
- Avoid `panic`, broad retry loops without delay, and unbounded buffers.
- Do not log secrets, personal sensor content, or raw frames at normal log
  levels. Diagnostic raw logging must be explicit and disabled by default.
- For GPIO outputs, heaters, motors, actuators, calibration commands, or shared
  buses, document electrical and operating limits and implement failsafes.

## 6. Implementation Procedure

Follow these steps in order after the contract is approved.

### Step 1: Inspect before editing

1. Read the workspace `AGENTS.md` and this document.
2. Run `git status --short` and preserve all existing changes.
3. Inspect `src/module/sensor.rs`, `src/module/hmmd_mmwave.rs`,
   `src/module/builder.rs`, `src/config/types.rs`, `src/config/mod.rs`, and
   `tests/sensors.rs`.
4. Check the shared bus or native library already used by the project before
   proposing a dependency.

### Step 2: Add configuration

1. Add a dedicated config structure in `src/config/types.rs` with serde defaults.
2. Add it to both `EmbeddedConfig` and `EmbeddedRuntimeSettings`.
3. Include it in `Default`, `apply_runtime_settings`, and `runtime_settings`.
4. Add path resolution and relativization only for actual filesystem paths.
5. Add an example section to `config/embedded.example.toml`, disabled by
   default, with safe values and wiring/protocol comments.
6. Add config-default tests for safety-sensitive values.

Configuration changes currently require an embedded restart. Do not claim live
reconfiguration unless the module has an explicit, tested rebuild mechanism.

### Step 3: Implement the hardware module

1. Create `src/module/<family>.rs`.
2. Keep protocol parsing separate from device I/O so it can be unit tested
   without hardware.
3. Define a shared state containing only the data needed by providers and
   health reporting.
4. Implement `ModuleLifecycle`:
   - `init`: derive the child cancellation token and register all providers;
   - `start`: open or spawn the hardware acquisition path;
   - `stop`: cancel and cleanly release resources;
   - `health_check`: distinguish healthy acquisition from degraded hardware.
5. Implement one provider per approved logical sensor.
6. Return contextual `Result` errors instead of panicking.

### Step 4: Wire the module

1. Export the module from `src/module/mod.rs`.
2. In `EmbeddedBuilder`, construct it only when its config is enabled.
3. Add it to `sensor_modules` so it receives init, start, health, and reverse
   shutdown handling.
4. Do not add a new gRPC service for a normal provider.

### Step 5: Document the sensor

Update `docs/sensors.md` with:

- supported hardware and protocol;
- wiring or connection requirements;
- configuration example;
- registered local ids, types, units, and semantics;
- stale/error behavior;
- supported commands and safety limits;
- platform or feature-flag requirements;
- manual hardware verification steps.

### Step 6: Add tests

At minimum, add deterministic tests for:

- valid protocol frames or device responses;
- malformed, partial, oversized, and concatenated input;
- all logical provider values and definitions;
- stale and not-yet-read behavior;
- quality clamping or quality calculation when customized;
- unknown sensors and unsupported commands;
- safe config defaults;
- reconnect/cancellation helpers when they contain meaningful logic.

Do not make normal automated tests depend on attached hardware, timing luck,
network access, or user configuration. Hardware integration tests must be
explicitly opt-in and document their prerequisites.

### Step 7: Verify the complete path

For every embedded sensor change, run:

```bash
pnpm run test:embedded
pnpm run lint:embedded
pnpm test
pnpm run fmt:check
pnpm run lint
```

Also run the following when applicable:

```bash
# Protobuf/gRPC contract changed
cargo build -p alia-proto

# Frontend code, frontend-visible API, or frontend config changed
pnpm --filter alia-frontend run typecheck
pnpm --filter alia-frontend run build:web

# OpenCV-backed sensor changed, on a machine with OpenCV installed
pnpm run test:embedded:vision
pnpm run lint:embedded:vision
```

Then perform the approved hardware cases on the target device. Record the exact
commands, result, platform, feature flags, and anything that could not be
verified.

## 7. Acceptance Checklist

### Contract and scope

- [ ] The confirmation contract is complete and approved.
- [ ] Pull, push, and event semantics are not conflated.
- [ ] No unapproved dependency, proto, API, database, or frontend change was
      introduced.
- [ ] Local ids, public ids, units, nullability, timestamps, and quality are
      documented.

### Runtime behavior

- [ ] The sensor is disabled by default.
- [ ] Missing hardware degrades safely without stopping unrelated modules.
- [ ] Reads and reconnects have timeouts and cancellation.
- [ ] Stale data becomes unavailable at the approved threshold.
- [ ] Duplicate starts do not create duplicate workers.
- [ ] Shutdown releases hardware and joins workers.
- [ ] Commands validate arguments and enforce safety limits.
- [ ] Normal logs contain no secrets, personal raw data, or noisy raw frames.

### Integration

- [ ] Embedded `ListSensors` exposes the expected definitions.
- [ ] Embedded `ReadSensor` returns the expected value or unavailable error.
- [ ] Server ids are namespaced by channel without double-prefixing.
- [ ] `sensor_read` can refresh the value through the registered source reader.
- [ ] Scheduler behavior matches the approved freshness policy.
- [ ] Disappearing definitions are marked offline rather than silently deleted.
- [ ] Any requested event-driven behavior is verified separately from pull
      reads.

### Delivery

- [ ] Targeted and repository-required checks passed.
- [ ] Manual hardware verification was completed or its blocker is explicit.
- [ ] The final diff contains no unrelated formatting or user configuration.
- [ ] The handoff lists changed files, commands, results, assumptions, risks,
      and the recommended next task.

## 8. Agent Operating Procedure

When an agent is asked to add a sensor, it must use this sequence:

1. Inspect the repository and current worktree without modifying files.
2. Fill the confirmation contract from user-provided facts and primary device
   documentation.
3. List unresolved decisions and proposed scope.
4. Wait for explicit approval of the contract.
5. Implement the smallest approved change while preserving user edits.
6. Run targeted tests followed by the repository-required checks.
7. Review the final diff against the approved contract.
8. Report verification evidence and remaining hardware assumptions.

The agent must stop and request approval if implementation reveals a need for:

- a production dependency or system package not already approved;
- a protobuf, public REST API, database schema, or frontend contract change;
- a destructive migration or data-format migration;
- new actuator behavior or wider hardware operating limits;
- storage or transmission of personal/raw sensor data beyond the contract;
- a different acquisition model from the approved one.

## 9. Copyable Agent Request

Use the following prompt to start a sensor task:

```text
请按照 packages/alia-embedded/docs/adding-sensors.md 为 Project Alia 新增嵌入端传感器。

第一阶段只做只读调研并填写文档中的 Confirmation Gate，不修改代码。请明确：
1. 物理硬件、协议和目标平台；
2. 每个逻辑传感器的稳定 ID、类型、单位和语义；
3. 采集、缓存、时间戳、quality、陈旧和错误策略；
4. 配置、生命周期、重连和停机策略；
5. 是否需要 command、push event、proto、服务端、数据库或前端改动；
6. 自动测试和真实硬件验收标准。

发现资料不足或需要扩大范围时不要猜测。先给我完整契约、预计修改文件和测试命令，等我确认后再实现。

传感器资料：
- 名称：
- 型号：
- 数据手册/协议：
- 接口与接线：
- 希望暴露的读数：
- 希望支持的命令：
- 其他要求：
```

After the user approves the completed contract, the follow-up instruction can
be simply:

```text
契约确认，按该范围实现。保护当前未提交改动，完成测试闭环，并按文档的 Delivery 清单交付。
```

