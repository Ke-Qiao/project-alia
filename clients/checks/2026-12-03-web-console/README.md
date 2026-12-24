# Alia web console verification

The [mock-off follow-up](live-integrations.md) supersedes the original preview-only findings for persona publishing, head posture and service authorization below.

## What was already working

Before editing, the React app had 26 page files and 33 copied-in coss UI primitives. Login, session refresh and the existing page shell were in place. All 16 frontend tests, TypeScript, ESLint and a Webpack production build passed. Chrome found a 38 px horizontal overflow on the 390 px memory screen. The two device URLs used in the design returned 404. The API could read a saved conversation but could not add a message to it. [Frontend setup](../../README.md) · [Figma design](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu)

## What works now

| Area | What was exercised |
| --- | --- |
| Saved chat | Logged in through Chrome with mock mode off, created a conversation (HTTP 201), sent text (HTTP 200) and reloaded. PostgreSQL returned exactly one user message and one assistant reply. Four Rust conversation tests covered access, retries, history limits and event filtering. The model reply was deterministic. [HTTP handlers](../../../packages/alia-server/src/api/conversations/write.rs) · [Rust tests](../../../packages/alia-server/tests/server_runtime/api_contract_conversations.rs) |
| Chat layout and history | With 5,101 mock messages, Chrome opened the latest 100 and loaded the preceding 100 without duplicates. The composer stayed visible at widths of 320, 390, 860 and 1440 px. Actions with ambiguous references stay in a separate group. [Chat UI](../../web/components/views/conversations-view.tsx) · [Linkcode composer reference](https://github.com/arcboxlabs/linkcode/blob/master/packages/presentation/ui/src/shell/composer.tsx) · [Linkcode timeline reference](https://github.com/arcboxlabs/linkcode/blob/master/packages/presentation/ui/src/chat/use-timeline-model.ts) |
| Memory and privacy | Chrome searched, edited, exported and deleted an isolated database record. Member writes to instance privacy settings returned HTTP 403. An admin update survived reload and was visible to the member. The fixture’s original settings were restored. In mock mode, the admin’s eight memories and the member’s personal pause stayed separate across logins. [Memory page](../../web/components/views/memory-view.tsx) · [Privacy API](../../../packages/alia-server/src/api/memories.rs) |
| Personas and capabilities | Real persona selection survived an independent read, and the original selection was restored. The fixture exposed 11 tools and zero configured MCP connections. In mock mode Chrome checked private drafts, publish scopes and retry. The live harness settings screen saved the next startup choice, read it back and restored the original choice. [Persona](../../web/components/views/persona-view.tsx) · [Live capabilities](../../web/components/views/live-capabilities-views.tsx) · [Harness](../../web/components/views/live-harness-view.tsx) |
| Actions and devices | In mock mode an approved request progressed to dispatched, timed out, and later received a confirmed result. Checking its status read the existing request. A disconnect marked telemetry as the last sample. Both Figma device URLs open. [Action state](../../web/lib/console/actions.ts) · [Device page](../../web/components/views/device-view.tsx) |
| Settings | A real two-editor conflict preserved one editor’s quiet switch and the other’s daily budget. Chrome registered a temporary sensor in the real registry, reloaded, cancelled removal, then confirmed removal. Unbinding was exercised in mock mode. [Settings](../../web/components/views/settings-views.tsx) |

## Design and browser evidence

The console reuses local coss components for the sidebar, dialogs, frame panels, inputs, switches, meters and navigation. Global CSS holds the theme tokens. The Alia mark, presence matrix and phone tab glyphs are Figma assets. Hanken Grotesk and JetBrains Mono are bundled locally. [Components](../../web/components/ui) · [Theme](../../web/app/globals.css) · [Assets](../../web/public/alia) · [Fonts and licenses](../../web/app/fonts)

| Browser capture | Design |
| --- | --- |
| [Desktop chat](desktop-chat.png) | [Figma desktop conversation](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=332-8969) |
| [Phone home, light](phone-home.png) and [dark](phone-home-dark.png) | [Figma light](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=338-3001) · [Figma dark](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=344-3284) |
| [Phone memory](phone-memory.png) | [Figma phone memory](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu?node-id=539-7024) |

## Checks and limits

- The production build passed. Chrome opened all 28 route patterns at 390, 768 and 1440 px with zero horizontal overflow, missing visible images or JavaScript exceptions. The sweep also checked signed-out redirects, login, registration and the phone theme switch. The four imported phone tab icons rendered at their native 22 px width.
- Run `pnpm web:test`, `pnpm web:typecheck`, `pnpm web:lint` and `pnpm web:build` at the repository root. The frontend suite now has 19 tests. The original Turbopack build hit a denied compiler socket in this environment. The web scripts use Next’s bundled Webpack. [Scripts](../../web/package.json)
- The four Rust conversation contract tests, five OpenAPI tests, the message ownership and atomicity test, and the persisted harness selection test passed. [Conversation tests](../../../packages/alia-server/tests/server_runtime/api_contract_conversations.rs) · [OpenAPI tests](../../../packages/alia-server/src/openapi.rs) · [Harness restart test](../../../packages/alia-server/tests/server_runtime/settings.rs)
- Regenerate the typed client with `pnpm web:openapi`. For real API mode, set `NEXT_PUBLIC_ALIA_MOCK=0` and the API origin before starting or building the web client. The real HTTP checks used a disposable Rust server and PostgreSQL database. [Web setup](../../README.md) · [API contract](../../web/openapi/openapi.json)
- Live web chat supports text in the signed-in owner’s web conversations. Device voice threads are read-only from the browser. The mic control directs the user to the device. [Composer](../../web/components/views/conversation-composer.tsx)
- During this first pass, persona history and publishing, device posture and external authorization used preview data. Those three flows now have [live implementations and verification](live-integrations.md). The harness API exposes the saved startup choice. Active engine reporting and a complete capability impact list remain open. [Live harness](../../web/components/views/live-harness-view.tsx)
- Physical hardware, external OAuth and a production model provider were outside these checks. Visual comparisons covered representative states. A pixel-by-pixel comparison of every Figma variant and a production deployment remain untested.
