-- Owner-scoped projections of existing facts. Never multiply model usage
-- by joining one model step to many effects, audio chunks or deliveries.
-- A committed history row and a presentation acknowledgement are distinct.
CREATE VIEW conversation_turn_accounting AS
WITH turns AS (
    SELECT s.id AS session_id, u.id AS owner_id, s.channel_id, e.turn_id,
           (e.payload->>'work_id')::uuid AS work_id,
           (e.payload->>'source_event_id')::uuid AS source_event_id,
           (e.payload->>'receipt_for')::uuid AS receipt_for,
           (e.payload->>'revision')::bigint AS revision,
           (e.payload->>'attempt')::bigint AS attempt,
           (e.payload->>'source_received_at')::timestamptz AS received_at,
           e.payload->>'model_generation' AS model_generation
    FROM conversation_events e
    JOIN chat_sessions s ON s.id=e.session_id
    JOIN users u ON u.id::text=s.creator_id AND u.id::text=e.payload->>'owner_id'
    WHERE e.event_type='turn_started' AND e.actor='pipeline' AND e.payload ? 'work_id'
),
traces AS (
    SELECT t.*, a.*,
           CASE WHEN a.local_answer AND a.observed_steps=0 THEN 0
                ELSE a.attempt_steps END AS expected_steps
    FROM turns t
    CROSS JOIN LATERAL (
        SELECT max((payload->>'expected_steps')::bigint) FILTER (WHERE event_type='model_attempt_finished') AS attempt_steps,
               max((payload->>'prior_steps')::bigint) FILTER (WHERE event_type='model_attempt_finished') AS prior_steps,
               bool_or(event_type='generation_finished' AND payload->>'route' IN ('cache','clarification','dialogue_notice')) AS local_answer,
               bool_or(event_type='generation_finished' AND payload->>'terminal'='silent') AS silent,
               max(created_at) FILTER (WHERE event_type='generation_finished') AS generated_at,
               count(*) FILTER (WHERE event_type='model_step') AS observed_steps,
               count(DISTINCT (payload->>'model_step')::bigint) FILTER (WHERE event_type='model_step') AS unique_steps,
               min((payload->>'model_step')::bigint) FILTER (WHERE event_type='model_step') AS first_step,
               max((payload->>'model_step')::bigint) FILTER (WHERE event_type='model_step') AS last_step,
               count(*) FILTER (WHERE event_type='tool_discovery') AS discovery_count,
               count(*) FILTER (WHERE event_type='tool_reused') AS reused_reads,
               count(*) FILTER (WHERE event_type='tool_wait') AS wait_count,
               count(*) FILTER (WHERE event_type='tool_result' AND (payload->>'read_only')::boolean) AS read_results,
               sum((payload->>'admitted')::bigint) FILTER (WHERE event_type='tool_batch') AS admitted,
               max((payload#>>'{input_facts,detector_calls}')::bigint) FILTER (WHERE event_type='speech_plan') AS detector_calls,
               max((payload->>'direct_audio_inputs')::bigint) FILTER (WHERE event_type='speech_plan') AS direct_audio_inputs,
               max((payload->>'independent_stt_calls')::bigint) FILTER (WHERE event_type='speech_plan') AS independent_stt_calls,
               count(*) FILTER (WHERE event_type='tts_call' AND actor='tts') AS tts_calls,
               count(*) FILTER (WHERE event_type='generation_finished' AND payload->>'terminal'='native_audio') AS native_audio_replies,
               count(*) FILTER (WHERE event_type='memory_capture') AS capture_records,
               max(jsonb_array_length(payload->'model_steps')) FILTER (WHERE event_type='memory_capture') AS capture_steps
        FROM conversation_events WHERE session_id=t.session_id AND turn_id=t.turn_id
    ) a
)
SELECT t.owner_id, t.session_id, t.channel_id, t.work_id, t.turn_id, t.source_event_id, t.receipt_for, t.revision, t.attempt,
       t.received_at, t.model_generation, t.expected_steps, t.observed_steps,
       steps.complete AS audit_complete,
       CASE WHEN steps.complete THEN t.expected_steps END AS model_requests,
       CASE WHEN steps.complete THEN steps.request_bytes END AS request_bytes,
       CASE WHEN steps.complete THEN steps.input_tokens END AS input_tokens,
       CASE WHEN steps.complete THEN steps.cached_input_tokens END AS cached_input_tokens,
       CASE WHEN steps.complete THEN steps.uncached_input_tokens END AS uncached_input_tokens,
       CASE WHEN steps.complete THEN steps.output_tokens END AS output_tokens,
       CASE WHEN steps.complete THEN steps.cost_usd END AS cost_usd,
       CASE WHEN steps.complete THEN steps.proposed END AS proposed_count,
       t.discovery_count, t.reused_reads, t.wait_count, t.read_results,
       coalesce(t.admitted,0)::bigint AS admitted_count,
       effects.*, t.capture_records, t.capture_steps,
       t.detector_calls,t.direct_audio_inputs,t.independent_stt_calls,t.tts_calls,t.native_audio_replies,
       r.response_id, r.status AS response_status, r.assistant_message_id,
       (r.status='committed' AND m.id IS NOT NULL) IS TRUE AS history_committed,
       d.*, t.generated_at, obs.first_output_at, obs.history_committed_at,
       extract(epoch FROM t.generated_at-t.received_at)*1000 AS generation_ms,
       extract(epoch FROM obs.first_output_at-t.received_at)*1000 AS first_output_ms,
       extract(epoch FROM obs.history_committed_at-t.received_at)*1000 AS history_ms,
       CASE WHEN t.silent IS TRUE THEN 'silent'
            WHEN r.status='interrupted' THEN 'interrupted'
            WHEN r.status='committed' AND m.id IS NOT NULL THEN 'committed'
            ELSE coalesce(r.status,'unknown') END AS disposition
FROM traces t
CROSS JOIN LATERAL (
    SELECT (t.expected_steps IS NOT NULL AND t.expected_steps=t.observed_steps
            AND count(*)=t.observed_steps AND t.unique_steps=t.observed_steps
            AND (t.observed_steps=0 OR
                 (t.first_step=t.prior_steps+1 AND t.last_step=t.prior_steps+t.expected_steps))) IS TRUE AS complete,
           coalesce(sum((payload->>'request_bytes')::bigint),0)::bigint AS request_bytes,
           CASE WHEN count(payload->>'input_tokens')=count(*) THEN coalesce(sum((payload->>'input_tokens')::bigint),0)::bigint END AS input_tokens,
           CASE WHEN count(payload->>'cached_input_tokens')=count(*) THEN coalesce(sum((payload->>'cached_input_tokens')::bigint),0)::bigint END AS cached_input_tokens,
           CASE WHEN count(payload->>'uncached_input_tokens')=count(*) THEN coalesce(sum((payload->>'uncached_input_tokens')::bigint),0)::bigint END AS uncached_input_tokens,
           CASE WHEN count(payload->>'output_tokens')=count(*) THEN coalesce(sum((payload->>'output_tokens')::bigint),0)::bigint END AS output_tokens,
           CASE WHEN count(payload->>'cost_usd')=count(*) THEN coalesce(sum((payload->>'cost_usd')::numeric),0)::float8 END AS cost_usd,
           CASE WHEN count(payload->>'proposed_tools')=count(*) THEN coalesce(sum((payload->>'proposed_tools')::bigint),0)::bigint END AS proposed
    FROM conversation_events
    WHERE session_id=t.session_id AND turn_id=t.turn_id AND event_type='model_step' AND actor='llm'
      AND payload->>'turn_id'=t.turn_id::text AND payload->>'work_id'=t.work_id::text
      AND payload->>'model_generation'=t.model_generation
      AND payload->>'attempt'=t.attempt::text AND payload->>'revision'=t.revision::text
) steps
CROSS JOIN LATERAL (
    SELECT count(*) AS effect_count, count(approved_at) AS approved_count,
           count(claim_id) AS dispatched_count, count(*) FILTER (WHERE status='succeeded') AS succeeded_count,
           count(*) FILTER (WHERE status='unknown') AS unknown_effects
    FROM execution_effects
    WHERE user_id=t.owner_id AND request_id=t.turn_id AND conversation_id=t.session_id AND channel_id=t.channel_id
) effects
LEFT JOIN delivery_responses r ON r.user_id=t.owner_id AND r.conversation_id=t.session_id
    AND r.request_id=t.turn_id AND r.channel_id=t.channel_id AND r.output_key='response'
LEFT JOIN chat_messages m ON m.id=r.assistant_message_id AND m.role='assistant'
    AND m.session_id=t.session_id
    AND ((NOT m.has_media AND m.content=r.final_content->>'text')
        OR (m.has_media AND m.parts=r.final_content->'parts'
            AND m.audio_facts=r.final_content->'audio' AND m.audio_facts->>'source'='native'
            AND m.content=coalesce(r.final_content->>'text','')))
CROSS JOIN LATERAL (
    SELECT count(*) AS delivery_count, count(*) FILTER (WHERE media_kind='audio' AND status='completed') AS playback_completions,
           CASE WHEN count(*) FILTER (WHERE media_kind='audio')=count(presented_frames) THEN sum(presented_frames)::bigint END AS presented_frames,
           CASE WHEN count(*) FILTER (WHERE media_kind='audio')=count(submitted_frames) THEN sum(submitted_frames)::bigint END AS submitted_frames,
           CASE WHEN count(*) FILTER (WHERE media_kind='text')=count(text_progress->>'written_utf8_bytes')
                THEN sum((text_progress->>'written_utf8_bytes')::bigint)::bigint END AS written_utf8_bytes
    FROM deliveries WHERE response_id=r.response_id
) d
CROSS JOIN LATERAL (
    SELECT min(created_at) FILTER (WHERE
                (kind='progress' AND (payload->>'accepted_source_frames')::bigint>0) OR
                (kind='text_progress' AND (payload->>'written_utf8_bytes')::bigint>0)) AS first_output_at,
           min(created_at) FILTER (WHERE kind='history_disposition' AND payload->>'status'='committed') AS history_committed_at
    FROM delivery_events WHERE response_id=r.response_id
) obs;


-- Reconcile attempts without billing retries of a completed HTTP intent.
-- Missing attempts or missing provider fields propagate as unknown.
CREATE VIEW conversation_work_accounting AS
WITH grouped AS (
    SELECT owner_id, session_id, work_id, count(*) AS attempts,
           count(DISTINCT source_event_id) AS source_events,
           count(*) FILTER (WHERE receipt_for IS NOT NULL) AS receipt_attempts,
           count(*) FILTER (WHERE receipt_for IS NULL)
               - count(DISTINCT (revision,source_event_id)) FILTER (WHERE receipt_for IS NULL) AS repeated_inputs,
           bool_and(audit_complete) AND min(attempt)=1 AND max(attempt)=count(*)
               AND count(DISTINCT attempt)=count(*) AS complete,
           sum(model_requests)::bigint AS requests,
           sum(request_bytes)::bigint AS bytes,
           CASE WHEN count(input_tokens)=count(*) THEN sum(input_tokens)::bigint END AS inputs,
           CASE WHEN count(cached_input_tokens)=count(*) THEN sum(cached_input_tokens)::bigint END AS cached,
           CASE WHEN count(uncached_input_tokens)=count(*) THEN sum(uncached_input_tokens)::bigint END AS uncached,
           CASE WHEN count(output_tokens)=count(*) THEN sum(output_tokens)::bigint END AS outputs,
           CASE WHEN count(cost_usd)=count(*) THEN sum(cost_usd) END AS cost,
           sum(dispatched_count)::bigint AS dispatched_count,
           sum(delivery_count)::bigint AS delivery_count,
           count(*) FILTER (WHERE history_committed) AS commits,
           min(received_at) AS received_at, min(first_output_at) AS first_output_at,
           max(history_committed_at) AS last_commit_at
    FROM conversation_turn_accounting
    GROUP BY owner_id, session_id, work_id
)
SELECT owner_id, session_id, work_id, attempts, source_events, complete AS audit_complete,
       receipt_attempts, CASE WHEN complete THEN repeated_inputs END AS no_event_reentries,
       CASE WHEN complete THEN requests END AS model_requests,
       CASE WHEN complete THEN bytes END AS request_bytes,
       CASE WHEN complete THEN inputs END AS input_tokens,
       CASE WHEN complete THEN cached END AS cached_input_tokens,
       CASE WHEN complete THEN uncached END AS uncached_input_tokens,
       CASE WHEN complete THEN outputs END AS output_tokens,
       CASE WHEN complete THEN cost END AS cost_usd,
       dispatched_count, delivery_count, commits,
       extract(epoch FROM first_output_at-received_at)*1000 AS first_output_ms,
       extract(epoch FROM last_commit_at-received_at)*1000 AS last_commit_ms
FROM grouped;
