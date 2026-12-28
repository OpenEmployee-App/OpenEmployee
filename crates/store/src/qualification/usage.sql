-- A budget decision and the start of a model call can fall in different
-- periods. Attribute each by its own timestamp. Never count one as the other.
WITH reservations AS (
    SELECT false AS study, r.id, r.reserved_at, r.ceiling_micros,
           c.started_at, c.finished_at, c.status, c.cost_source, c.cost_nanos,
           c.latency_ms, c.input_tokens, c.output_tokens
      FROM model_reservations r LEFT JOIN model_calls c ON c.reservation_id=r.id
     WHERE r.seat_id=$1 AND ((r.reserved_at >= $2 AND r.reserved_at < $3)
                         OR (c.started_at >= $2 AND c.started_at < $3))
    UNION ALL
    SELECT true, r.id, r.reserved_at, r.ceiling_micros,
           c.started_at, c.finished_at, c.status, c.cost_source, c.cost_nanos,
           c.latency_ms, c.input_tokens, c.output_tokens
      FROM processing_reservations r LEFT JOIN model_calls c ON c.processing_id=r.id
     WHERE r.seat_id=$1 AND r.purpose='study'
       AND ((r.reserved_at >= $2 AND r.reserved_at < $3)
         OR (c.started_at >= $2 AND c.started_at < $3))
), observed AS (
    SELECT *, reserved_at >= $2 AND reserved_at < $3 AS reserved,
           started_at >= $2 AND started_at < $3 AS called,
           started_at >= $2 AND started_at < $3 AND finished_at < $3 AS finished
    FROM reservations
)
SELECT kind.study,
       count(*) FILTER (WHERE reserved) AS reservations,
       count(*) FILTER (WHERE reserved AND called IS NOT TRUE) AS unused,
       coalesce(sum(ceiling_micros) FILTER (WHERE reserved),0)::bigint AS reserved_micros,
       count(*) FILTER (WHERE called) AS calls,
       count(*) FILTER (WHERE called AND finished IS NOT TRUE) AS pending,
       count(*) FILTER (WHERE finished AND status <> 'success') AS failed,
       count(*) FILTER (WHERE finished AND cost_source='free') AS free,
       count(*) FILTER (WHERE finished AND cost_nanos IS NULL) AS unpriced,
       count(*) FILTER (WHERE finished AND cost_source='reported') AS reported,
       count(*) FILTER (WHERE finished AND cost_source='estimate') AS estimated,
       coalesce(sum(cost_nanos) FILTER (WHERE finished AND cost_source='reported'),0)::text AS reported_nanos,
       coalesce(sum(cost_nanos) FILTER (WHERE finished AND cost_source='estimate'),0)::text AS estimated_nanos,
       count(*) FILTER (WHERE finished AND cost_nanos > ceiling_micros::numeric * 1000) AS over_ceiling,
       count(*) FILTER (WHERE finished AND latency_ms IS NOT NULL) AS timed,
       sum(latency_ms) FILTER (WHERE finished)::bigint AS latency_ms,
       count(*) FILTER (WHERE finished AND input_tokens IS NOT NULL) AS metered,
       sum(input_tokens) FILTER (WHERE finished)::bigint AS input_tokens,
       sum(output_tokens) FILTER (WHERE finished)::bigint AS output_tokens
FROM (VALUES (false),(true)) AS kind(study)
LEFT JOIN observed o ON o.study=kind.study
GROUP BY kind.study ORDER BY kind.study
