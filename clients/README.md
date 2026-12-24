# Clients

The web console lives in `clients/web`. The iOS and Android projects have separate native interfaces.

Root scripts in `package.json` forward to these projects. The server's Cargo
`default-run` remains `alia-server`; adding the OpenAPI exporter does not change
`pnpm server`, `pnpm dev:backend`, or `mise run dev-server`.

## Web — `clients/web`

| Tool | Version |
| --- | --- |
| Node | 24.15.0 (mise) |
| pnpm | 10.28.1 |
| Next.js | 16.4.5 |
| React | 19.3.1 |
| TypeScript | 6.0.3 |
| Tailwind CSS | 4.3.5 |
| ESLint | 10.14.0 |
| eslint-config-sukka | 9.2.1 |
| SWR | 2.6.0-beta.0 |
| tayori | 0.4.1 |
| @hey-api/openapi-ts | 0.99.0 |
| shadcn CLI | 4.23.0 |

`tayori@0.4.1` requires SWR `^2.6.0-beta.0`. The newest stable SWR is 2.5.1, so the web app uses the 2.6 beta. Tayori is the Hey API data layer on top of SWR, not a news library.

TypeScript is 6.0.3, not 7.0.2. `eslint-config-sukka@9.2.1` loads `typescript-eslint@8.72`, whose peer range stops before 6.1.0, so 7.0.2 cannot lint this project.

`@hey-api/client-fetch` is not installed. Since openapi-ts 0.73 the Fetch client is bundled; the plugin name is still `@hey-api/client-fetch`. The input path is `./openapi/openapi.json`. A path with one slash and no leading `./` is parsed as a Hey API registry id and generation stops before reading the file.

coss ui is a copy-in component set. The shell includes the neutral theme, base
styles, dark variant, animation utilities, `cn` helper, and Base UI/CVA/icon
dependencies. `components.json` uses the valid `base-nova` CLI style; coss
components are selected explicitly with `@coss/...`. The web console ships its fonts locally.

```bash
pnpm --dir clients/web install --frozen-lockfile
pnpm web:dev
pnpm web:lint
pnpm web:typecheck
pnpm web:build
pnpm web:openapi
```

Web development runs at `http://localhost:3100`. The server keeps HTTP port
3000 and its default gRPC port 3001, so either process can start first.
When a component is needed, use the pinned CLI, for example:

```bash
pnpm --dir clients/web ui:add @coss/button
```

`pnpm web:openapi` runs `cargo run -p alia-server --bin openapi`, which serializes `ApiDoc` and does not start the server, read config, or connect to a database. It writes `clients/web/openapi/openapi.json`, then Hey API writes `clients/web/lib/api/generated`. Commit both. Do not edit them by hand.

Copy `clients/web/.env.example` to `.env.local` only when you need a non-default API origin. An empty `NEXT_PUBLIC_ALIA_API_URL` still falls back to `http://127.0.0.1:3000`. The example file has no credentials.

ESLint uses `sukka({ ts, react, next })`. `@eslint-sukka/react` is installed separately because sukka loads it at runtime. `node: false` keeps `@types/node` from turning on the Node preset.

Import `useData`, `useDataImmutable`, `useInfinite`, `useMutation`, `usePreload`
and `useClient` from `@/lib/data`. They share the same `tayori()` instance as
the `DataFetchingProvider` mounted by the root layout. Pass a generated SDK
function to these hooks; for a direct SDK call, pass the client returned by
`useClient()` through the SDK's `client` option. Do not create another
`tayori()` instance to consume this provider.

### Pages

| Route | Purpose |
| --- | --- |
| `/login`, `/register` | Sign in or create an account. Signed-in visitors are sent to `/`. |
| `/`, `/devices/pi-5` | Overview, connection status, device details and sensor readings. |
| `/conversations`, `/conversations/[id]` | Start a web conversation, resume it, load older messages and inspect actions. |
| `/actions`, `/actions/[id]` | Review approvals, execution progress and recorded outcomes. Tool links use `?tab=history&tool=…`. Each page, filter and download covers up to 100 requests. Use “更早的动作” for earlier records. |
| `/memory` | Search, edit, export and delete the signed-in member’s memories. |
| `/persona`, `/persona/new` | Browse published versions and select one for your conversations. Admins and maintainers can edit private drafts and publish a new version for all members or staff. |
| `/capabilities` | Inspect tools, skills, service connections and graph wiring. Owners of configured OAuth services can renew consent on the provider’s site. |
| `/capabilities/graphs` | Edit the shared graph draft, compare it with active plans, publish a validated revision and replay your own turns. |
| `/settings` | Account, members, companion policy, memory rules and device settings. |
| `/account`, `/devices`, `/settings/device` | Existing entry points for account settings, device details and device settings. |

Console routes require a session. Signed-out visitors go to `/login`.
Navigation uses the coss sidebar on desktop. Phones have a drawer, four tabs and
back navigation on detail pages. Destinations live in `components/shell/nav.ts`.

The [Quiet Telemetry review](checks/2026-12-21-quiet-telemetry/README.md) includes
desktop and phone examples, verification results and a repeatable browser check.

### Graph workbench

Open **接线工作台** from the sidebar or **能力**. Members can replay
their own turns. Editing requires an administrator session on the
real server. Mock mode disables the workbench.
The server supplies the node library, port constraints, deployments, active
turn and Live plans, and four editable examples.

1. Start with the saved draft or use **打开图或新建** to choose the
   active graph, an example or a blank graph. Search the node library by
   label, identifier or data type. Select a node to inspect its ports and
   deployment. Leave all capability boxes unchecked to request no access.
2. Drag between ports or focus each port and press Enter. Escape cancels
   the pending wire. Select a cable or use the dropdown under the canvas
   to change either end. Drag the background to select a region. Hold Alt
   to pan. Shift-click adds or removes nodes. With a node focused, use
   the arrows to move it and Delete to remove it. Ctrl/Cmd+Z undoes an edit.
   Ctrl/Cmd+Shift+Z redoes it.
3. For the composite example, review the conversion and destination and
   confirm consent. Select its six internal nodes, or select the whole
   subgraph, then choose **换为原生**. Inspect the crossing wires and losses.
   Applying the change produces one undoable edit. Select the native model
   and choose **拆为复合** to preview the reverse change.
4. **保存草稿** allows incomplete wiring. **预览** first saves pending
   changes to the shared draft, then requests validation and a plan
   comparison without invoking the model. Select a diagnostic to locate
   its node. **发布** requires a fresh successful preview. A stale version
   opens a comparison with the server draft. You may keep the local edits
   or explicitly discard them. A failed request leaves edits in the current
   tab. Retry before navigating away.
5. To roll back, save any edits, choose a previous publication under
   **版本回退** and review its compatibility with today's deployment.
   Publishing a valid rollback creates a new version. New turns use the new
   plan. **运行时间线** reads the selected turn's recorded graph and
   evidence. Replay does not send a new message or repeat an action.

### Web messages

Only the owner of a Web conversation can upload a file or send a message. In
the composer, add files or text sections and move them into reading order. The
browser checks the full draft before uploading. Selecting **发送** submits one
turn, even with repeated attachments or adjacent text sections.

1. The browser uploads each file once to
   `POST /api/v1/conversations/{id}/media`. The request contains the original
   bytes, its actual `Content-Type` and a browser-supplied `Content-Length`.
   Supply the MIME header explicitly when using `uploadMedia`. A 201 response
   contains `media_id`, `mime_type` and `size` in bytes. The progress bar counts
   acknowledged files. Cancellation stops pending uploads.
2. Send a fresh UUID in `request_id` and 1–16 ordered `parts` to
   `POST /api/v1/conversations/{id}/messages`. A text part has fields `type`
   (`text`) and `text`. A file part has `type` (`media`), `media_id` and any
   supported selection. The server determines the media type. Attachments
   alone are valid. All-whitespace messages are rejected. Text preserves
   spacing and boundaries and allows 16,000 characters in total, counting a
   newline between text sections.
3. Only an unchanged retry reuses the request UUID and confirmed references.
   Each edit starts a new intent. The current tab saves draft text and file
   references in session storage. Unuploaded file contents stay in memory.
   Reselect a missing file after a reload. A completed request returns the
   same visible reply (200) or a silent result (204). On 409, check history
   before deciding whether to send a different request.
4. History preserves part order, selection bounds, availability and the
   distinction between original and derived content. Use `turn_id` to match
   messages to events. The owner can request the original via authenticated
   `GET /api/v1/conversations/{id}/media/{media_id}`. The viewer downloads PDFs
   for local viewing. Confirming withdrawal calls `DELETE` on the same path.
   Unavailable parts remain in position and cannot be previewed.

A file and the whole turn each have a 2,359,296-byte raw limit. The aggregate
encoded limit is 3 MiB, including per-file padding. The Web client never splits
an oversized turn or chunks a file. The server binds a reference to its owner,
conversation and deployment. It expires after 15 minutes. By default a file is
for owner preview and this turn's model input. The API accepts
`preview_only=true` to withhold model access or `history=true` to authorize
later context in this conversation. These options are mutually exclusive.
The composer sets both options to false. A reference grants no tool or
external delivery permission.

| Accepted input | Selection and limits |
| --- | --- |
| JPEG, PNG, WebP | Original file, up to 8,192 pixels per side and 16,777,216 pixels total. |
| MP4 with audio | One H.264 video track and one AAC or ALAC audio track (index 0), up to 60 s, 1920 × 1080 or portrait equivalent, 1,800 frames and 300 million decoded pixels. Cuts require aligned constant-rate tracks and boundaries on both frame and sample clocks. |
| PCM WAV, MP3 | Up to 60 s, 8–48 kHz and one or two channels. WAV supports sample intervals. MP3 is whole-file only. Speech and other sounds use the same native input. |
| PDF | Up to 64 pages, 4,096 points per side, depth 32 and 16 MiB expanded content. Select one-based inclusive `start_page` and `end_page`. Office, OpenDocument and sheet selection are unsupported on this binding. |

For MP4 and WAV use integer milliseconds from `start_ms` (inclusive) to
`end_ms` (exclusive). A missing boundary means the start or end of the file.
With both bounds empty the model receives the original. For a selection the
server builds the bounded file locally before model dispatch and rejects
unsupported selections. The server needs FFmpeg, FFprobe and Poppler
(`pdfinfo`, `pdftocairo`) in `/usr/bin`, `/usr/local/bin` or `/opt/homebrew/bin`.
Protocol checks also use `pdftotext`. See [native conversation input](../docs/operations/model-services.md#native-conversation-input)
for codecs, parser limits and deployment requirements.

The in-browser demo checks request shapes and budgets. Its file bytes are
memory-only. Reloading it makes old references unavailable. Container validation
and durable replay are covered by the isolated Rust API tests.

### Session

The server returns tokens in JSON and expects `Authorization: Bearer`, so the
session (`lib/auth/`) is kept in `localStorage` under `alia.session` and shared
by all tabs. Script running on the page can read it; do not render untrusted
HTML. The API client attaches the access token to operations that declare
bearer security in OpenAPI.

- A 401 on a bearer request triggers one refresh and one retry. Concurrent
  401s share that refresh, and tabs take turns through the Web Locks API,
  because the server revokes a refresh token when it is used.
- If the account, role or account status changes, the console reinitializes its
  private data cache. A delayed 401 cannot retry as a different user.
- Only a 401 from `/auth/refresh` ends the session ("登录已过期"). Network
  failures and 5xx leave it in place.
- A 401 from `/auth/login` means rejected credentials, with
  `reason: invalid_credentials`; disabled accounts receive the same response.
- Every thrown error is an `ApiError` (`lib/api-error.ts`) with the HTTP status,
  or status 0 when no response arrived. The server's error body
  `{ error: { code, reason?, message } }` is declared in OpenAPI. The client uses
  generated `ErrorCode` and `ErrorReason` types and still checks response shapes
  because a proxy or network failure may not return an Alia error.
- Registration reports a duplicate email as 409 `ALREADY_EXISTS` with
  `reason: email_already_registered`; the form uses this field, never message text.
- An account-verification outage returns 503 and keeps the local session.

Sign-out immediately clears the local session, then calls the generated
`logout` operation through the app's injected client with the captured refresh
token. Failed requests are ignored without retries or blocking navigation.
A late refresh response cannot restore the local session. The endpoint revokes
only the supplied refresh token: a concurrent refresh may already have issued
another token, and sign-out does not revoke that whole token family or existing
access tokens. Changing that server authentication behavior is separate work.

### Mock mode

`NEXT_PUBLIC_ALIA_MOCK=1` (in `clients/web/.env.local`) swaps the client's
`fetch` for an in-browser stand-in for alia-server (`lib/mock/host.ts`) seeded
from `lib/mock/dataset.ts`. It implements only the routes the pages call and
copies their status codes and messages. Anything else answers 404. The “模拟数据”
badge (“模拟” on small screens) identifies mock mode. Mock API records and preview preferences persist in
the browser under `alia.mock.state` and `alia.preview.state`. Set
`NEXT_PUBLIC_ALIA_MOCK=0` and restart the dev server (or rebuild for production)
to use the configured Alia API.

For a local demo, run `NEXT_PUBLIC_ALIA_MOCK=1 pnpm web:dev`, open
[the sign-in page](http://127.0.0.1:3100/login) and select “用演示账号登录”.
As the demo administrator, open “模拟数据” and choose “重新演示审批” to start
the 38-second turn and 220-second light approval windows. Replay replaces only
those two requests. You can simulate a disconnected device, an expired request,
a missing receipt or a delayed result. The browser stores each example locally.
Use a separate browser profile for a demo if you also use the real API on the
same web origin.

When using the real API, the console distinguishes a worker claiming a request,
an acknowledgement from the device, and a final stop report. An unavailable
status check leaves the connection unconfirmed. “查询本次结果” only reads the
original request and its operation. “撤回指令” applies to an approved request
that has yet to be dispatched. A physical stop requires a separate request.

| Account | Password | Notes |
| --- | --- | --- |
| `admin@alia.test` | `alia-mock-admin` | admin |
| `member@alia.test` | `alia-mock-member` | user |
| `disabled@alia.test` | `alia-mock-disabled` | disabled; sign-in is rejected |

In the browser console, `aliaMock.expireAccessTokens()` exercises silent
refresh, `aliaMock.revokeSessions()` the expired-session path,
`aliaMock.setOffline(true)` the unreachable-server states, and
`aliaMock.reset()` restores the seed data. Mock mode proves page behavior, not
integration with the real server.

### Checks

```bash
pnpm web:test
```

runs `node --test` over `lib/**/*.test.mjs` (Node 24 strips TypeScript types).
The tests exercise session and refresh races, approval and receipt evidence,
chat history, telemetry, permissions and the local demo host.

For a local browser check, run `node clients/web/checks/media.mjs` against the
mock Web build. Set `ALIA_P2_WEB` to its loopback port (default 3100) and
`PLAYWRIGHT_PACKAGE` to the local Playwright module if it is outside this
workspace. The check uses a fresh Chromium context, macOS offline speech
synthesis and FFmpeg. For the integrated run, build with
`NEXT_PUBLIC_ALIA_MOCK=0` and `NEXT_PUBLIC_ALIA_API_URL=http://127.0.0.1:3000`.
Start that build on loopback and set `ALIA_P2_WEB` when running the
[server media test](../packages/alia-server/tests/server_runtime/deployment/media.rs).
That test supplies an isolated API port and ephemeral user. It compares the
browser's six synthetic files with the eight-part model request after a
simulated lost response. The script blocks requests outside the local harness.

`components/ui/**` and `hooks/use-media-query.ts` are coss sources copied in
by `pnpm ui:add` and are excluded from ESLint, like the generated client. The
CLI also rewrites `lib/utils.ts` to `clsx` + `tailwind-merge` and adds both
dependencies; this project keeps the `cn` package, so restore `lib/utils.ts`,
`package.json` and `pnpm-lock.yaml` after adding a component. The coss sidebar
persists its collapsed state with the Cookie Store API.

## iOS — `clients/ios`

SwiftUI app. Both Debug and Release deployment targets are iOS 18.0. The
compiler and SDK remain Xcode 27.2 / iOS 27.2; lowering the minimum supported
OS does not require an older SDK. No third-party packages are used.

This machine's `xcode-select` points at Command Line Tools. The build command sets `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` (Xcode 27.2, iPhone SDK 27.2) and does not change that global selection. `CODE_SIGNING_ALLOWED=NO` avoids signing certificates. A successful `pnpm ios:build` is a Simulator SDK build, not a simulator or device launch.

```bash
pnpm ios:build
```

## Android — `clients/android`

| Tool | Version |
| --- | --- |
| AGP | 9.5.1 |
| Gradle | 9.6.0 |
| Kotlin | 2.4.21 |
| JDK | 21 |
| Compose BOM | 2026.09.00 |
| activity-compose | 1.13.0 |
| material3 | 1.5.0-rc01 |
| compileSdk / targetSdk | 37 (Android 17) |
| minSdk | 33 (Android 13) |

Android 13 (API 33) is the minimum supported OS. Compilation and target behavior
remain Android 17 (API 37). AGP 9.5 supports API 37 and uses Gradle 9.6.0 and
Build-Tools 36.0.0. AGP 9 compiles Kotlin itself, so the Kotlin Android plugin
is not applied. The resolved Kotlin and Compose compiler versions are both
2.4.21. This combination builds locally; Kotlin's published fully supported
AGP range for 2.4.21 ends at 9.3.1, so the newer AGP is outside that matrix.

Material 3 Expressive uses `androidx.compose.material3:material3:1.5.0-rc01`.
The RC supplies `MaterialExpressiveTheme`, which is absent from the stable
1.4.0 line. This library choice is for Expressive APIs; Android 17 itself does
not require a prerelease Material library.

`local.properties` is gitignored. Point `sdk.dir` at the Android SDK, or set `ANDROID_HOME`. `compileSdk = 37` uses the package `platforms;android-37.0`; `platforms;android-37` is not a real package id. This machine uses JDK 21 from Zulu, that platform, and Build-Tools 36.0.0.

```bash
# On macOS, select JDK 21 when it is not already the shell default:
export JAVA_HOME=$(/usr/libexec/java_home -v 21)
pnpm android:build
# API compatibility checks, including the Android 13 minimum:
clients/android/gradlew -p clients/android lintDebug
```

`assembleDebug` is a build. It does not install or launch an emulator or a device.

The app's resolved dependencies are tracked in `app/gradle.lockfile`. After an
intentional dependency upgrade, refresh and review the lockfile with:

```bash
clients/android/gradlew -p clients/android :app:dependencies --write-locks
```

Official setup references: [coss](https://coss.com/ui/docs/get-started),
[shadcn manual setup](https://ui.shadcn.com/docs/installation/manual),
[Tayori](https://tayori.skk.moe/),
[Xcode support](https://developer.apple.com/xcode/system-requirements),
[Android 13 / API 33](https://developer.android.com/about/versions/13/setup-sdk),
[AGP 9.5](https://developer.android.com/build/releases/agp-9-5-0-release-notes),
[Kotlin compatibility](https://kotlinlang.org/docs/gradle-configure-project.html).

## Checks

The [web console verification](checks/2026-12-03-web-console/README.md) covers the Figma layouts, browser route checks and real Rust API tests.

The [2026-11-11 repair checks](checks/2026-11-11-infra-fixes/README.md) verify
the four reported failures and the updated OS minimums. Web installation,
lint, types, generation, build, coss component import and port separation pass.
iOS builds with minimum OS 18.0; the Android APK has minSdk 33 / targetSdk 37.
Android lint reports zero errors and one existing missing-application-icon
warning. Its dependency-download workaround is recorded with the logs; no
project repository or TLS configuration was changed. Neither native app was
launched on a simulator or device.

### Original build records

The following original build logs remain in `clients/checks/` as historical
records for commit `70c180f` (before lowering the minimum OS versions). They
are not simulator launches, device launches, or deployments.

| Check | Result | Log |
| --- | --- | --- |
| OpenAPI export, server not started | Passed. Missing, extra and empty arguments exit 2. A missing parent directory is created. | `openapi-export.log`, `openapi-args.log` |
| Web ESLint | Passed after the PropsWithChildren and config-key fixes | `web-lint.log` |
| Web `tsc --noEmit` | Passed | `web-typecheck.log` |
| Web `next build` | Passed. `/` is a static page. The site is not deployed. | `web-build.log` |
| iOS Simulator SDK | Passed with Xcode 27.2. Built `MinimumOSVersion` is 27.0. Signing was off. The simulator was not launched. | `ios-build.log` |
| Android `assembleDebug` | The first run failed while downloading Maven artifacts (`android-build.log`, TLS handshake to `dl.google.com`). The retry passed and wrote `app-debug.apk`. Nothing was installed on an emulator or a device. | `android-build-2.log` |

The Android SDK used for that APK is `platforms;android-37.0` (`Platform.Version` 17, `AndroidVersion.ApiLevel` 37.0), Build-Tools 36.0.0, and Platform-Tools 37.0.1. AGP installed Platform-Tools during the build. `local.properties` is not committed.
