-- Review a single local requester route. The group and worker continue to
-- exist independently, including after the route itself has been removed.
CREATE TABLE IF NOT EXISTS oe_group_request_reviews (
    seq bigint PRIMARY KEY DEFAULT nextval(pg_get_serial_sequence('oe_access_reviews','seq')::regclass),
    id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    group_id uuid NOT NULL REFERENCES local_groups(id),
    group_revision bigint NOT NULL,
    group_label text NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    seat_revision bigint NOT NULL,
    seat_label text NOT NULL,
    roster bytea NOT NULL,
    member_count bigint NOT NULL CHECK(member_count>0),
    owner_id uuid NOT NULL REFERENCES principals(id),
    owner_revision uuid NOT NULL,
    reviewer_id uuid NOT NULL REFERENCES principals(id),
    reviewer_revision uuid NOT NULL,
    account_revision bigint NOT NULL,
    license_id uuid NOT NULL,
    license_revision bigint NOT NULL,
    stream_epoch uuid NOT NULL,
    purpose text NOT NULL,
    reference text NOT NULL,
    opened_at timestamptz NOT NULL,
    deadline timestamptz NOT NULL CHECK(deadline>opened_at),
    outcome text CHECK(outcome IN ('kept','removed','withdrawn')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    evidence text,
    CHECK (owner_id<>reviewer_id),
    CHECK ((outcome IS NULL AND decided_at IS NULL AND decided_by IS NULL AND evidence IS NULL)
        OR (outcome IS NOT NULL AND decided_at IS NOT NULL AND decided_by IS NOT NULL AND evidence IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS oe_group_review_route ON oe_group_request_reviews(group_id,seat_id) WHERE outcome IS NULL;
CREATE INDEX IF NOT EXISTS oe_group_review_inbox ON oe_group_request_reviews(reviewer_id,seq DESC) WHERE outcome IS NULL;
ALTER TABLE oe_group_request_reviews
    ADD COLUMN IF NOT EXISTS campaign_id uuid,
    ADD COLUMN IF NOT EXISTS starts_at timestamptz,
    ADD COLUMN IF NOT EXISTS remind_at timestamptz,
    ADD COLUMN IF NOT EXISTS route_revision bigint;
CREATE UNIQUE INDEX IF NOT EXISTS oe_group_review_campaign
    ON oe_group_request_reviews(campaign_id,group_id,seat_id) WHERE campaign_id IS NOT NULL;

-- A future cycle owns only a window. Actual reviews, deadlines and reminders
-- are materialized together after checking every original grant.
CREATE TABLE IF NOT EXISTS oe_group_review_cycles (
    id uuid PRIMARY KEY,
    series_id uuid NOT NULL,
    anchor uuid NOT NULL REFERENCES oe_group_request_reviews(id),
    cycle_no int NOT NULL CHECK(cycle_no BETWEEN 1 AND 12),
    item_count int NOT NULL CHECK(item_count BETWEEN 2 AND 25),
    scheduled_for timestamptz NOT NULL,
    deadline timestamptz NOT NULL CHECK(deadline>scheduled_for),
    company_revision bigint NOT NULL,
    state text NOT NULL CHECK(state IN ('scheduled','opened','missed','blocked','stopped')),
    reason text,
    recorded_at timestamptz,
    stopped_by uuid REFERENCES principals(id),
    evidence text,
    UNIQUE(series_id,cycle_no),
    CHECK((cycle_no=1)=(id=series_id)),
    CHECK((state='scheduled')=(recorded_at IS NULL)),
    CHECK((state='stopped')=(stopped_by IS NOT NULL AND evidence IS NOT NULL)),
    CHECK((state='blocked')=(reason IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS oe_group_cycles_due
    ON oe_group_review_cycles(scheduled_for,id) WHERE state='scheduled';
CREATE TABLE IF NOT EXISTS oe_group_review_policies (
    series_id uuid NOT NULL REFERENCES oe_group_review_cycles(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    worker_id uuid NOT NULL REFERENCES principals(id),
    worker_revision uuid NOT NULL,
    policy_revision bigint NOT NULL,
    PRIMARY KEY(series_id,seat_id)
);

CREATE OR REPLACE VIEW oe_group_review_grants AS
SELECT g.id AS group_id,g.label AS group_label,g.revision AS group_revision,
       s.id AS seat_id,s.name AS seat_label,s.control_revision AS seat_revision,
       roster.members,roster.digest AS roster,roster.member_count
FROM local_group_requesters route
JOIN local_groups g ON g.id=route.group_id AND g.enabled
JOIN seats s ON s.id=route.seat_id AND NOT s.company_requests
JOIN principals w ON w.id=s.principal_id AND w.enabled AND w.kind='agent'
CROSS JOIN LATERAL (
    SELECT count(*) AS member_count,array_agg(m.principal_id) AS members,
           sha256(convert_to(string_agg(p.id::text||':'||p.identity_revision::text,',' ORDER BY p.id),'UTF8')) AS digest
    FROM local_group_members m JOIN principals p ON p.id=m.principal_id
    WHERE m.group_id=g.id HAVING bool_and(p.enabled AND p.kind='employee')
) roster;

-- Preserve the original view's column order when upgrading an installation.
CREATE OR REPLACE VIEW oe_group_review_state AS
SELECT a.seq,a.id,a.group_id,a.group_revision,a.group_label,a.seat_id,a.seat_revision,
       a.seat_label,a.roster,a.member_count,a.owner_id,a.owner_revision,a.reviewer_id,
       a.reviewer_revision,a.account_revision,a.license_id,a.license_revision,a.stream_epoch,
       a.purpose,a.reference,a.opened_at,a.deadline,a.outcome,a.decided_at,a.decided_by,
       a.evidence,o.name AS owner,r.name AS reviewer,
       CASE WHEN a.outcome IS NOT NULL THEN a.outcome
            WHEN a.deadline<=clock_timestamp() THEN 'expired'
            WHEN scope.invalid_reason IS NOT NULL THEN 'stale'
            WHEN a.starts_at>clock_timestamp() THEN 'scheduled'
            ELSE 'pending' END AS status,
       a.campaign_id,a.starts_at,a.remind_at,a.route_revision,scope.invalid_reason
FROM oe_group_request_reviews a
JOIN principals o ON o.id=a.owner_id
JOIN principals r ON r.id=a.reviewer_id
LEFT JOIN local_passkey_accounts k ON k.principal_id=r.id
LEFT JOIN oe_group_review_grants g ON g.group_id=a.group_id AND g.seat_id=a.seat_id
    AND g.group_revision=coalesce(a.route_revision,a.group_revision) AND g.seat_revision=a.seat_revision
    AND g.group_label=a.group_label AND g.seat_label=a.seat_label
    AND g.roster=a.roster AND g.member_count=a.member_count
LEFT JOIN oe_group_review_cycles cycle ON cycle.id=a.campaign_id
LEFT JOIN oe_group_review_policies saved ON saved.series_id=cycle.series_id AND saved.seat_id=a.seat_id
LEFT JOIN seats s ON s.id=saved.seat_id AND s.team_id=saved.team_id AND s.policy_revision=saved.policy_revision
LEFT JOIN principals worker ON worker.id=s.principal_id AND worker.id=saved.worker_id
    AND worker.identity_revision=saved.worker_revision
CROSS JOIN LATERAL (
    SELECT CASE
        WHEN NOT EXISTS(SELECT FROM oe_audit_retention t
            WHERE t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch) THEN 'recovery_changed'
        WHEN NOT o.enabled OR o.kind<>'admin' OR o.identity_revision<>a.owner_revision THEN 'owner_changed'
        WHEN NOT r.enabled OR r.kind<>'employee' OR r.identity_revision<>a.reviewer_revision
          OR k.revision IS DISTINCT FROM a.account_revision OR k.suspended
          OR NOT EXISTS(SELECT FROM local_passkeys WHERE principal_id=r.id)
          OR EXISTS(SELECT FROM oe_review_accounts(r.id) linked WHERE linked.id=ANY(g.members)) THEN 'reviewer_changed'
        WHEN cycle.id IS NOT NULL AND (worker.id IS NULL OR cycle.company_revision<>
             coalesce((SELECT max(revision) FROM company_control_versions),0)) THEN 'policy_changed'
        WHEN g.group_id IS NULL THEN 'route_changed'
    END AS invalid_reason
) scope;
