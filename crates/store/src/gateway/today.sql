-- Same statement snapshot as the selected service or its request receipt.
-- Keep legacy totals stable. Coverage distinguishes zero from missing data.
SELECT jsonb_build_object(
    'today',jsonb_build_object(
        'requests', count(*),
        'reserved_micros', coalesce(sum(r.ceiling_micros),0),
        'reserved_tokens', coalesce(sum(greatest(r.gateway_tokens,c.input_tokens+c.output_tokens)),0),
        'input_tokens', coalesce(sum(c.input_tokens),0),
        'output_tokens', coalesce(sum(c.output_tokens),0),
        'known_nanos', coalesce(sum(c.cost_nanos),0),
        'unpriced', count(*) FILTER(WHERE c.cost_nanos IS NULL)),
    'today_coverage',jsonb_build_object(
        'day', (statement_timestamp() AT TIME ZONE 'UTC')::date,
        'dispatched',count(c.id),
        'pending',count(*) FILTER(WHERE c.status='pending'),
        'finished_unpriced',count(*) FILTER(WHERE c.status<>'pending' AND c.cost_nanos IS NULL),
        'metered',count(c.input_tokens),
        'tokens',(sum(c.input_tokens)+sum(c.output_tokens))::text,
        'known_nanos',sum(c.cost_nanos)::text))
FROM processing_reservations r
LEFT JOIN model_calls c ON c.processing_id=r.id AND c.purpose='gateway'
WHERE r.gateway_service=s.id AND r.purpose='gateway'
    AND r.day=(statement_timestamp() AT TIME ZONE 'UTC')::date
