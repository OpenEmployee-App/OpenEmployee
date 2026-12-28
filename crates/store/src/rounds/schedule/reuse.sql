-- Only this manager's current team, identity, mode and role can supply a
-- starting point, even when the reviewer administers multiple teams.
WITH recent AS (
    SELECT s.id, s.definition AS d, s.created_at, s.state
    FROM team_round_schedules s
    JOIN seats a ON a.id=s.seat_id AND a.team_id=s.team_id
    JOIN team_round_schedule_seats p ON p.schedule_id=s.id AND p.seat_id=s.seat_id
        AND p.principal_id=a.principal_id AND p.role_digest=a.role_digest AND p.mode=a.mode
    WHERE s.team_id=$1 AND s.seat_id=$2 AND ($3::uuid IS NULL OR s.id=$3)
        AND ($4 OR EXISTS (SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
            AND m.principal_id=$5 AND m.role IN ('owner','reviewer')))
    ORDER BY s.created_at DESC,s.id DESC LIMIT 10
)
SELECT jsonb_build_object(
    'id',s.id,'outcome',d->'outcome','cadence',d->'cadence','count',d->'count',
    'work_item',d->'work_item','last_period',o.period,'state',s.state)
    -- Index reads do not fetch assignment text. An explicit selection returns
    -- only editable fields, never the approved recipients, parent input or grants.
    || CASE WHEN $3 IS NULL THEN '{}'::jsonb ELSE jsonb_build_object(
        'project',d->'project','duty',d->'duty','zone',d->'zone',
        'start',to_char(o.start_at AT TIME ZONE (d->>'zone'),'YYYY-MM-DD"T"HH24:MI'),
        'check',to_char(o.check_at AT TIME ZONE (d->>'zone'),'YYYY-MM-DD"T"HH24:MI'),
        'due',to_char(o.due_at AT TIME ZONE (d->>'zone'),'YYYY-MM-DD"T"HH24:MI'),
        'reports',(SELECT jsonb_agg(jsonb_build_object('question',r->'question','evidence',r->'evidence')
                                   ORDER BY n)
                   FROM jsonb_array_elements(d->'reports') WITH ORDINALITY AS rows(r,n))
    ) END
FROM recent s CROSS JOIN LATERAL (
    SELECT period,start_at,check_at,due_at FROM team_round_occurrences
    WHERE schedule_id=s.id ORDER BY period DESC LIMIT 1
) o ORDER BY s.created_at DESC,s.id DESC
