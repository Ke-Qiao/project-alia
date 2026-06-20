# Text Chat And Sandbox TODO

Last reviewed: 2026-06-16.

This checklist tracks the product work for adding a Cursor/OpenClaw-style text
chat surface to Alia, followed by a controlled local sandbox. The guiding rule
is to reuse the existing Alia pipeline instead of creating a separate direct LLM
path, so text chat keeps memory, routing, tools, cache, and expression traces in
sync with voice and device channels.

## Phase 1: Backend Text Chat API

- [x] Add first-class conversation creation and update endpoints.
  - `POST /api/v1/conversations`
  - `PATCH /api/v1/conversations/{id}`
  - Default the frontend chat channel to `web`.
  - Keep ownership scoped to the authenticated user unless the caller is admin.

- [x] Add a message send endpoint.
  - `POST /api/v1/conversations/{id}/messages`
  - Validate that the conversation belongs to the authenticated user.
  - Set the target session active for the `web` channel before processing.
  - Reuse the existing text pipeline so the turn still goes through router,
    LLM, tools, memory, cache, and expression tracing.

- [x] Return enough response data for the first frontend pass.
  - Conversation id and title.
  - Assistant response text.
  - A flag for interrupted/empty responses.
  - Message IDs can be added in a later refinement if the persistence layer
    starts returning them directly.
  - Current implementation is synchronous REST; streaming remains in Phase 2.

## Phase 2: Streaming Chat Transport

- [x] Extend the stream event shape with conversation correlation.
  - Add `conversation_id` and `turn_id` or equivalent to stream chunks.
  - Keep `channel_id` and `user_id` for existing event filtering.

- [x] Add frontend WebSocket/SSE chat stream helpers.
  - Subscribe only to relevant chat stream events.
  - Reconnect and recover by refetching persisted messages.

- [x] Teach the send endpoint to support streaming mode.
  - Non-streaming remains the fallback for providers or routes that cannot
    stream.

## Phase 3: Frontend Chat Workspace

- [x] Add `/chat` to the authenticated app shell.
  - Main navigation entry.
  - Conversation list.
  - Message transcript.
  - Composer with send, stop, and retry controls.

- [x] Add runtime states.
  - Empty state.
  - Thinking state.
  - Streaming response state.
  - Error and reconnect states.

- [x] Keep localization complete.
  - Chinese, Japanese, and English labels.
  - Preserve technical identifiers and user-provided content as-is.

## Phase 4: Controlled Sandbox MVP

- [x] Add a sandbox service with a strict workspace boundary.
  - Create/list/read/write files under a configured workspace root.
  - Reject path traversal and absolute-path escape.
  - Enforce command timeout and output limits.

- [x] Add sandbox tools.
  - `sandbox_create`
  - `sandbox_list_files`
  - `sandbox_read_file`
  - `sandbox_write_file`
  - `sandbox_run_command`

- [x] Add confirmation gates.
  - [x] Require confirmation for file writes, command execution, and destructive
    operations.
  - [x] Store pending confirmation state so the user can approve and continue.

## Phase 5: Product Workspace

- [x] Add a collapsible side panel beside chat.
  - Files.
  - Command output.
  - Tool calls.
  - Agent trace.

- [x] Add sandbox status and audit history.
  - [x] Active workspace.
  - [x] Last command.
  - [x] Tool safety result.
  - [x] User approvals.

- [x] Add a sandbox command runner MVP.
  - Program, arguments, and working-directory inputs.
  - Manual command execution still goes through the server confirmation queue.
  - Approval refreshes workspace command history and sandbox state.

- [x] Add sandbox file preview.
  - File rows can open bounded text previews through `sandbox_read_file`.
  - Directories and non-files remain non-readable from the preview action.
  - Preview states are localized across Chinese, Japanese, and English.

- [x] Add sandbox file write requests.
  - Files tab can queue `sandbox_write_file` with path, content, and append mode.
  - File writes still require server-side approval before execution.
  - Approval refreshes workspace files and displays the write result.

## Deferred

- [ ] Full terminal/PTY experience.
- [ ] Multi-file diff application UI.
- [ ] Long-running background tasks.
- [ ] Remote container or VM-backed isolation.
