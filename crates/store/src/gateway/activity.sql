-- Keep totals, page and cursor selection on the same read of the ledger.
WITH records AS (
    SELECT r.id, r.gateway_service AS service_id, r.gateway_alias AS alias, r.reserved_at,
           r.ceiling_micros, c.id AS call_id, coalesce(c.status,'reserved') AS status,
           c.input_tokens, c.output_tokens, c.cost_nanos, c.cost_source
    FROM processing_reservations r
    LEFT JOIN model_calls c ON c.processing_id=r.id AND c.purpose='gateway'
    WHERE r.purpose='gateway' AND r.day BETWEEN $1 AND $2
      AND ($3::uuid IS NULL OR r.gateway_service=$3)
      AND ($4::text IS NULL OR r.gateway_alias=$4)
      AND ($5::text IS NULL
           OR ($5='failed' AND c.status IN ('invalid','unavailable','rejected'))
           OR ($5='unpriced' AND c.status<>'pending' AND c.cost_nanos IS NULL)
           OR ($5='pending' AND c.status='pending')
           OR ($5='reserved' AND c.id IS NULL))
), grouped AS (
    SELECT service_id, CASE WHEN $3 IS NOT NULL THEN alias END AS alias,
           count(*) AS requests, count(call_id) AS dispatched,
           count(*) FILTER(WHERE status='pending') AS pending,
           count(*) FILTER(WHERE status IN ('invalid','unavailable','rejected')) AS failed,
           count(*) FILTER(WHERE status NOT IN ('reserved','pending') AND cost_nanos IS NULL) AS unpriced,
           count(cost_nanos) AS priced, count(input_tokens) AS metered,
           (sum(input_tokens)+sum(output_tokens))::text AS tokens,
           sum(cost_nanos) AS known, sum(cost_nanos) FILTER(WHERE cost_source='estimate')::text AS estimated_nanos,
           sum(ceiling_micros)::text AS reserved_micros
    FROM records GROUP BY GROUPING SETS ((),(service_id,CASE WHEN $3 IS NOT NULL THEN alias END))
), names AS (
    -- Distinguish names even when a namesake is outside the current page.
    SELECT id,label,revoked_at,expires_at,
        CASE WHEN count(*) OVER (PARTITION BY label)>1 THEN
            CASE WHEN count(*) OVER (PARTITION BY label,left(id::text,8))>1 THEN id::text
                 ELSE left(id::text,8) END END AS reference
    FROM gateway_services
), apps AS (
    SELECT g.*, s.label, s.reference, CASE WHEN s.revoked_at IS NOT NULL THEN 'revoked'
        WHEN s.expires_at<=statement_timestamp() THEN 'expired' ELSE 'active' END AS state,
        row_number() OVER (ORDER BY known DESC NULLS LAST, requests DESC, s.label, g.service_id, alias) AS rank
    FROM grouped g JOIN names s ON s.id=g.service_id
), page AS (
    SELECT * FROM apps
    WHERE $3 IS NOT NULL OR $6::uuid IS NULL OR rank>(SELECT rank FROM apps WHERE service_id=$6 AND $3 IS NULL)
    ORDER BY rank LIMIT CASE WHEN $3 IS NULL THEN 21 ELSE 32 END
), history AS (
    SELECT * FROM records WHERE $3 IS NOT NULL AND
        ($6 IS NULL OR (reserved_at,id)<(SELECT reserved_at,id FROM records WHERE id=$6))
    ORDER BY reserved_at DESC,id DESC LIMIT 21
)
SELECT jsonb_build_object(
    'total',(SELECT to_jsonb(g)-'known'-'service_id'-'alias'||jsonb_build_object('known_nanos',known::text)
        FROM grouped g WHERE service_id IS NULL),
    'groups',ARRAY(SELECT to_jsonb(p)-'known'-'rank'||jsonb_build_object('known_nanos',known::text)
        FROM page p ORDER BY rank),
    'recent',ARRAY(SELECT to_jsonb(h)-'cost_nanos'||jsonb_build_object('cost_nanos',cost_nanos::text)
        FROM history h ORDER BY reserved_at DESC,id DESC),
    'valid_cursor', $6 IS NULL OR CASE WHEN $3 IS NULL THEN EXISTS(SELECT 1 FROM apps WHERE service_id=$6)
                                      ELSE EXISTS(SELECT 1 FROM records WHERE id=$6) END)
