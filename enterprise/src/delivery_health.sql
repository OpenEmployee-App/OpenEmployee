-- Describe committed events visible to this statement, not holes between
-- allocated sequence numbers. A lower sequence can commit after a higher one.
WITH target AS (
    SELECT id, enabled, format, first_seq, credential_revision, rotated_at, last_attempt_at, last_attempt_seq,
           CASE WHEN last_result = 'sending' AND lease_until <= statement_timestamp()
                THEN 'unconfirmed' ELSE last_result END AS last_result
    FROM oe_audit_destinations
    WHERE id = $1
), summary AS (
    SELECT max(h.seq) FILTER (WHERE d.delivered_at IS NOT NULL) AS cursor,
           count(*) FILTER (WHERE d.delivered_at IS NOT NULL) AS delivered,
           count(*) FILTER (WHERE d.delivered_at IS NULL AND h.retired_at IS NULL) AS backlog,
           count(*) FILTER (WHERE d.delivered_at IS NULL AND h.retired_at IS NOT NULL) AS unavailable,
           min(h.seq) FILTER (WHERE d.delivered_at IS NULL AND h.retired_at IS NOT NULL) AS first_unavailable,
           count(*) FILTER (WHERE d.delivered_at IS NULL
                             AND d.next_at > statement_timestamp()) AS delayed,
           min(h.seq) FILTER (WHERE d.delivered_at IS NULL AND h.retired_at IS NULL) AS first_pending,
           min(h.seq) FILTER (WHERE d.delivered_at IS NULL) AS first_missing,
           min(h.at) FILTER (WHERE d.delivered_at IS NULL) AS oldest_pending_at,
           min(d.next_at) FILTER (WHERE d.delivered_at IS NULL
                                   AND d.next_at > statement_timestamp()) AS next_retry_at,
           max(d.delivered_at) AS last_accepted_at
    FROM target t JOIN oe_audit_evidence h ON h.seq >= t.first_seq
    LEFT JOIN oe_audit_deliveries d ON d.destination = t.id AND d.seq = h.seq
)
SELECT t.*, statement_timestamp() AS as_of, s.*,
       CASE WHEN s.first_missing IS NULL OR s.first_missing > s.cursor THEN s.cursor
            WHEN s.cursor IS NOT NULL THEN (
                SELECT max(d.seq) FROM oe_audit_deliveries d
                WHERE d.destination = t.id AND d.seq >= t.first_seq
                  AND d.seq < s.first_missing AND d.delivered_at IS NOT NULL
            ) END AS complete_through,
       CASE WHEN s.first_missing < s.cursor THEN (
                SELECT count(*) FROM oe_audit_evidence h
                WHERE h.seq >= s.first_missing AND h.seq < s.cursor
                  AND NOT EXISTS (
                      SELECT 1 FROM oe_audit_deliveries d
                      WHERE d.destination = t.id AND d.seq = h.seq
                        AND d.delivered_at IS NOT NULL
                  )
            ) ELSE 0 END AS gaps
FROM target t CROSS JOIN summary s
