WITH visible AS MATERIALIZED (
    SELECT s.* FROM team_round_schedules s
    WHERE ($3::uuid IS NULL OR s.id=$3)
        AND ($2 OR EXISTS (SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
            AND m.principal_id=$1 AND m.role IN ('owner','reviewer')))
), page AS (
    SELECT * FROM visible WHERE $4::uuid IS NULL OR (created_at,id) <
        (SELECT created_at,id FROM visible WHERE id=$4)
    ORDER BY created_at DESC,id DESC LIMIT 26
)
SELECT jsonb_build_object(
    'id',s.id,'task_id',s.task_id,'seat_id',s.seat_id,'manager_name',manager.name,
    'owner_id',s.owner_id,'owner_name',owner.name,'revision',s.revision,'created_at',s.created_at,
    'project',d->'project','duty',d->'duty','work_item',d->'work_item','outcome',d->'outcome',
    'zone',d->'zone','cadence',d->'cadence','count',d->'count',
    'state',s.state,'reason',s.reason,'expected',jsonb_array_length(d->'reports'),
    'can_pause',s.state='active','can_revoke',s.state IN ('active','paused','held'),
    'can_resume',s.state IN ('paused','held') AND s.owner_id=$1 AND stats.next_at IS NOT NULL,
    'issued',stats.issued,'missed',stats.missed,'next_at',stats.next_at,
    'reports',(SELECT jsonb_agg(report || jsonb_build_object('name',r.name) ORDER BY r.seat_id)
        FROM jsonb_array_elements(d->'reports') report JOIN team_round_schedule_seats r
            ON r.schedule_id=s.id AND r.seat_id=(report->>'seat_id')::uuid))
FROM page s JOIN principals owner ON owner.id=s.owner_id
JOIN team_round_schedule_seats manager ON manager.schedule_id=s.id AND manager.seat_id=s.seat_id
CROSS JOIN LATERAL (SELECT s.definition AS d) config
CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE state='issued') AS issued,
        count(*) FILTER (WHERE state='missed' OR (state='planned' AND check_at<=statement_timestamp())) AS missed,
        min(start_at) FILTER (WHERE state='planned' AND check_at>statement_timestamp()) AS next_at
    FROM team_round_occurrences WHERE schedule_id=s.id
) stats ORDER BY s.created_at DESC,s.id DESC
