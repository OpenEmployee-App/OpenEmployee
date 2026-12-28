-- A directory can reactivate the same principal. An earlier team appointment,
-- local role, or verified chat identity must not silently come back with it.
ALTER TABLE principals ADD COLUMN identity_revision uuid NOT NULL DEFAULT gen_random_uuid();
CREATE INDEX local_roles_by_employee ON local_role_people(principal_id,role_id);
CREATE INDEX pending_ownership_recipient ON knowledge_ownership_offers(recipient_id)
    WHERE state='pending';
CREATE INDEX open_file_invitations_by_issuer ON artifact_links(requested_by)
    WHERE revoked_at IS NULL;

CREATE FUNCTION withdraw_employee_appointments(person uuid, cutoff timestamptz)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    -- Serialize with replacement of the whole group or role. Bumping the
    -- revision prevents a delayed save from putting the old member back.
    PERFORM pg_advisory_xact_lock(hashtextextended('oe:local-access',0));
    WITH gone AS (
        DELETE FROM local_group_members m USING local_groups g
        WHERE m.principal_id=person AND m.group_id=g.id AND g.updated_at<=cutoff
        RETURNING m.group_id
    )
    UPDATE local_groups SET revision=revision+1 WHERE id IN (SELECT group_id FROM gone);
    WITH gone AS (
        DELETE FROM local_role_people p USING local_roles r
        WHERE p.principal_id=person AND p.role_id=r.id AND r.updated_at<=cutoff
        RETURNING p.role_id
    )
    UPDATE local_roles SET revision=revision+1 WHERE id IN (SELECT role_id FROM gone);

    DELETE FROM memberships m WHERE m.principal_id=person
        AND (cutoff='infinity' OR NOT EXISTS (
            SELECT 1 FROM history h WHERE h.event='team.membership' AND h.at>cutoff
            AND h.detail->>'person'=person::text AND h.detail->>'team'=m.team_id::text
        ));
    UPDATE knowledge_ownership_offers SET state='invalidated',ended_at=clock_timestamp()
        WHERE state='pending' AND (owner_id=person OR recipient_id=person) AND created_at<=cutoff;
    UPDATE artifact_links l SET revoked_at=clock_timestamp(),code_hash=NULL,code_expires_at=NULL
        WHERE l.requested_by=person AND l.revoked_at IS NULL
        AND (cutoff='infinity' OR NOT EXISTS (
            SELECT 1 FROM history h WHERE h.event='artifact.external_link_created'
            AND h.actor_id=person AND h.at>cutoff AND h.detail->>'id'=l.id::text
        ));

    -- Channel-to-seat routes can be shared. Only the employee's identity
    -- and private result destination are personal. Mattermost already fences
    -- polling and requires its own reviewed restart on loss of authority.
    DELETE FROM teams_result_routes r USING teams_actor_links a
        WHERE r.connection_id=a.connection_id AND r.object_id=a.object_id AND a.employee_id=person;
    DELETE FROM teams_actor_links WHERE employee_id=person;
    DELETE FROM slack_actor_links WHERE employee_id=person;
    DELETE FROM google_chat_direct_routes WHERE employee_id=person;
    DELETE FROM webex_direct_routes WHERE employee_id=person;
    DELETE FROM zoom_chat_direct_routes WHERE employee_id=person;
    DELETE FROM line_works_direct_routes WHERE employee_id=person;
END
$$;

CREATE FUNCTION employee_appointments_end() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.identity_revision := gen_random_uuid();
    PERFORM withdraw_employee_appointments(OLD.id,'infinity');
    RETURN NEW;
END
$$;

CREATE TRIGGER employee_appointments_end BEFORE UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled AND OLD.kind IN ('admin','employee'))
    EXECUTE FUNCTION employee_appointments_end();

-- Older snapshots retain full-list writes and team appointment events.
-- They have no per-actor chat link timestamp, so require fresh verification
-- for every affected employee rather than guessing from a display name.
WITH departed AS (
    SELECT detail->>'id' AS person,max(at) AS last_departure FROM history
    WHERE event='scim.employee_activation_changed' AND detail->>'active'='false'
    GROUP BY detail->>'id'
)
SELECT withdraw_employee_appointments(p.id,CASE WHEN p.enabled THEN d.last_departure ELSE 'infinity' END)
FROM principals p LEFT JOIN departed d ON d.person=p.id::text
WHERE p.kind IN ('employee','admin') AND (NOT p.enabled OR d.last_departure IS NOT NULL);

-- A pending v1 offer did not bind the recipient's identity revision.
UPDATE knowledge_ownership_offers SET state='invalidated',ended_at=clock_timestamp()
    WHERE state='pending';
