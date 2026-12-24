-- Repair Phase 3A Thought audit timestamps from the only durable proof of expression.
-- This DML is idempotent: repeated execution converges on the earliest completed receipt.

WITH earliest_completed_delivery AS (
    SELECT
        decision.user_id,
        decision.thought_id,
        MIN(delivery.completed_at) AS first_completed_at
    FROM initiative_deliveries AS delivery
    INNER JOIN initiative_decisions AS decision
        ON decision.user_id = delivery.user_id
        AND decision.source_event_seq = delivery.source_event_seq
        AND decision.decision_id = delivery.decision_id
    INNER JOIN cognitive_thoughts AS linked_thought
        ON linked_thought.user_id = decision.user_id
        AND linked_thought.thought_id = decision.thought_id
        AND linked_thought.source_event_seq = delivery.source_event_seq
        AND linked_thought.episode_id IS NOT DISTINCT FROM decision.episode_id
    WHERE delivery.status = 'completed'
        AND decision.thought_id IS NOT NULL
        AND decision.outcome = 'selected'
        AND decision.delivery_attempted = TRUE
        AND decision.delivery_status = 'web_chat_persisted'
    GROUP BY decision.user_id, decision.thought_id
)
UPDATE cognitive_thoughts AS thought
SET expressed_at = earliest.first_completed_at
FROM earliest_completed_delivery AS earliest
WHERE thought.user_id = earliest.user_id
    AND thought.thought_id = earliest.thought_id
    AND thought.expressed_at IS DISTINCT FROM earliest.first_completed_at;
