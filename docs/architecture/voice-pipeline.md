# Voice Pipeline

The only device voice path is continuous VoiceSession v2 with Playback v3 and
Motion v1. The former utterance pipeline, AudioStream / ServerAudioIngress RPCs,
local edge STT decision path and Expression RPC have been removed.

## Detector-driven capture

For conversational admission, clarification during playback, and receipt-only recovery after disconnect, see the [implementation and verification record](../operations/session-recovery-2026-11-18.md).
For the current turn policy and matched audio replay results, see the
[December voice interaction evaluation](../operations/voice-duplex-upgrade-2026-12-14.md).

1. Embedded continuously captures microphone frames. Wake word detection starts
   a session; local VAD supplies evidence without choosing server turn boundaries.
2. The device authenticates its connection, validates Ready and activates that
   exact boot/session/generation with its original capture owner.
3. A bounded local wake cue may start after Ready. Its worker does not block
   microphone capture or upload and cannot adopt a replacement session.
4. Server admission pins the configured active account and source privacy and
   relationship epochs. Streaming voice evidence feeds the server turn detector;
   Easy-Turn remains deployed on the server.
5. The authorized capture snapshot enters Interaction as an ordered audio part.
   A turn pins its model, input parts and original device output across tool calls.
   Effects retain their execution ledger and cancellation ownership.
6. Delivery reserves a canonical Response and exact media identities before
   sending output. Embedded playback requires the registered binding; actions
   require the typed Motion contract. CLI text uses its owned text writer.
7. Native progress records actual submission boundaries. Dispatch, model return
   and elapsed audio duration never prove physical presentation or human receipt.

## Native mixer and local cues

CPAL and ALSA share a two-source mixer with a default main voice gain of 1.0
and a short local cue at gain 0.2. Configured output volume is applied to each source before
native mixing and final peak limiting.
Each source retains its own identity, resampler, frame counters and cancellation.
There is no separate noop mixer module or optional legacy audio writer.

Embedded can opt in to [overlap reduction](../../packages/alia-embedded/docs/audio-and-voice.md#optional-overlap-reduction)
with `speech.duck_during_overlap`. The setting defaults to false. It requires
negotiated dialogue tasks and an ordinary registered response. Only that
voice lane can fade to half amplitude. Playback and its submission clock keep
running. No capture signal can grant permission to restart held output.

Both sources use the original scope's control gate. Pause closes output admission
and discards the cue's remaining tail; the main response retains its resumable
owner. Fence, capture loss, binding revocation and shutdown retire both sources.
A cue created before Response registration can provide settled native-owner
retirement evidence without being counted as Response progress.

Cue input is bounded to a regular PCM16 WAV file of at most 4 MiB and five seconds.
Admission, End and native submission observation share a seven-second deadline.
Late file completion or cancelled workers cannot start a cue in another scope.

The playback reference is the final mixed native PCM. This supplies the correct
reference location for future AEC; **mixing is not echo cancellation**. Hardware
latency, clock drift and real acoustic echo performance still require R02 work.

## Conversational turn boundaries

The negotiated [capture window](../../crates/alia-core/src/capture.rs) retains
up to one second of audio ahead of VAD onset. With at least 700 ms of measured
quiet, including any VAD hangover, it can send the first snapshot 200 ms after
the device speech flag clears. Uncertain boundaries retain the 700 ms fallback.
Only the model copy is trimmed, normally to 150 ms of lead and 300 ms of tail.
Audio arriving during inference stays available for a continuation or the next
word. A new speech revision invalidates the old observation.

The [turn policy](../../packages/alia-server/src/grpc/voice_session/intent.rs)
checks whole commands against current output, queued requests and explicit
waiting. For an uncertain continuation, an unfamiliar brief overlap or an
ambiguous repair, it can request one more view after 700 ms of additional
captured silence. Brief sounds get up to 300 ms of lead and 700 ms of tail on
review. Differing words on the same revision cannot authorize a replacement
or release a wait. A missing correction can produce a fixed clarification.

A detector snapshot and its leased PCM come from the same capture clock. The
[clip](../../packages/alia-server/src/modules/interaction/voice_input.rs)
uses mono PCM16LE at 16 kHz. Every interval is a half-open sample frame range
`[start,end)`. The matching `[model_start,model_end)` records its position in
the lossless WAV. For a model frame in this interval, add its offset from
`model_start` to `start` and divide by 16,000 for capture seconds. Preserve
the original source, boot, generation, detector revision and task revision.

A fresh incomplete detection at a pause can retain a bounded PCM lease before
the 30-second window advances. A combined clip holds at most eight intervals
and 60 seconds. Append removes only a byte-identical overlap on the same clock.
Uncertain splits, changed overlap or missing speech at overflow require a new
utterance. Corrections replace the old revision. The journal cannot restore
PCM on restart.

## Per-turn input and response

The default device request carries a single `NativePart::Audio`. Explicit
`device_audio_transcript` permission adds a validated text part after the audio.
Detector words otherwise stay out of the prompt and history. Independent
transcription has its own endpoint. The turn accounting view separates detector
requests, direct inputs, independent STT, synthesis and native replies.

The Gemini generateContent adapter accepts verified multimodal combinations
and asks for text. A deployment may explicitly select TTS for a voice channel.
The separate Live binding returns terminal native audio through
[`speech::accept_reply`](../../packages/alia-server/src/modules/interaction/speech.rs),
`delivery::native_audio` and `PlaybackStart.source`. A tool proposal discards
the candidate audio. The final response alone owns playback.

History stores authorized facts and available text, with unavailable audio
parts after release. A missing text side skips paired text cache and memory
capture. The device reports accepted, submitted and evidenced presented frames
separately. Only matching, completed audio deliveries for the entire original
response and device scope permit PostSpeech. A partial, unknown or cancelled
delivery cannot establish completion.

## Manual Gemini Live

The selectable port is Google Gemini Developer API v1beta
[`BidiGenerateContent`](https://aistudio.google.com/api-reference/live/bidi-generate-content)
over WebSocket at `/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent`.
The deployment selects a model ID and must declare the verified
`manual_av_image_text_audio` combination. The configured example ID alone
does not establish support. The local tests cover the [media contract](https://aistudio.google.com/docs/live-api/capabilities)
and synchronous [tools](https://aistudio.google.com/docs/live-api/tools).
Provider interoperability, audio recognition accuracy, physical presentation and
simultaneous listening and speaking remain unverified. The implementation supports
barge-in. It excludes speech translation mode, asynchronous functions, resumption
tokens, speculative tool execution and automatic speech boundaries.

| Direction and event | Accepted state and effect |
| --- | --- |
| Device → VoiceSession v2 `Open.live`, server → `Ready.live` | Authenticated channel, boot UUID, exclusive lease and software hold are required. Consent starts empty. Initiative mode is excluded. |
| Device → `LiveFrame` | Sequence starts at one. Repeats are ignored. A gap closes the session. A grant increments consent generation and retires outstanding work. Old generations and callbacks are discarded. |
| Device → Begin or Correct, server → TaskAdmitted | The voice actor alone reserves the attempt and advances the output epoch. Begin opens a fresh task. Correct preserves the task, deployment and cumulative accounting with a new revision. After effect admission, the original ledger is authoritative and a replacement cannot dispatch. |
| Adapter → setup, peer → setupComplete | System scope, model, blocking declarations and AUDIO response are fixed. Automatic activity detection is disabled. The adapter sends no media before acknowledgment. |
| Actor → realtimeInput.activityStart, audio, video, text, activityEnd | Ordered 16 kHz PCM, fresh camera JPEG, explicitly selected JPEG and an independent text message. Both image sources share the video field. Only one explicit End commits. Camera alone cannot commit. |
| Peer → serverContent | modelTurn.inlineData yields 24 kHz PCM increments. Model text, inputTranscription and outputTranscription are distinct events. Neither transcription authorizes commands, tool calls or text memory. |
| Peer → toolCall, host → toolResponse | Reassemble the complete WebSocket message, validate the whole functionCalls array, then pass through the existing catalog, policy, budget, approval and effect ledger. Return functionResponses by original ID and name. Reject duplicate IDs, invalid members, partialArgs and willContinue. Cancellation or lost call evidence closes the attempt. |
| Peer → turnComplete | Require an idle or absent interaction status, no pending tool and valid audio. generationComplete alone cannot release a draft. Recheck authority, freeze the response and submit converted 16 kHz PCM to the existing registered Delivery path. |
| Device → Candidate, Hold, Backchannel, Continue, Stop | A candidate can be cleared by fresh backchannel evidence. Explicit Hold requires fresh Continue for that hold sequence and the latest speech watermark. Delivery sends Playback.Control, observes the original command after a lost ACK and never estimates a resume position. Stop retires the output before cancellation. |
| Next Begin during a response | Fence old playback. On a compatible connection the new activity can send input immediately. Require interrupted and turnComplete for the old reply within 3 s before the new End. If continuity or truncation cannot be proved, discard the connection. |
| Disconnect or lease change | Close capture and output. Read original task, attempt and invocation receipts on reconnect. Unresolved effects stay unknown. Wait for a new local grant and input. No silent replay or batch fallback. |

The [session actor](../../packages/alia-server/src/grpc/voice_session/live.rs)
owns the device session, grant generation, turn and control sequence. The
[transport](../../packages/alia-server/src/realtime.rs) returns a socket only
to that owner. Reuse requires the same deployment generation, boot, identity,
persona, visible context, policy, grants and setup. A previous tool exchange
requires a fresh socket. Once the provider has finished, reuse also requires
proof that the entire reply was presented. Submitted samples alone leave
the audible prefix uncertain, so begin again on a clean socket.
An attempt pins its own execution plan. Deployment
changes apply on the next task. The credential reference and current authority
are checked again during the exchange. Playback evidence distinguishes offered,
received, submitted and hardware-confirmed presentation. Unknown stays unknown.

### Bounds and failure behavior

| Resource | Limit and action |
| --- | --- |
| Sessions | 16 VoiceSession streams per server and 32 provider connections per process. Device Ready 5 s, provider setup 10 s, idle device 60 s, attempt 120 s, next media or model event 30 s. |
| Device and server uplinks | Each holds up to 64 entries, 1 MiB total and 32,000 bytes of audio. Explicit controls have priority. Device control wait 500 ms. PCM expires at 2 s. A gap or drift over 100 ms terminates upload. The server accepts up to 100 ms per PCM frame, 60 s audio and 8 MiB of media per attempt. |
| Camera and selections | JPEG ≤512 KiB, each side ≤1280. One pending camera frame survives overload. Camera age limit 750 ms at the device, 1500 ms at the server. Shared provider field ≤1 frame/s. A selected image waits in order. Text ≤16 KiB per message. |
| Provider queues | One packet ≤1 MiB. Four writes and sixteen received packets including the active write and partially consumed reply. The reader can additionally hold one bounded packet for up to 2 s. Each write or queue admission has a 1 s limit. |
| Response before freeze, including pause | Up to 4096 events, 64 KiB text and 1,440,000 PCM bytes (30 s at 24 kHz). Drop superseded drafts. Deadline or overflow cancels. Never synthesize a native reply. |
| Tools and revisions | Up to 32 calls per wire batch, 16 KiB per argument object and 64 KiB per receipt, subject to stricter Host limits. Up to eight confirmed revisions. Each adds one initial request, sharing the existing tool depth and the overall 16 requests, 16 MiB and 120 s. Poll prior usage for at most 2 s before a revision. |

See [server configuration](../../packages/alia-server/docs/configuration.md#voice-input)
and [local controls](../../packages/alia-embedded/docs/audio-and-voice.md#manual-live-controls).
The standalone [wire peer](../../packages/alia-server/tests/realtime_live.rs)
and [dual gRPC tests](../../packages/alia-server/tests/duplex_playback/realtime.rs)
use synthetic inputs. Their diagnostic evidence consists of counts, event types,
sample offsets, durations, decisions and resource peaks.

### Reproducing Live failures locally

Run `unset ALIA_CONFIG_PATH ALIA_TEST_DATABASE_URL` and then
`bash scripts/verify-software.sh test` from the repository root. The script
requires a local `pgvector/pgvector:pg17` image, starts disposable storage
and checks both default and reduced builds. For the protocol suite alone,
use `cargo +1.96.0 test --locked --offline -p alia-server --test realtime_live --test realtime_capacity -- --nocapture`.
These two test binaries use loopback sockets only.

* To reproduce pressure, stall provider setup, interleave the camera and audio
  inputs with seed `0x414c4941`, then release setup. Expect only the newest
  permitted camera frame and all contiguous audio. The VoiceSession test
  holds playback while another connection on the same runtime stalls in both
  directions. It exercises the normal session controls.
* To saturate all three queues on **one** connection, run
  `cargo +1.96.0 test --locked --offline -p alia-server --test duplex_playback -- p4_04_single_socket_ --nocapture --test-threads=1`
  with an isolated test database. The [two pressure tests](../../packages/alia-server/tests/duplex_playback/realtime/saturation.rs)
  deliver a completed native reply from a single WebSocket over gRPC. They
  inject synthetic traffic at the adapter on that same socket while playback
  is blocked. Under the device lock, a joint snapshot must show 1,600 queued
  samples, 16 received packets and 4 pending writes. Hold followed by Continue
  or Stop must finish within 950 ms. Continue preserves every original sample
  in order. Stop rejects late submissions. Both paths release the queues
  and audio budget. In normal use, beginning a new activity during playback
  retires the previous output. This injection keeps that rule intact.
* For the device writer, repeat the 96 operations under seed `0xa1140406`.
  Expire the handoff deadline and verify that reconnecting cannot send an old
  frame. A closed writer must retain zero queued bytes.
* For lost acknowledgements, let the device apply Resume, drop its ACK, block
  the matching Observe reply, then replace the session and release the reply.
  The original submission must remain retired. A disconnected effect is
  looked up by original identity. Recovery performs zero dispatches.
* For a safe trace, retain only an event name, synthetic turn number, sample
  offset, counters, elapsed time and disposition. For example,
  `event=stop turn=1 submitted=480 presented=unknown late_delta=0`.
  On shutdown check zero queued media, no pending Delivery shutdown and zero
  tracked runtime tasks. The separate handshake test verifies that all
  provider slots are released.

## Pause, cancellation and errors

With `[policies.duplex] conversational = true` and an Embedded peer advertising
`dialogue_tasks`, an ordinary reply no longer discards microphone speech or pauses
on VAD alone. Explicit holds and proactive speech still use the original native
control path. Both binaries must support the negotiated extension; otherwise the
server uses `barge_in_enabled`. The switch is read at server start.

The session admits additions while the preceding answer is generating or playing.
It keeps up to eight pending entries plus one overflow notice. The voice journal
records admitted work within the owner, channel, privacy and relationship scope.
An admission alone does not create a reminder or confirm a tool result. On normal
completion the next task starts after the previous producer and media tail finish.
A correction with a single matching target retains the task ID, increments its
revision and fences the old output before admitting the replacement. It bypasses
answer cache reuse. If tool dispatch has started, it reports that it did not
repeat the action. An ambiguous correction asks for clarification rather than
changing either task. This first version recognizes explicit correction wording
and topic mentions; it is not unrestricted semantic intent recognition.

An unfinished correction can temporarily hold the old reply. One further bounded
evaluation is allowed after additional captured silence. An incomplete transcript
alone never dispatches a task. When Easy-Turn later confirms a combined transcript,
a correction and an addition can become separate tasks only when an earlier
detector snapshot supplies an unambiguous sample boundary.
In conversational mode a detector timeout gets one retry per speech revision;
repeated timeouts or exhausted capacity do not imply successful recognition.

An explicit wait requires authorized continuation captured after the hold. Within the
same session an unchanged, live reply keeps its original producer and native
owner. An explicit stop retires that output. A repair while waiting retires the
outdated output and queues the corrected revision until an explicit continuation.
The [voice wait migration](../../packages/alia-server/migrations/m20261214_000001_voice_wait.sql)
also keeps paused work from starting on reconnect. The new connection can
reconcile eligible receipts. It cannot revive a retired native owner or its audio.

Text and synthesized error notices pass through the same Delivery contracts.
A failed TTS or delivery attempt does not invoke an unscoped device sound RPC.
Interrupted output is not persisted as a completed assistant reply.

The former `end_continuous_dialogue` tool has been removed. Playback Fence closes
output, not the microphone session. Authenticated CaptureControl.Stop now closes
an explicitly system-triggered session by its device boot and local generation,
joining its workers and observing native retirement. Mapping a spoken tool to
that operation remains future work. Board initialization is independent of Start/Stop.

## Scope and evidence

Frontend integration, portable embedded adapters, device-side turn inference,
real AEC and physical actuator evidence remain deferred. Default Shadow policy
and the distinction between software evidence and physical outcomes are unchanged.

- [Protocol and evidence boundaries](../refactor/voice-protocol.md)
- [Embedded audio implementation](../../packages/alia-embedded/docs/audio-and-voice.md)
- [Server runtime](../../packages/alia-server/docs/runtime-systems.md)
- [Cleanup checklist](../refactor/checklists/cleanup-2026-10-06.md)
