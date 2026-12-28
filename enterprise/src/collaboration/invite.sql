WITH requested AS (
    SELECT $1::uuid AS id,$2::uuid AS session_id,p.id AS participant_id,e.id AS granted_by,
        $5::text AS permission,least(clock_timestamp()+make_interval(mins=>$6::int),$9) AS expires_at,
        $7::jsonb AS source_bindings,$8::jsonb AS topics,p.identity_revision AS participant_revision,
        e.identity_revision AS editor_revision
    FROM principals p CROSS JOIN principals e
    WHERE p.id=$3 AND e.id=$4 AND (SELECT count(*) FROM oe_interview_access
        WHERE session_id=$2 AND revoked_at IS NULL AND expires_at>clock_timestamp())<64
), limited AS (
    INSERT INTO oe_interview_question_grants(id,session_id,participant_id,granted_by,
        permission,expires_at,source_bindings,topics,participant_revision,editor_revision)
    SELECT * FROM requested WHERE permission='question_expert'
    ON CONFLICT DO NOTHING RETURNING id
), shared AS (
    INSERT INTO oe_interview_invitations(id,session_id,participant_id,granted_by,
        permission,expires_at,source_bindings,topics,participant_revision,editor_revision)
    SELECT * FROM requested WHERE permission<>'question_expert'
    ON CONFLICT DO NOTHING RETURNING id
)
SELECT id FROM limited UNION ALL SELECT id FROM shared;
