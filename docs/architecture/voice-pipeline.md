# Voice Pipeline

The only device voice path is continuous VoiceSession v2 with Playback v3 and
Motion v1. The former utterance pipeline, AudioStream / ServerAudioIngress RPCs,
local edge STT decision path and Expression RPC have been removed.

## Current flow

For conversational admission, clarification during playback, and receipt-only recovery after disconnect, see the [implementation and verification record](../operations/session-recovery-2026-11-18.md).

1. Embedded continuously captures microphone frames. Wake word detection starts
   a session; local VAD supplies evidence without choosing server turn boundaries.
2. The device authenticates its connection, validates Ready and activates that
   exact boot/session/generation with its original capture owner.
3. A bounded local wake cue may start after Ready. Its worker does not block
   microphone capture or upload and cannot adopt a replacement session.
4. Server admission pins the configured active account and source privacy and
   relationship epochs. Streaming voice evidence feeds the server turn detector;
   Easy-Turn remains deployed on the server.
5. A recognized turn uses the existing Context, Interaction and Execution
   contracts. Effects retain their execution ledger and cancellation ownership.
6. Delivery reserves a canonical Response and exact media identities before
   sending output. Embedded playback requires the registered binding; actions
   require the typed Motion contract. CLI text uses its owned text writer.
7. Native progress records actual submission boundaries. Dispatch, model return
   and elapsed audio duration never prove physical presentation or human receipt.

## Native mixer and local cues

CPAL and ALSA share a fixed two-source mixer: main voice at gain 1.0 and a short
local cue at gain 0.2. Configured output volume is applied to each source before
native mixing and final peak limiting.
Each source retains its own identity, resampler, frame counters and cancellation.
There is no separate noop mixer module or optional legacy audio writer.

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

## Pause, cancellation and errors

With `[policies.duplex] conversational = true` and an Embedded peer advertising
`dialogue_tasks`, an ordinary reply no longer discards microphone speech or pauses
on VAD alone. Explicit holds and proactive speech still use the original native
control path. Both binaries must support the negotiated extension; otherwise the
server uses `barge_in_enabled`. The switch is read at server start.

The session admits additions while the preceding answer is generating or playing.
It keeps up to eight pending entries plus one overflow notice. Accepted tasks are
journaled under the user, channel and source privacy and relationship epochs.
On reconnect the session recovers pending tasks and looks up already-dispatched
operations using the original request. On normal
completion the next task starts after the previous producer and media tail finish.
A correction with a single matching target retains the task ID, increments its
revision and fences the old output before admitting the replacement. It bypasses
answer cache reuse. If tool dispatch has started, it reports that it did not
repeat the action. An ambiguous correction asks for clarification rather than
changing either task. This first version recognizes explicit correction wording
and topic mentions; it is not unrestricted semantic intent recognition.

The server checks the opening audio during overlap. A recognized negative lead
can briefly hold the first outgoing audio packet. After a pause, a standalone
“不对” or “不对改成” still lacks a replacement value. That evidence keeps the
first packet blocked or requests a pause on the original playback owner. Further
silence does not renew the confirmed hold budget. Its expiry retires the old
output. A fresh endpoint with the replacement value revises the same task.
The answering model receives the full request with its amendments and uses the
latest conditions from the first spoken sentence.

If the speaker follows an unfinished correction with an explicit addition, the
session retains the original task and admits the addition. A previously paused
playback resumes on the same owner. When the window already contains a complete
correction and a separate addition, both inherit its original source time.
In conversational mode a detector timeout gets one retry per speech revision.

Temporary acoustic yielding and explicit waiting remain separate policies.
An explicit wait resumes only with authorized continuation evidence. Resume
keeps the original producer and native owner; it does not regenerate an answer.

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
