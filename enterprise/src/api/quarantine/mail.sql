-- One administrator may offer one masked inspection. Keep the original
-- message in the inbox ledger, including after a binding is withdrawn.
CREATE TABLE IF NOT EXISTS oe_mail_quarantine (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    seq bigint UNIQUE NOT NULL REFERENCES history(seq),
    opened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    role_digest text NOT NULL,
    source_id uuid NOT NULL,
    connection_id uuid NOT NULL REFERENCES connections(id),
    item_digest bytea NOT NULL,
    policy_revision bigint NOT NULL,
    rules_revision bigint NOT NULL,
    company_revision bigint NOT NULL,
    stream_epoch uuid NOT NULL,
    decision text CHECK(decision IN ('keep_blocked','offer_read')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    admin_revision uuid,
    license_id uuid,
    license_revision bigint,
    reviewer_id uuid REFERENCES principals(id),
    reviewer_revision uuid,
    account_revision bigint,
    expires_at timestamptz,
    mask_digest text,
    withdrawn_at timestamptz,
    released_at timestamptz,
    UNIQUE(task_id,task_revision,policy_revision,stream_epoch),
    CHECK (num_nonnulls(decision,decided_at,decided_by,admin_revision,license_id,license_revision) IN (0,6)),
    CHECK (num_nonnulls(reviewer_id,reviewer_revision,account_revision,expires_at,mask_digest)
        = CASE WHEN decision='offer_read' THEN 5 ELSE 0 END),
    CHECK (reviewer_id IS NULL OR reviewer_id<>decided_by),
    CHECK (num_nonnulls(withdrawn_at,released_at)<=1)
);
CREATE INDEX IF NOT EXISTS oe_mail_quarantine_inbox ON oe_mail_quarantine(reviewer_id,seq DESC)
    WHERE decision='offer_read' AND released_at IS NULL AND withdrawn_at IS NULL;

CREATE OR REPLACE VIEW oe_mail_review_targets AS
SELECT m.team_id,p.id,p.name,p.identity_revision,k.revision AS account_revision
FROM memberships m JOIN principals p ON p.id=m.principal_id AND p.enabled AND p.kind='employee'
JOIN local_passkey_accounts k ON k.principal_id=p.id AND NOT k.suspended
WHERE m.role IN ('owner','reviewer') AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=p.id);

CREATE TABLE IF NOT EXISTS oe_mail_review_ended (
    case_id uuid PRIMARY KEY REFERENCES oe_mail_quarantine(id),
    ended_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE OR REPLACE FUNCTION oe_mail_review_end_membership() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND (OLD.principal_id,OLD.team_id,OLD.role)=(NEW.principal_id,NEW.team_id,NEW.role) THEN
        RETURN NEW;
    END IF;
    INSERT INTO oe_mail_review_ended(case_id) SELECT id FROM oe_mail_quarantine
    WHERE reviewer_id=OLD.principal_id AND team_id=OLD.team_id
      AND released_at IS NULL AND withdrawn_at IS NULL ON CONFLICT DO NOTHING;
    RETURN OLD;
END $$;
CREATE OR REPLACE TRIGGER oe_mail_review_membership AFTER DELETE OR UPDATE OF principal_id,team_id,role
    ON memberships FOR EACH ROW EXECUTE FUNCTION oe_mail_review_end_membership();

CREATE OR REPLACE VIEW oe_mail_review_sources AS
SELECT t.id AS task_id,t.revision AS task_revision,t.seat_id,s.team_id,s.role_digest,
       s.policy_revision,r.revision AS rules_revision,i.source_id,i.connection_id,
       sha256(convert_to(jsonb_build_array(c.provider,i.message_id,extract(epoch FROM i.received_at),
              i.evidence,t.input,m.approved_by,a.identity_revision)::text,'UTF8')) AS item_digest
FROM tasks t JOIN seats s ON s.id=t.seat_id AND t.requester_id=s.principal_id
JOIN principals p ON p.id=s.principal_id AND p.enabled AND p.kind='agent'
JOIN source_rule_sets r ON r.seat_id=s.id
JOIN mail_items i ON i.task_id=t.id
JOIN mail_sources m ON m.id=i.source_id AND m.connection_id=i.connection_id
    AND m.seat_id=s.id AND m.role_digest=s.role_digest
JOIN connections c ON c.id=m.connection_id AND c.enabled AND c.secret IS NOT NULL
JOIN principals a ON a.id=m.approved_by AND a.kind='admin' AND a.enabled
WHERE t.input=jsonb_build_object('source','mail.message','duty',m.duty)
  AND c.provider IN ('microsoft.graph','google.gmail') AND (c.team_id IS NULL OR c.team_id=s.team_id)
  AND m.last_failure IS DISTINCT FROM 'restore' AND NOT m.paused
  AND s.mode<>'replay' AND NOT s.paused AND NOT s.release_pending
  AND NOT EXISTS(SELECT FROM task_knowledge_dependencies d WHERE d.task_id=t.id)
  AND NOT EXISTS(SELECT FROM tracker_links k WHERE k.task_id=t.id)
  AND NOT EXISTS(SELECT FROM task_reply_routes x WHERE x.task_id=t.id);

CREATE OR REPLACE FUNCTION oe_quarantine_inbox() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO oe_mail_quarantine(seq,task_id,task_revision,seat_id,team_id,role_digest,
        source_id,connection_id,item_digest,policy_revision,rules_revision,company_revision,stream_epoch)
    SELECT NEW.seq,v.task_id,v.task_revision,v.seat_id,v.team_id,v.role_digest,
        v.source_id,v.connection_id,v.item_digest,v.policy_revision,v.rules_revision,
        coalesce((SELECT max(revision) FROM company_control_versions),0),a.stream_epoch
    FROM oe_mail_review_sources v JOIN tasks t ON t.id=v.task_id
    JOIN oe_audit_retention a ON a.singleton AND NOT a.review_required
    WHERE v.task_id=NEW.task_id AND t.state='running' AND NEW.actor_id=t.requester_id
      AND EXISTS(SELECT FROM jsonb_array_elements(NEW.detail->'detections') d
          WHERE d->>'mode'='block' AND d->>'source' IN
             ('human.request','mail.message','connection.'||replace(v.connection_id::text,'-','')))
    ON CONFLICT DO NOTHING;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER oe_mail_quarantine_open AFTER INSERT ON history FOR EACH ROW
    WHEN (NEW.event='content.detected' AND NEW.detail->'detections' @> '[{"mode":"block"}]'::jsonb)
    EXECUTE FUNCTION oe_quarantine_inbox();

CREATE OR REPLACE VIEW oe_mail_case_state AS
SELECT q.*,s.name AS seat_name,
    CASE WHEN q.released_at IS NOT NULL THEN 'released'
         WHEN q.withdrawn_at IS NOT NULL THEN 'withdrawn'
         WHEN q.decision='keep_blocked' THEN 'kept'
         WHEN q.expires_at<=clock_timestamp() THEN 'expired'
         WHEN v.task_id IS NULL OR t.state<>'waiting'
            OR EXISTS(SELECT FROM leases WHERE task_id=q.task_id)
            OR EXISTS(SELECT FROM oe_mail_review_ended WHERE case_id=q.id)
            OR NOT EXISTS(SELECT FROM oe_audit_retention WHERE singleton AND NOT review_required
                            AND stream_epoch=q.stream_epoch)
            OR q.company_revision<>coalesce((SELECT max(revision) FROM company_control_versions),0)
            OR (q.decision='offer_read' AND (u.id IS NULL OR x.id IS NULL))
            THEN 'stale'
         WHEN q.decision='offer_read' THEN 'offered' ELSE 'pending' END AS status
FROM oe_mail_quarantine q
JOIN seats s ON s.id=q.seat_id JOIN tasks t ON t.id=q.task_id
LEFT JOIN oe_mail_review_sources v ON v.task_id=q.task_id AND v.task_revision=q.task_revision
    AND v.seat_id=q.seat_id AND v.team_id=q.team_id AND v.source_id=q.source_id
    AND v.connection_id=q.connection_id AND v.role_digest=q.role_digest AND v.item_digest=q.item_digest
    AND v.policy_revision=q.policy_revision AND v.rules_revision=q.rules_revision
LEFT JOIN principals u ON u.id=q.decided_by AND u.kind='admin' AND u.enabled AND u.identity_revision=q.admin_revision
LEFT JOIN oe_mail_review_targets x ON x.id=q.reviewer_id AND x.team_id=q.team_id
    AND x.identity_revision=q.reviewer_revision AND x.account_revision=q.account_revision;
