-- Review only the selected role/group assignment. All three inboxes use
-- one sequence so a cursor never skips an appointment of another kind.
CREATE TABLE IF NOT EXISTS oe_group_role_reviews (
    seq bigint PRIMARY KEY DEFAULT nextval(pg_get_serial_sequence('oe_access_reviews','seq')::regclass),
    id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    group_id uuid NOT NULL REFERENCES local_groups(id),
    group_revision bigint NOT NULL,
    group_label text NOT NULL,
    role_id uuid NOT NULL REFERENCES local_roles(id),
    role_revision bigint NOT NULL,
    role_label text NOT NULL,
    permissions text[] NOT NULL,
    prior_expiry timestamptz,
    audience bytea NOT NULL,
    member_count bigint NOT NULL CHECK(member_count>0),
    retained_count bigint NOT NULL CHECK(retained_count BETWEEN 0 AND member_count),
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
    CHECK(owner_id<>reviewer_id),
    CHECK(prior_expiry IS NULL OR deadline<=prior_expiry),
    CHECK((outcome IS NULL AND decided_at IS NULL AND decided_by IS NULL AND evidence IS NULL)
       OR (outcome IS NOT NULL AND decided_at IS NOT NULL AND decided_by IS NOT NULL AND evidence IS NOT NULL
           AND decided_by=CASE WHEN outcome='withdrawn' THEN owner_id ELSE reviewer_id END))
);
CREATE INDEX IF NOT EXISTS oe_group_role_appointments ON oe_group_role_reviews(role_id,group_id) WHERE outcome IS NULL;
CREATE INDEX IF NOT EXISTS oe_group_role_inbox ON oe_group_role_reviews(reviewer_id,seq DESC) WHERE outcome IS NULL;

-- A reviewer must not benefit through any other assignment of this role.
-- Include empty and disabled groups in the fingerprint: briefly adding and
-- removing a reviewer must not make an old appointment current again.
CREATE OR REPLACE VIEW oe_group_role_grants AS
WITH assignments AS (
    SELECT a.role_id,NULL::uuid AS group_id,NULL::bigint AS group_revision,
           p.id,p.identity_revision,p.enabled AND p.kind='employee' AS active
    FROM local_role_people a JOIN principals p ON p.id=a.principal_id
    UNION ALL
    SELECT a.role_id,g.id,g.revision,p.id,p.identity_revision,
           g.enabled AND p.enabled AND p.kind='employee'
    FROM local_role_groups a JOIN local_groups g ON g.id=a.group_id
    LEFT JOIN local_group_members m ON m.group_id=g.id
    LEFT JOIN principals p ON p.id=m.principal_id
), holders AS (
    SELECT role_id,
           array_agg(DISTINCT id) FILTER(WHERE active) AS members,
           sha256(convert_to(jsonb_agg(jsonb_build_array(group_id,group_revision,id,identity_revision,active)
                    ORDER BY group_id,id)::text,'UTF8')) AS audience
    FROM assignments GROUP BY role_id
), grants AS (
    SELECT *, count(*) FILTER(WHERE active) OVER(PARTITION BY role_id,id) AS paths
    FROM assignments
), rosters AS (
    SELECT role_id,group_id,count(*) AS member_count,count(*) FILTER(WHERE paths>1) AS retained_count
    FROM grants WHERE group_id IS NOT NULL GROUP BY role_id,group_id
    HAVING bool_and(active IS TRUE)
)
SELECT r.id AS role_id,r.revision AS role_revision,r.label AS role_label,
       r.permissions,r.expires_at AS prior_expiry,
       g.id AS group_id,g.label AS group_label,g.revision AS group_revision,
       v.member_count,v.retained_count,h.members,h.audience
FROM rosters v JOIN holders h USING(role_id)
JOIN local_roles r ON r.id=v.role_id AND r.enabled AND cardinality(r.permissions)>0
                  AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())
JOIN local_groups g ON g.id=v.group_id AND g.enabled;

CREATE OR REPLACE VIEW oe_group_role_review_state AS
SELECT a.*,o.name AS owner,r.name AS reviewer,
    CASE WHEN a.outcome IS NOT NULL THEN a.outcome
         WHEN a.deadline<=clock_timestamp() THEN 'expired'
         WHEN g.group_id IS NULL OR NOT o.enabled OR o.kind<>'admin' OR o.identity_revision<>a.owner_revision
              OR NOT r.enabled OR r.kind<>'employee' OR r.identity_revision<>a.reviewer_revision
              OR k.revision IS DISTINCT FROM a.account_revision OR k.suspended
              OR NOT EXISTS(SELECT FROM local_passkeys WHERE principal_id=r.id)
              OR EXISTS(SELECT FROM oe_review_accounts(r.id) linked WHERE linked.id=ANY(g.members) OR linked.id=o.id)
              OR EXISTS(SELECT FROM oe_review_accounts(o.id) linked WHERE linked.id=ANY(g.members))
              OR NOT EXISTS(SELECT FROM oe_audit_retention t
                  WHERE t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch)
            THEN 'stale' ELSE 'pending' END AS status
FROM oe_group_role_reviews a
JOIN principals o ON o.id=a.owner_id JOIN principals r ON r.id=a.reviewer_id
LEFT JOIN local_passkey_accounts k ON k.principal_id=r.id
LEFT JOIN oe_group_role_grants g ON g.role_id=a.role_id AND g.group_id=a.group_id
    AND g.role_revision=a.role_revision AND g.group_revision=a.group_revision
    AND g.role_label=a.role_label AND g.group_label=a.group_label
    AND g.permissions=a.permissions AND g.prior_expiry IS NOT DISTINCT FROM a.prior_expiry
    AND g.audience=a.audience AND g.member_count=a.member_count AND g.retained_count=a.retained_count;
