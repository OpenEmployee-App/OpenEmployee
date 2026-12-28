WITH scoped AS NOT MATERIALIZED (
    SELECT c.*,
           c.status IN ('invalid','unavailable','rejected') AS is_failure,
           CASE WHEN $3::uuid IS NOT NULL THEN r.task_id END AS scoped_task,
           CASE WHEN $3::uuid IS NULL THEN NULL ELSE COALESCE(r.seat_id,x.seat_id) END AS seat,
           -- Company reports hide seat identities. Study and other background
           -- calls can still belong to a worker without having a task.
           CASE WHEN COALESCE(r.seat_id,x.seat_id) IS NULL THEN 'shared' ELSE 'worker' END AS attribution,
           CASE WHEN $1::date=$2::date THEN to_char(c.started_at AT TIME ZONE 'UTC','HH24')
                ELSE to_char(c.day,'YYYY-MM-DD') END AS bucket,
           COALESCE(r.ceiling_micros,probe.ceiling_micros/probe.call_count,x.ceiling_micros,0) AS reserved_micros
      FROM model_calls c
      LEFT JOIN model_reservations r ON r.id=c.reservation_id
      LEFT JOIN seats s ON s.id=r.seat_id
      LEFT JOIN model_probes probe ON probe.id=c.probe_id
      LEFT JOIN processing_reservations x ON x.id=c.processing_id
     WHERE c.day BETWEEN $1 AND $2
       AND ($3::uuid IS NULL OR s.team_id=$3 OR x.team_id=$3)
       AND ($4::uuid IS NULL OR COALESCE(r.seat_id,x.seat_id)=$4)
       AND ($5::uuid IS NULL OR c.profile_id=$5)
       AND ($6::text IS NULL OR c.purpose=$6)
), calls AS NOT MATERIALIZED (
    SELECT *, CASE WHEN cost_nanos IS NOT NULL
                   THEN GREATEST(0, cost_nanos - reserved_micros * 1000) END AS excess_nanos
      FROM scoped
     WHERE ($7::text IS NULL OR ($7 = 'unknown' AND cost_nanos IS NULL) OR cost_source = $7)
       AND (NOT $8::boolean OR cost_nanos > reserved_micros * 1000)
       AND (NOT $9::boolean OR is_failure)
       AND ($11::text IS NULL OR attribution=$11)
       AND ($10::text IS NULL
         OR ($10='pending' AND status='pending')
         OR ($10='price' AND status<>'pending' AND cost_nanos IS NULL)
         OR ($10='tokens' AND status<>'pending' AND input_tokens IS NULL))
)
