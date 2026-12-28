, daily AS (
    SELECT $1::date+d.i AS day,
           count(id) AS calls,
           count(id) FILTER (WHERE status='pending') AS pending,
           count(id) FILTER (WHERE cost_nanos IS NULL) AS unpriced,
           count(id) FILTER (WHERE cost_source='estimate') AS estimated_calls,
           count(id) FILTER (WHERE cost_source='reported') AS reported_calls,
           count(id) FILTER (WHERE cost_source='free') AS free_calls,
           coalesce(sum(cost_nanos) FILTER (WHERE cost_source='reported'),0)::text AS reported_nanos,
           coalesce(sum(cost_nanos) FILTER (WHERE cost_source='estimate'),0)::text AS estimated_nanos,
           CASE WHEN count(input_tokens)=count(id) THEN coalesce(sum(input_tokens),0)::text END AS input_tokens,
           CASE WHEN count(cached_tokens)=count(id) THEN coalesce(sum(cached_tokens),0)::text END AS cached_tokens,
           CASE WHEN count(output_tokens)=count(id) THEN coalesce(sum(output_tokens),0)::text END AS output_tokens,
           CASE WHEN count(reasoning_tokens)=count(id) THEN coalesce(sum(reasoning_tokens),0)::text END AS reasoning_tokens
    FROM generate_series(0,$2::date-$1::date) AS d(i)
    LEFT JOIN calls ON calls.day=$1::date+d.i GROUP BY d.i
)
SELECT to_jsonb(daily) FROM daily ORDER BY day
