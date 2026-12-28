-- Limit by the visible page before grouping its per-head metering receipts.
WITH page AS MATERIALIZED (
    SELECT *,coalesce(announced_head,head) AS shown_head,
           state='passed' AND checked_at<=clock_timestamp()-interval '5 minutes' AS stale,
           $3 AND reason IS DISTINCT FROM 'provider_refused' AS visible
    FROM github_pull_reviews WHERE watch_id=$1 AND ($2::integer IS NULL OR number<$2)
    ORDER BY number DESC LIMIT 51
)
SELECT jsonb_build_object(
    'number',number,'head',shown_head,
    'state',CASE WHEN NOT $3 THEN 'unavailable' WHEN stale THEN 'pending' ELSE state END,
    'reason',CASE WHEN NOT $3 THEN 'watch_inactive' WHEN stale THEN 'refresh_due' ELSE reason END,
    'checked_at',checked_at,'next_check_at',CASE WHEN $3 THEN next_check_at END,
    'evidence',CASE WHEN visible AND NOT stale THEN evidence END,
    'security',CASE WHEN visible AND NOT $5 THEN jsonb_build_object(
        'state','unavailable','head',shown_head,'checked_at',NULL,'reason','source_policy','report',NULL)
      WHEN visible THEN jsonb_build_object(
        'state',CASE WHEN security_head IS DISTINCT FROM shown_head THEN 'pending' ELSE security_state END,
        'head',security_head,'checked_at',security_checked_at,
        'reason',CASE WHEN security_head=shown_head AND security_state IN ('manual','unavailable')
            AND security_report->>'reason' IN ('input_incomplete','response_incomplete','source_policy','budget')
            THEN security_report->>'reason' END,
        'report',CASE WHEN security_head=shown_head AND security_state='complete' THEN security_report
            WHEN security_head=shown_head AND security_state='manual'
              AND jsonb_typeof(security_report->'summary')='string'
              AND octet_length(security_report->>'summary') BETWEEN 1 AND 1200
            THEN jsonb_build_object('summary',security_report->'summary') END) END,
    'usage',CASE WHEN $4 AND visible AND shown_head IS NOT NULL THEN (
        SELECT jsonb_build_object(
            'head',r.review_head,'reservations',count(*),'calls',count(c.id),
            'reserved_micros',sum(r.ceiling_micros)::text,'known_nanos',sum(c.cost_nanos)::text,
            'unpriced',count(c.id) FILTER (WHERE c.cost_nanos IS NULL),
            'estimates',count(c.id) FILTER (WHERE c.cost_source='estimate'))
        FROM processing_reservations r
        LEFT JOIN model_calls c ON c.processing_id=r.id AND c.purpose='security_review'
        WHERE r.purpose='security_review' AND r.review_watch_id=page.watch_id
          AND r.review_number=page.number AND r.review_head=page.shown_head
        GROUP BY r.review_head
    ) END)
FROM page ORDER BY number DESC;
