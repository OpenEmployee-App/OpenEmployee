-- Local groups have a separate lifecycle from managed directory grants.
CREATE TABLE local_groups (
    id uuid PRIMARY KEY,
    label text NOT NULL CHECK(length(label) BETWEEN 1 AND 160),
    revision bigint NOT NULL CHECK(revision>0),
    enabled boolean NOT NULL,
    updated_by uuid NOT NULL REFERENCES principals(id),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE local_group_members (
    group_id uuid REFERENCES local_groups(id) ON DELETE CASCADE,
    principal_id uuid REFERENCES principals(id),
    PRIMARY KEY(group_id,principal_id)
);
CREATE INDEX local_group_for_actor ON local_group_members(principal_id,group_id);
CREATE TABLE local_group_requesters (
    group_id uuid REFERENCES local_groups(id) ON DELETE CASCADE,
    seat_id uuid REFERENCES seats(id),
    PRIMARY KEY(group_id,seat_id)
);

-- A group authorizes intake, not access to the seat's drafts or permissions.
CREATE OR REPLACE FUNCTION seat_request_granted(seat uuid, actor uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT EXISTS(SELECT 1 FROM request_allowlist a WHERE a.seat_id=$1 AND a.principal_id=$2)
        OR EXISTS(SELECT 1 FROM managed_request_seats s
            JOIN managed_request_authorities a ON a.id=s.authority_id
            JOIN managed_request_members m ON m.authority_id=a.id
            WHERE s.seat_id=$1 AND m.principal_id=$2 AND a.expires_at>statement_timestamp())
        OR EXISTS(SELECT 1 FROM local_group_requesters r JOIN local_groups g ON g.id=r.group_id AND g.enabled
            JOIN local_group_members m ON m.group_id=g.id JOIN principals p ON p.id=m.principal_id
            WHERE r.seat_id=$1 AND p.id=$2 AND p.enabled AND p.kind='employee')
$$;

CREATE TABLE local_roles (
    id uuid PRIMARY KEY,
    label text NOT NULL CHECK(length(label) BETWEEN 1 AND 160),
    revision bigint NOT NULL CHECK(revision>0),
    enabled boolean NOT NULL,
    permissions text[] NOT NULL,
    expires_at timestamptz,
    updated_by uuid NOT NULL REFERENCES principals(id),
    updated_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE local_role_people (
    role_id uuid REFERENCES local_roles(id) ON DELETE CASCADE,
    principal_id uuid REFERENCES principals(id),
    PRIMARY KEY(role_id,principal_id)
);
CREATE TABLE local_role_groups (
    role_id uuid REFERENCES local_roles(id) ON DELETE CASCADE,
    group_id uuid REFERENCES local_groups(id),
    PRIMARY KEY(role_id,group_id)
);
CREATE VIEW effective_local_permissions AS
    SELECT DISTINCT p.id AS principal_id, unnest(r.permissions) AS permission
    FROM local_roles r JOIN (
        SELECT role_id,principal_id FROM local_role_people
        UNION ALL
        SELECT b.role_id,m.principal_id FROM local_role_groups b
        JOIN local_groups g ON g.id=b.group_id AND g.enabled
        JOIN local_group_members m ON m.group_id=g.id
    ) a ON a.role_id=r.id JOIN principals p ON p.id=a.principal_id AND p.enabled AND p.kind='employee'
    WHERE r.enabled AND (r.expires_at IS NULL OR r.expires_at>statement_timestamp());
