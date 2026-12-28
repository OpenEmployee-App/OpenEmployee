-- A review can only reduce, never create, a local role appointment.
CREATE TABLE IF NOT EXISTS oe_access_reviews (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    role_id uuid NOT NULL REFERENCES local_roles(id),
    role_revision bigint NOT NULL,
    role_label text NOT NULL,
    permissions text[] NOT NULL,
    prior_expiry timestamptz,
    subject_id uuid NOT NULL REFERENCES principals(id),
    subject_revision uuid NOT NULL,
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
    opened_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    deadline timestamptz NOT NULL,
    limit_until timestamptz NOT NULL,
    outcome text CHECK(outcome IN ('kept','limited','suspended','withdrawn')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    evidence text,
    CHECK(subject_id<>reviewer_id AND subject_id<>owner_id AND owner_id<>reviewer_id),
    CHECK(deadline<limit_until AND (prior_expiry IS NULL OR limit_until<prior_expiry)),
    CHECK((outcome IS NULL AND decided_at IS NULL AND decided_by IS NULL AND evidence IS NULL)
       OR (outcome IS NOT NULL AND decided_at IS NOT NULL AND decided_by IS NOT NULL AND evidence IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS oe_access_assigned ON oe_access_reviews(reviewer_id,seq DESC) WHERE outcome IS NULL;
CREATE INDEX IF NOT EXISTS oe_access_pending ON oe_access_reviews(role_id,role_revision) WHERE outcome IS NULL;
CREATE INDEX IF NOT EXISTS oe_access_limited ON oe_access_reviews(role_id,role_revision) WHERE outcome='limited';
CREATE INDEX IF NOT EXISTS oe_access_suspensions ON history(seq DESC) WHERE event='access_review.emergency_suspended';

-- A campaign groups immutable appointments, not a grant or a bulk decision.
ALTER TABLE oe_access_reviews ADD COLUMN IF NOT EXISTS campaign_id uuid;
ALTER TABLE oe_access_reviews ADD COLUMN IF NOT EXISTS starts_at timestamptz
    CHECK ((campaign_id IS NULL AND starts_at IS NULL) OR
           (campaign_id IS NOT NULL AND starts_at IS NOT NULL AND opened_at<=starts_at AND starts_at<deadline));
CREATE UNIQUE INDEX IF NOT EXISTS oe_access_campaign_roles
    ON oe_access_reviews(campaign_id,role_id) WHERE campaign_id IS NOT NULL;

-- Future windows are intentions only. No review exists for a repeat until
-- a worker validates the first cycle's immutable appointments again.
CREATE TABLE IF NOT EXISTS oe_access_review_cycles (
    id uuid PRIMARY KEY,
    series_id uuid NOT NULL,
    anchor uuid NOT NULL REFERENCES oe_access_reviews(id),
    cycle_no int NOT NULL CHECK(cycle_no BETWEEN 1 AND 12),
    item_count int NOT NULL CHECK(item_count BETWEEN 2 AND 25),
    scheduled_for timestamptz NOT NULL,
    deadline timestamptz NOT NULL,
    limit_until timestamptz NOT NULL,
    remind_at timestamptz,
    state text NOT NULL CHECK(state IN ('scheduled','opened','missed','blocked','stopped')),
    reason text,
    recorded_at timestamptz,
    stopped_by uuid REFERENCES principals(id),
    evidence text,
    UNIQUE (series_id,cycle_no),
    CHECK((cycle_no=1)=(id=series_id)),
    CHECK(scheduled_for<deadline AND deadline<limit_until),
    CHECK(remind_at IS NULL OR (remind_at>=scheduled_for AND remind_at<deadline)),
    CHECK((state='scheduled')=(recorded_at IS NULL)),
    CHECK((state='stopped')=(stopped_by IS NOT NULL AND evidence IS NOT NULL)),
    CHECK((state='blocked')=(reason IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS oe_access_cycles_due
    ON oe_access_review_cycles(scheduled_for,id) WHERE state='scheduled';

-- Do not narrow a shared role on the strength of an individual review.
CREATE OR REPLACE VIEW oe_reviewable_grants AS
SELECT r.id,r.label,r.permissions,r.revision,r.expires_at,p.id AS subject_id,
       p.identity_revision AS subject_revision,p.name AS subject
FROM local_roles r JOIN local_role_people m ON m.role_id=r.id
JOIN principals p ON p.id=m.principal_id AND p.enabled AND p.kind='employee'
WHERE r.enabled AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
  AND NOT EXISTS(SELECT FROM local_role_groups x WHERE x.role_id=r.id)
  AND NOT EXISTS(SELECT FROM local_role_people x WHERE x.role_id=r.id AND x.principal_id<>p.id);

-- A person can have several local registrations. Each edge uses exactly
-- one protocol's key. Only an actual shared principal can connect them.
CREATE OR REPLACE VIEW oe_review_account_edges AS
SELECT source.principal_id AS person,peer.principal_id AS linked
FROM oe_oidc_bindings source JOIN oe_oidc_bindings peer
  ON peer.issuer=source.issuer COLLATE "C" AND peer.subject=source.subject COLLATE "C"
WHERE peer.principal_id<>source.principal_id
UNION ALL
SELECT source.principal_id,peer.principal_id
FROM oe_review_saml_accounts source JOIN oe_review_saml_accounts peer USING(fingerprint)
WHERE peer.principal_id<>source.principal_id;

CREATE OR REPLACE FUNCTION oe_review_accounts(person uuid)
RETURNS TABLE(id uuid) LANGUAGE sql STABLE ROWS 1 AS $$
    WITH RECURSIVE linked(account) AS (
        SELECT person
        UNION
        SELECT edges.linked
        FROM linked JOIN oe_review_account_edges edges ON edges.person=linked.account
    )
    SELECT account FROM linked
$$;

-- Check against live appointments rather than trusting a rendered card.
CREATE OR REPLACE VIEW oe_access_review_state AS
-- Preserve the order of the original view's columns during an in-place upgrade.
SELECT a.seq,a.id,a.role_id,a.role_revision,a.role_label,a.permissions,a.prior_expiry,
       a.subject_id,a.subject_revision,a.owner_id,a.owner_revision,a.reviewer_id,
       a.reviewer_revision,a.account_revision,a.license_id,a.license_revision,
       a.stream_epoch,a.purpose,a.reference,a.opened_at,a.deadline,a.limit_until,
       a.outcome,a.decided_at,a.decided_by,a.evidence,
       subject.name AS subject,owner.name AS owner,reviewer.name AS reviewer,
       CASE WHEN a.outcome IS NOT NULL THEN a.outcome
            WHEN a.deadline<=clock_timestamp() THEN 'expired'
            WHEN scope.invalid_reason IS NOT NULL THEN 'stale'
            WHEN a.starts_at>clock_timestamp() THEN 'scheduled'
            ELSE 'pending' END AS status,
       a.campaign_id,a.starts_at,scope.invalid_reason
FROM oe_access_reviews a
JOIN principals subject ON subject.id=a.subject_id
JOIN principals owner ON owner.id=a.owner_id
JOIN principals reviewer ON reviewer.id=a.reviewer_id
LEFT JOIN local_passkey_accounts k ON k.principal_id=reviewer.id
LEFT JOIN oe_reviewable_grants g ON g.id=a.role_id AND g.revision=a.role_revision
    AND g.subject_id=a.subject_id AND g.subject_revision=a.subject_revision
    AND g.label=a.role_label AND g.permissions=a.permissions
    AND g.expires_at IS NOT DISTINCT FROM a.prior_expiry
CROSS JOIN LATERAL (
    SELECT CASE
        WHEN NOT EXISTS(SELECT FROM oe_audit_retention t
              WHERE t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch)
          THEN 'recovery_changed'
        WHEN NOT owner.enabled OR owner.kind<>'admin' OR owner.identity_revision<>a.owner_revision
          THEN 'owner_changed'
        WHEN NOT reviewer.enabled OR reviewer.kind<>'employee'
          OR reviewer.identity_revision<>a.reviewer_revision
          OR k.revision IS DISTINCT FROM a.account_revision OR k.suspended
          OR NOT EXISTS(SELECT FROM local_passkeys WHERE principal_id=a.reviewer_id)
          OR EXISTS(SELECT FROM oe_review_accounts(a.subject_id) linked WHERE linked.id=a.reviewer_id)
          THEN 'reviewer_changed'
        WHEN g.id IS NULL THEN 'appointment_changed'
    END AS invalid_reason
) scope;
