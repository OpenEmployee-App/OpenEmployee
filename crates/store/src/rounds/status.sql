, coverage AS (
    SELECT id,count(*) expected,count(*) FILTER (WHERE verified) verified,
           bool_or(missed) missed,bool_or(attention) attention,
           jsonb_agg(to_jsonb(f)-'id'-'check_at'-'due_at'-'owner_active' ORDER BY f.name,f.seat_id) assignments
    FROM flags f GROUP BY id
)
SELECT (to_jsonb(r)-'digest'-'team_id'-'role_digest') || to_jsonb(c)
FROM page r JOIN coverage c USING(id)
ORDER BY r.created_at DESC,r.id DESC
