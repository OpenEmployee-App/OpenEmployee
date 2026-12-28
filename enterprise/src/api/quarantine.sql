-- A case is a pointer to one blocked revision. Never copy the request,
-- rule literal, model input or the proposed replacement into this queue.
CREATE TABLE IF NOT EXISTS oe_content_cases (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    seq bigint NOT NULL UNIQUE REFERENCES history(seq),
    opened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    requester_id uuid NOT NULL REFERENCES principals(id),
    requester_revision uuid NOT NULL,
    model_id uuid NOT NULL REFERENCES model_profiles(id),
    role_digest text NOT NULL,
    policy_revision bigint NOT NULL,
    rules_revision bigint NOT NULL,
    company_revision bigint NOT NULL,
    input_digest bytea NOT NULL,
    stream_epoch uuid NOT NULL,
    decision text CHECK (decision IN ('keep_blocked','offer_mask')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    reviewer_revision uuid,
    license_id uuid,
    license_revision bigint,
    expires_at timestamptz,
    mask_digest text,
    withdrawn_at timestamptz,
    released_at timestamptz,
    UNIQUE (task_id,task_revision,policy_revision,stream_epoch),
    CHECK (decided_by IS DISTINCT FROM requester_id),
    CHECK (num_nonnulls(decision,decided_at,decided_by,reviewer_revision,license_id,license_revision) IN (0,6)),
    CHECK ((decision IS NOT DISTINCT FROM 'offer_mask') = (expires_at IS NOT NULL)),
    CHECK ((expires_at IS NOT NULL) = (mask_digest IS NOT NULL)),
    CHECK (num_nonnulls(withdrawn_at,released_at) <= 1)
);
CREATE INDEX IF NOT EXISTS oe_content_requester ON oe_content_cases(requester_id,seq DESC)
    WHERE decision='offer_mask' AND withdrawn_at IS NULL AND released_at IS NULL;

-- A later invitation can authorize new work, not the previously pending
-- replacement. Keep this separate from a human reviewer's withdrawal.
CREATE TABLE IF NOT EXISTS oe_content_request_ended (
    case_id uuid PRIMARY KEY REFERENCES oe_content_cases(id),
    ended_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE OR REPLACE FUNCTION oe_quarantine_end_grant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO oe_content_request_ended(case_id)
    SELECT q.id FROM oe_content_cases q
     WHERE q.seat_id=OLD.seat_id AND q.requester_id=OLD.principal_id
       AND q.decision IS DISTINCT FROM 'keep_blocked' AND q.released_at IS NULL AND q.withdrawn_at IS NULL
    ON CONFLICT(case_id) DO UPDATE SET ended_at=least(oe_content_request_ended.ended_at,excluded.ended_at);
    RETURN OLD;
END $$;
CREATE OR REPLACE TRIGGER oe_quarantine_request_end AFTER DELETE ON request_allowlist
    FOR EACH ROW EXECUTE FUNCTION oe_quarantine_end_grant();

-- Group editors may replace a whole member list. Only net loss of access at
-- commit ends an outstanding decision. A directory-only grant can also
-- lapse without a write: cap the review at its last existing deadline.
CREATE INDEX IF NOT EXISTS oe_outstanding_request_reviews ON oe_content_cases(seat_id,requester_id)
    WHERE decision IS DISTINCT FROM 'keep_blocked' AND released_at IS NULL AND withdrawn_at IS NULL;
CREATE INDEX IF NOT EXISTS oe_outstanding_requester ON oe_content_cases(requester_id)
    WHERE decision IS DISTINCT FROM 'keep_blocked' AND released_at IS NULL AND withdrawn_at IS NULL;
CREATE OR REPLACE FUNCTION oe_cap_request_reviews(target uuid, employee uuid)
RETURNS void LANGUAGE sql AS $$
    INSERT INTO oe_content_request_ended(case_id,ended_at)
    SELECT q.id,coalesce((SELECT max(a.expires_at)
         FROM managed_request_seats r JOIN managed_request_authorities a ON a.id=r.authority_id
         JOIN managed_request_members m USING(authority_id)
         WHERE r.seat_id=q.seat_id AND m.principal_id=q.requester_id),clock_timestamp())
    FROM oe_content_cases q JOIN seats s ON s.id=q.seat_id
    WHERE (target IS NULL OR q.seat_id=target) AND (employee IS NULL OR q.requester_id=employee)
      AND q.decision IS DISTINCT FROM 'keep_blocked' AND q.released_at IS NULL AND q.withdrawn_at IS NULL
      AND NOT EXISTS(SELECT FROM oe_content_request_ended e WHERE e.case_id=q.id AND e.ended_at<=statement_timestamp())
      AND NOT s.company_requests
      AND NOT EXISTS(SELECT FROM request_allowlist WHERE seat_id=q.seat_id AND principal_id=q.requester_id)
      AND NOT EXISTS(SELECT FROM local_group_requesters r JOIN local_groups g ON g.id=r.group_id
                     JOIN local_group_members m USING(group_id)
                     WHERE r.seat_id=q.seat_id AND m.principal_id=q.requester_id AND g.enabled)
    ON CONFLICT(case_id) DO UPDATE SET ended_at=excluded.ended_at
        WHERE excluded.ended_at<oe_content_request_ended.ended_at
$$;

CREATE OR REPLACE FUNCTION oe_quarantine_group_end() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    CASE TG_TABLE_NAME
        WHEN 'oe_content_cases' THEN PERFORM oe_cap_request_reviews(NEW.seat_id,NEW.requester_id);
        WHEN 'local_group_members','managed_request_members' THEN PERFORM oe_cap_request_reviews(NULL,OLD.principal_id);
        WHEN 'local_group_requesters','managed_request_seats' THEN PERFORM oe_cap_request_reviews(OLD.seat_id,NULL);
        WHEN 'seats' THEN PERFORM oe_cap_request_reviews(OLD.id,NULL);
        WHEN 'local_groups' THEN
            PERFORM oe_cap_request_reviews(r.seat_id,NULL) FROM local_group_requesters r WHERE r.group_id=OLD.id;
        WHEN 'managed_request_authorities' THEN
            PERFORM oe_cap_request_reviews(r.seat_id,NULL) FROM managed_request_seats r WHERE r.authority_id=OLD.id;
    END CASE;
    RETURN NULL;
END $$;
DO $$
DECLARE relation text; change text;
BEGIN
    FOR relation,change IN VALUES
      ('local_group_members','DELETE'),('managed_request_members','DELETE'),
      ('local_group_requesters','DELETE'),('managed_request_seats','DELETE'),
      ('local_groups','UPDATE OF enabled'),('seats','UPDATE OF company_requests'),
      ('managed_request_authorities','UPDATE OF expires_at'),('oe_content_cases','INSERT')
    LOOP
        IF NOT EXISTS(SELECT FROM pg_trigger WHERE tgrelid=relation::regclass AND tgname='oe_quarantine_group_end') THEN
            EXECUTE format('CREATE CONSTRAINT TRIGGER oe_quarantine_group_end AFTER %s ON %I
                DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION oe_quarantine_group_end()',change,relation);
        END IF;
    END LOOP;
END $$;
SELECT oe_cap_request_reviews(NULL,NULL);

-- No channel names, external actors, threads or message bodies in review history.
-- Cases opened by older versions remain direct-only.
CREATE TABLE IF NOT EXISTS oe_content_chat_cases (
    case_id uuid PRIMARY KEY REFERENCES oe_content_cases(id),
    provider text NOT NULL CHECK (provider IN ('slack','teams')),
    connection_id uuid NOT NULL REFERENCES connections(id),
    route_digest bytea NOT NULL
);

CREATE OR REPLACE VIEW oe_content_chat_scope AS
SELECT r.task_id,r.provider,r.connection_id,
       sha256(convert_to(jsonb_build_array(r.provider,r.connection_id,r.channel,
           r.thread_id,r.external_actor,t.requester_id,t.seat_id)::text,'UTF8')) AS route_digest
FROM task_reply_routes r JOIN tasks t ON t.id=r.task_id JOIN seats s ON s.id=t.seat_id
JOIN connections c ON c.id=r.connection_id AND c.provider=r.provider AND c.enabled
WHERE r.provider IN ('slack','teams') AND r.withdrawn_at IS NULL
  AND (c.team_id IS NULL OR c.team_id=s.team_id)
  AND t.input-'request'=jsonb_build_object('source',r.provider)
  AND EXISTS(SELECT FROM intake i WHERE i.task_id=r.task_id AND i.provider=r.provider
                                       AND i.connection=r.connection_id)
  AND ((r.provider='slack' AND EXISTS(
      SELECT FROM slack_actor_links a JOIN slack_intake_routes p USING(connection_id)
      WHERE a.connection_id=r.connection_id AND a.external_id=r.external_actor
        AND a.employee_id=t.requester_id AND p.channel=r.channel AND p.seat_id=t.seat_id))
    OR (r.provider='teams' AND EXISTS(
      SELECT FROM teams_actor_links a JOIN teams_intake_routes p USING(connection_id)
      WHERE a.connection_id=r.connection_id AND a.object_id::text=r.external_actor
        AND a.employee_id=t.requester_id AND p.conversation=r.channel AND p.seat_id=t.seat_id)));

CREATE OR REPLACE FUNCTION oe_quarantine_direct_request() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    WITH opened AS (
    INSERT INTO oe_content_cases(seq,task_id,task_revision,seat_id,requester_id,requester_revision,
        model_id,role_digest,policy_revision,rules_revision,company_revision,input_digest,stream_epoch)
    SELECT NEW.seq,t.id,t.revision,s.id,h.id,h.identity_revision,t.pinned_model,s.role_digest,
        s.policy_revision,r.revision,coalesce((SELECT max(revision) FROM company_control_versions),0),
        sha256(convert_to(t.input::text,'UTF8')),a.stream_epoch
    FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN source_rule_sets r ON r.seat_id=s.id
    JOIN principals h ON h.id=t.requester_id AND h.kind='employee' AND h.enabled
    JOIN oe_audit_retention a ON a.singleton AND NOT a.review_required
    WHERE t.id=NEW.task_id AND t.state='running' AND NEW.actor_id=s.principal_id
      AND s.mode<>'replay' AND t.pinned_model IS NOT NULL
      AND jsonb_typeof(t.input->'request')='string'
      AND ((t.input-'request'='{}'::jsonb
            AND NEW.detail->'detections' @> '[{"source":"human.request","mode":"block"}]'::jsonb
            AND EXISTS(SELECT FROM intake i WHERE i.provider='direct' AND i.task_id=t.id AND i.connection=h.id))
        OR EXISTS(SELECT FROM oe_content_chat_scope ch
            WHERE ch.task_id=t.id AND EXISTS(SELECT FROM jsonb_array_elements(NEW.detail->'detections') d
                WHERE d->>'mode'='block' AND d->>'source' IN
                    ('human.request','connection.'||replace(ch.connection_id::text,'-','')))))
      AND NOT EXISTS(SELECT FROM task_knowledge_dependencies WHERE task_id=t.id)
    ON CONFLICT DO NOTHING RETURNING id,task_id)
    INSERT INTO oe_content_chat_cases(case_id,provider,connection_id,route_digest)
    SELECT o.id,ch.provider,ch.connection_id,ch.route_digest
      FROM opened o JOIN oe_content_chat_scope ch ON ch.task_id=o.task_id;
    RETURN NEW;
END $$;
CREATE OR REPLACE TRIGGER oe_content_quarantine AFTER INSERT ON history FOR EACH ROW
    WHEN (NEW.event='content.detected' AND NEW.detail->'detections'
          @> '[{"mode":"block"}]'::jsonb)
    EXECUTE FUNCTION oe_quarantine_direct_request();

CREATE OR REPLACE VIEW oe_content_case_state AS
SELECT q.*,s.name AS seat_name,
    CASE WHEN q.released_at IS NOT NULL THEN 'released'
         WHEN q.withdrawn_at IS NOT NULL THEN 'withdrawn'
         WHEN q.decision='keep_blocked' THEN 'kept'
         WHEN q.expires_at<=clock_timestamp() THEN 'expired'
         WHEN t.seat_id<>q.seat_id OR t.revision<>q.task_revision OR t.state<>'waiting'
           OR t.requester_id<>q.requester_id OR h.identity_revision<>q.requester_revision
           OR t.pinned_model IS DISTINCT FROM q.model_id OR s.role_digest<>q.role_digest
           OR q.company_revision<>coalesce((SELECT max(revision) FROM company_control_versions),0)
           OR s.policy_revision<>q.policy_revision OR r.revision IS DISTINCT FROM q.rules_revision
           OR sha256(convert_to(t.input::text,'UTF8'))<>q.input_digest
           OR NOT h.enabled OR h.kind<>'employee' OR NOT w.enabled OR NOT m.enabled
           OR s.mode='replay' OR s.paused OR s.release_pending
           OR NOT (s.company_requests OR seat_request_granted(s.id,h.id))
           OR e.ended_at<=clock_timestamp()
           OR NOT EXISTS(SELECT FROM oe_audit_retention a WHERE a.singleton AND NOT a.review_required
                           AND a.stream_epoch=q.stream_epoch)
           OR (q.decision='offer_mask' AND (u.kind<>'admin' OR NOT u.enabled
                                          OR u.identity_revision<>q.reviewer_revision))
           OR EXISTS(SELECT FROM task_knowledge_dependencies WHERE task_id=t.id)
           OR (ch.case_id IS NULL AND EXISTS(SELECT FROM task_reply_routes WHERE task_id=t.id))
           OR (ch.case_id IS NOT NULL AND NOT EXISTS(SELECT FROM oe_content_chat_scope live
                 WHERE live.task_id=t.id AND live.route_digest=ch.route_digest
                   AND live.provider=ch.provider AND live.connection_id=ch.connection_id))
           OR EXISTS(SELECT FROM tracker_links WHERE task_id=t.id)
           OR EXISTS(SELECT FROM mail_items WHERE task_id=t.id)
           OR EXISTS(SELECT FROM leases WHERE task_id=t.id)
           THEN 'stale'
         WHEN q.decision='offer_mask' THEN 'offered' ELSE 'pending' END AS status,
    coalesce(ch.provider,'direct') AS source,ch.connection_id,
    CASE WHEN q.expires_at IS NOT NULL THEN least(q.expires_at,e.ended_at) END AS effective_expiry
FROM oe_content_cases q JOIN tasks t ON t.id=q.task_id JOIN seats s ON s.id=q.seat_id
JOIN principals h ON h.id=q.requester_id JOIN principals w ON w.id=s.principal_id
JOIN model_profiles m ON m.id=q.model_id
LEFT JOIN oe_content_request_ended e ON e.case_id=q.id
LEFT JOIN oe_content_chat_cases ch ON ch.case_id=q.id
LEFT JOIN principals u ON u.id=q.decided_by LEFT JOIN source_rule_sets r ON r.seat_id=s.id;
