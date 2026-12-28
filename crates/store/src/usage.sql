SELECT CASE WHEN grouping(bucket)=0 THEN 'time'
            WHEN grouping(profile_id)=0 THEN 'model'
            WHEN grouping(seat)=0 THEN 'worker'
            WHEN grouping(purpose)=0 THEN 'purpose'
            WHEN grouping(attribution)=0 THEN 'attribution'
            WHEN grouping(is_failure)=0 THEN 'failures'
            ELSE 'total' END AS dimension,
       COALESCE(bucket,profile_id::text,seat::text,purpose,attribution) AS key,
       count(*) AS calls,
       count(*) FILTER(WHERE status='pending') AS pending,
       COALESCE(sum(reserved_micros),0)::text AS reserved_micros,
       COALESCE(sum(reserved_micros) FILTER(WHERE status='pending'),0)::text AS pending_reserved_micros,
       COALESCE(sum(reserved_micros) FILTER(WHERE status<>'pending' AND cost_nanos IS NULL),0)::text AS unpriced_reserved_micros,
       count(*) FILTER(WHERE status<>'pending' AND cost_nanos IS NULL) AS finished_unpriced,
       count(*) FILTER(WHERE status<>'pending' AND input_tokens IS NULL) AS finished_unmetered,
       count(*) FILTER(WHERE is_failure) AS failed,
       count(input_tokens) AS metered,
       COALESCE(sum(input_tokens),0)::bigint AS input_tokens,
       COALESCE(sum(output_tokens),0)::bigint AS output_tokens,
       COALESCE(sum(cached_tokens),0)::bigint AS cached_tokens,
       COALESCE(sum(reasoning_tokens),0)::bigint AS reasoning_tokens,
       count(*) FILTER(WHERE cost_source='estimate') AS estimated_calls,
       count(*) FILTER(WHERE cost_source='reported') AS reported_calls,
       count(*) FILTER(WHERE cost_source='free') AS free_calls,
       count(*) FILTER(WHERE cost_nanos IS NULL) AS unpriced,
       COALESCE(sum(cost_nanos) FILTER(WHERE cost_source='reported'),0)::bigint AS reported_nanos,
       COALESCE(sum(cost_nanos) FILTER(WHERE cost_source='estimate'),0)::bigint AS estimated_nanos,
       count(*) FILTER(WHERE excess_nanos > 0) AS over_ceiling,
       COALESCE(sum(excess_nanos),0)::bigint AS excess_nanos,
       percentile_disc(0.95) WITHIN GROUP(ORDER BY latency_ms) AS p95_ms
  FROM calls
 GROUP BY GROUPING SETS ((),(bucket),(profile_id),(seat),(purpose),(attribution),(is_failure))
HAVING (grouping(seat)=1 OR seat IS NOT NULL)
   AND (grouping(is_failure)=1 OR is_failure)
 ORDER BY dimension,key
