# Alia console with mock mode off

Before the change, Chrome showed an unavailable private draft form and an unavailable posture panel. The live service screen could list configured MCP connections but had no authorization action. The checks below used the Rust HTTP server and a disposable PostgreSQL database. The React build used `NEXT_PUBLIC_ALIA_MOCK=0`. The three features reuse the existing coss UI forms, status badges, frames and dialogs.

Chrome opened all three screens from the optimized production build and observed successful responses from their actual API endpoints. No page overflow or browser exceptions occurred. [Persona versions](production-persona.png) · [Connected calendar](production-service.png) · [No posture sensor on the phone](production-posture.png)

## Persona versions and publishing

Admins and maintainers can save a private draft, choose its audience, and publish an immutable version. Publication leaves each member’s selection in place. The browser verified a public first version, staff-only second version, and public third version at desktop and phone widths. An ordinary member kept version 1. Another author could not read the private draft. Losing the maintainer role removed access to the staff-only version. Duplicate and concurrent publish requests returned one version. A conflicting revision preserved the draft. [Figma publish confirmation](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=450-19291) · [Publishing routes](../../../packages/alia-server/src/api/personas/versions.rs) · [Version selection and chat prompt regression](../../../packages/alia-server/tests/migrations.rs)

The migration backfills existing personas as version 1. The runtime prompt test verified the selected content before and after a role change. A hosted model response and a change in synthesized voice were outside this test. The editor preserves an existing voice setting. [Migration](../../../packages/alia-server/migrations/m20261203_000001_persona_versions.sql) · [Persona workspace](../../web/lib/console/persona-workspace.ts)

## Device posture and Alia’s read capability

The device page, home page and the `device_posture_read` tool use the same Rust lookup. It selects an authorized channel and calls the paired embedded sensor service for `head_posture`. A missing sensor returns `sensor_missing` with a null sample. A caller can distinguish an absent sensor, a sensor with no sample, invalid data and a stale reading. [Figma device](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=332-9282) · [Sensor contract and units](../../../packages/alia-embedded/docs/sensors.md) · [Read capability](../../../packages/alia-server/src/channels/posture_tool.rs)

The physical Pi was offline. Locally, the real embedded binding and sensor services ran with a paired identity and an empty sensor registry. Both the console API and Alia’s tool returned a missing measurement. We separately supplied an explicitly synthetic measurement through the sensor provider to verify axis order, timestamp, freshness and stale handling. Chrome checked the 1440 px device page and 390 px home page. It retained the last sample as historical while offline and recovered on reconnect. An unrelated account received a failed tool receipt with no measurements. [Read and validation logic](../../../packages/alia-server/src/channels/posture.rs) · [Posture UI](../../web/components/console/measured-posture.tsx)

## External service reauthorization

The service owner follows the authorization link to the configured provider. Rust verifies the callback, exchanges the code using PKCE, saves the grant privately and discovers the service’s tools. Chrome checked declined consent, a rejected code, retry, successful authorization, and the pending badges on the desktop overview and mobile drawer. The separate local OAuth/MCP provider returned one usable tool, `list_events`. The grant and tool survived a full Rust server process restart. Another account could not inspect or replace the owner’s grant. Thirteen MCP tests passed. [Figma expired connection](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=431-11189) · [Figma connecting](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=444-14384) · [Operator configuration and callback](../../../config/server.example.d/plugins/mcp.toml) · [MCP tests](../../../packages/alia-server/src/tools/mcp/tests.rs)

The test provider ran on loopback. A production deployment needs its provider’s registered OAuth client, exact callback URL and a private credential directory. Static bearer integrations retain their configured credential flow. [Deployment notes](../../../docs/operations/mcp-tools.md)

## Remaining Figma gaps

| Design behavior | Current live console |
| --- | --- |
| Active harness identity, start time and detailed switch impact | The server exposes the next startup choice. Active identity, start time and the itemized impact shown in preview are unavailable. [Figma](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=432-11926) · [Live harness](../../web/components/views/live-harness-view.tsx) |
| Chat microphone status | Text chat is live. The composer directs users to speak to the device. The listening indicator shown with preview data does not establish a live microphone session. [Figma chat](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=332-8969) · [Composer](../../web/components/views/conversation-composer.tsx) |
| Device load meters and physical part occupancy | Mock screens show example temperature, memory, mic level and idle parts. Measured posture has its own live path. Physical stop remains unavailable from the action panel. [Figma](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=332-9282) · [Device](../../web/components/views/device-view.tsx) · [Stop control](../../web/components/console/action-panels.tsx) |
| Capability administration and recent use | Skill and built-in tool enabled switches and sample last-use summaries remain preview interactions. The console reads the live catalogs and service-specific connection state. [Figma skills](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=430-11014) · [Capabilities](../../web/components/views/capabilities-views.tsx) |
| Companion rehearsal and personal memory detail | Companion policy is live. Sample rehearsal histories, rerun, daily counters and earliest next trigger are preview data. Live memory settings control the instance. The full example memory history and per-member capture settings are shown in preview. [Figma companion](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=160-1627) · [Figma memory](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=222-3935) · [Settings](../../web/components/views/settings-views.tsx) · [Memory](../../web/components/views/memory-view.tsx) |

## Verification limits

The web unit suite, TypeScript, ESLint and the mock-off production build passed. The persona PostgreSQL upgrade and prompt test passed. The broader migrations suite passed eight of nine tests on PostgreSQL 18.6. The existing motion rename assertion found 17 automatically named `NOT NULL` constraints retaining their old prefix. That assertion covers different tables from the persona migration. [Migration suite](../../../packages/alia-server/tests/migrations.rs) · [Web scripts](../../web/package.json)

The recorded Pi address timed out and its hostname did not resolve. The owner confirmed it was offline. The physical board, physical sensor accuracy, motor movement, and a commercial OAuth provider were untested. [Pi responsibilities](../../../packages/alia-embedded/docs/architecture.md)
