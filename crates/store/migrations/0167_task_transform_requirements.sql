-- Only an authorized review creates a dependency. Historical calculations,
-- role declarations and untrusted task input are not evidence of one.
CREATE TABLE task_transform_requirements (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL CHECK (revision > 0),
    seat_id uuid NOT NULL REFERENCES seats(id),
    policy_revision bigint NOT NULL CHECK (policy_revision > 0),
    company_revision bigint NOT NULL CHECK (company_revision >= 0),
    role text NOT NULL,
    role_digest text NOT NULL,
    name text NOT NULL,
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    reviewed_by uuid NOT NULL REFERENCES principals(id),
    assignment_id uuid,
    reviewed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    superseded_at timestamptz,
    restore_hold boolean NOT NULL DEFAULT false,
    FOREIGN KEY (role,role_digest,name) REFERENCES tool_releases(role,role_digest,name)
);
CREATE UNIQUE INDEX active_task_transform ON task_transform_requirements(task_id,name)
    WHERE superseded_at IS NULL;

-- A changed owner/revision does not erase the requirement. Hold execution
-- until the new reviewer explicitly replaces the previous decision.
CREATE VIEW active_task_transforms AS
SELECT d.*,
    CASE
        WHEN d.restore_hold THEN 'restored'
        WHEN t.revision<>d.revision OR t.seat_id<>d.seat_id THEN 'task_changed'
        WHEN s.role<>d.role OR s.role_digest<>d.role_digest THEN 'role_changed'
        WHEN r.revoked_at IS NOT NULL THEN 'revoked'
        WHEN r.sha256<>d.sha256 OR r.approved_by IS NULL OR r.replay IS NULL
            OR jsonb_typeof(r.replay)<>'array' OR r.replay='[]'::jsonb THEN 'not_reviewed'
        WHEN s.policy_revision<>d.policy_revision
            OR d.company_revision<>coalesce((SELECT max(revision) FROM company_control_versions),0)
            THEN 'policy_changed'
        WHEN NOT p.enabled OR NOT (
            (p.kind='admin' AND d.assignment_id IS NULL)
            OR (p.kind='employee' AND d.assignment_id IS NOT NULL AND EXISTS (
                SELECT 1 FROM memberships m WHERE m.principal_id=p.id AND m.team_id=s.team_id
                AND m.role IN ('reviewer','owner') AND m.assignment_id=d.assignment_id
            ))
        ) THEN 'reviewer_changed'
    END AS blocked_by
FROM task_transform_requirements d
JOIN tasks t ON t.id=d.task_id
JOIN seats s ON s.id=t.seat_id
JOIN principals p ON p.id=d.reviewed_by
JOIN tool_releases r ON (r.role,r.role_digest,r.name)=(d.role,d.role_digest,d.name)
WHERE d.superseded_at IS NULL;
