-- Inspect only at a management decision, not on every computer status poll.
SELECT jsonb_build_object(
    'control_revision',s.control_revision,
    'open_tasks',(SELECT count(*) FROM tasks WHERE seat_id=s.id AND state NOT IN ('done','canceled','closed')),
    'open_commitments',(SELECT count(*) FROM commitments WHERE seat_id=s.id AND state IN ('planned','communicated')),
    'pending_effects',EXISTS(SELECT 1 FROM attempts WHERE seat_id=s.id AND outcome IN ('dispatching','uncertain'))
         OR EXISTS(SELECT 1 FROM workspace_code_jobs WHERE seat_id=s.id AND state IN ('running','uncertain')),
    'package_pins',(SELECT count(*) FROM workspace_packages p
        JOIN workspace_package_sources src ON src.id=p.source_id AND src.revoked_at IS NULL
        WHERE p.seat_id=s.id AND p.approved_by IS NOT NULL AND p.revoked_at IS NULL),
    'shared_files',(SELECT count(*) FROM artifacts f WHERE f.seat_id=s.id AND EXISTS (
        SELECT 1 FROM artifact_revisions r WHERE r.artifact_id=f.id AND r.audience<>'draft'
            AND r.expires_at>statement_timestamp())),
    'preview_services',(SELECT count(*) FROM preview_services WHERE seat_id=s.id AND enabled),
    'host_grants',(SELECT count(*) FROM workspace_task_grants WHERE seat_id=s.id)
) FROM seats s WHERE s.id=$1;
