-- Keep reservation, price and token evidence on the same statement snapshot.
-- Never export prompts, task references, provider IDs, names, URLs or rates.
, selected AS MATERIALIZED (
    SELECT id, day, profile_id, seat, attribution, purpose, status, is_failure,
           input_tokens, output_tokens, cached_tokens, reasoning_tokens,
           cost_nanos, cost_source, reserved_micros
      FROM calls
     ORDER BY day, id LIMIT 5001
)
SELECT jsonb_build_object(
    'totals', jsonb_build_object(
        'calls', count(*),
        'failed', count(*) FILTER (WHERE is_failure),
        'pending', count(*) FILTER (WHERE status='pending'),
        'finished_unpriced', count(*) FILTER (WHERE status<>'pending' AND cost_nanos IS NULL),
        'metered', count(input_tokens),
        'reported_calls', count(*) FILTER (WHERE cost_source='reported'),
        'estimated_calls', count(*) FILTER (WHERE cost_source='estimate'),
        'free_calls', count(*) FILTER (WHERE cost_source='free'),
        'reported_nanos', coalesce(sum(cost_nanos) FILTER (WHERE cost_source='reported'),0)::text,
        'estimated_nanos', coalesce(sum(cost_nanos) FILTER (WHERE cost_source='estimate'),0)::text,
        'reserved_micros', coalesce(sum(reserved_micros),0)::text,
        'pending_reserved_micros', coalesce(sum(reserved_micros) FILTER (WHERE status='pending'),0)::text,
        'unpriced_reserved_micros', coalesce(sum(reserved_micros) FILTER
            (WHERE status<>'pending' AND cost_nanos IS NULL),0)::text),
    'lines', coalesce(jsonb_agg(jsonb_build_object(
        'usage_id',id,'day',day,'profile_id',profile_id,'seat_id',seat,
        'attribution',attribution,'purpose',purpose,'status',status,
        'reserved_micros',reserved_micros::text,'cost_source',cost_source,'cost_nanos',cost_nanos::text,
        'input_tokens',input_tokens::text,'output_tokens',output_tokens::text,
        'cached_tokens',cached_tokens::text,'reasoning_tokens',reasoning_tokens::text
    ) ORDER BY day,id),'[]'::jsonb)
)
FROM selected
HAVING count(*) <= 5000
