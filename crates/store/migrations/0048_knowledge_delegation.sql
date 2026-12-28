-- Source permissions are tied to the immutable personal identity and both
-- local bindings. Re-enrollment never revives an earlier delegation.
CREATE TABLE knowledge_delegations (
    id uuid PRIMARY KEY,
    employee_id uuid NOT NULL REFERENCES principals(id),
    identity_id uuid NOT NULL REFERENCES knowledge_identities(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    role_digest text NOT NULL,
    duty text NOT NULL,
    purpose text NOT NULL,
    item text NOT NULL,
    employee_binding uuid NOT NULL,
    worker_binding uuid NOT NULL,
    generation bigint NOT NULL,
    policy_revision bigint NOT NULL,
    standing boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    CHECK(expires_at>created_at)
);
CREATE INDEX knowledge_employee_grants ON knowledge_delegations(employee_id,created_at DESC);

CREATE TABLE task_delegations (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    grant_id uuid NOT NULL REFERENCES knowledge_delegations(id),
    revision bigint NOT NULL,
    expires_at timestamptz NOT NULL,
    source_revision text,
    report bytea,
    model_id uuid REFERENCES model_profiles(id),
    recorded_at timestamptz,
    CHECK ((report IS NULL)=(source_revision IS NULL))
);
CREATE INDEX task_delegation_by_grant ON task_delegations(grant_id);

CREATE VIEW active_delegations AS
SELECT d.*,k.id connection_id,k.provider,k.endpoint,c.external_id,i.secret
FROM knowledge_delegations d
JOIN principals h ON h.id=d.employee_id AND h.enabled
JOIN knowledge_identities i ON i.id=d.identity_id AND i.principal_id=h.id
  AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
JOIN knowledge_collections c ON c.id=d.collection_id AND NOT c.paused AND c.generation=d.generation
JOIN connections k ON k.id=c.connection_id AND k.id=i.connection_id AND k.enabled
JOIN knowledge_members m ON m.principal_id=d.employee_id AND m.collection_id=c.id AND m.binding=d.employee_binding
  AND m.can_delegate AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
JOIN seats s ON s.id=d.seat_id AND s.role_digest=d.role_digest AND s.policy_revision=d.policy_revision AND s.mode<>'replay'
JOIN principals w ON w.id=s.principal_id AND w.enabled
JOIN knowledge_members g ON g.principal_id=w.id AND g.collection_id=c.id AND g.binding=d.worker_binding
  AND (g.expires_at IS NULL OR g.expires_at>statement_timestamp())
JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest AND r.policy->>'duty'=d.duty
  AND (r.policy->'collections') ? c.id::text
WHERE d.revoked_at IS NULL AND d.expires_at>statement_timestamp()
AND (h.kind='admin' OR s.company_requests OR seat_request_granted(s.id,h.id));

CREATE VIEW active_task_delegations AS SELECT d.*,u.task_id,u.revision AS task_revision,
    u.report,u.model_id,u.source_revision,u.expires_at AS valid_until
FROM active_delegations d JOIN task_delegations u ON u.grant_id=d.id
JOIN tasks t ON t.id=u.task_id AND t.seat_id=d.seat_id AND t.requester_id=d.employee_id
    AND t.revision=u.revision AND t.state IN ('queued','running','waiting')
WHERE u.expires_at>statement_timestamp();

CREATE FUNCTION end_research_access() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.revision<>OLD.revision OR NEW.seat_id<>OLD.seat_id OR NEW.state IN ('closed','canceled','done') THEN
        UPDATE task_delegations SET expires_at=least(expires_at,clock_timestamp()),report=NULL,source_revision=NULL
         WHERE task_id=NEW.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER end_personal_access AFTER UPDATE OF revision,seat_id,state ON tasks
    FOR EACH ROW EXECUTE FUNCTION end_research_access();
