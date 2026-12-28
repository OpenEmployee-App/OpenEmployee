CREATE TABLE IF NOT EXISTS oe_role_rollouts (
    id uuid PRIMARY KEY,
    approved_by uuid NOT NULL REFERENCES principals(id),
    approved_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    rollback_of uuid REFERENCES oe_role_rollouts(id),
    applied_by uuid REFERENCES principals(id),
    applied_at timestamptz,
    CHECK (expires_at > approved_at),
    CHECK ((applied_by IS NULL) = (applied_at IS NULL))
);

CREATE TABLE IF NOT EXISTS oe_role_rollout_seats (
    rollout_id uuid NOT NULL REFERENCES oe_role_rollouts(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    role text NOT NULL,
    from_digest text NOT NULL,
    to_digest text NOT NULL,
    policy_revision bigint NOT NULL,
    initial_release boolean NOT NULL,
    PRIMARY KEY (rollout_id, seat_id),
    FOREIGN KEY (role,from_digest) REFERENCES role_versions(role,digest),
    FOREIGN KEY (role,to_digest) REFERENCES role_versions(role,digest)
);

CREATE INDEX IF NOT EXISTS oe_role_rollouts_recent ON oe_role_rollouts(approved_at DESC,id DESC);

-- Prior decisions remain readable. Never infer the signed term for an old
-- approval, and never let a restored copy of a decision authorize a change.
CREATE TABLE IF NOT EXISTS oe_role_release_grants (
    rollout_id uuid PRIMARY KEY REFERENCES oe_role_rollouts(id),
    license_id uuid NOT NULL,
    license_revision bigint NOT NULL CHECK (license_revision > 0),
    withdrawn_at timestamptz
);

-- One refusal per applying administrator and invalidated signoff. The key
-- is private retry state; it is not an identifier for the audit stream.
CREATE TABLE IF NOT EXISTS oe_role_rollout_denials (
    fingerprint bytea PRIMARY KEY CHECK(octet_length(fingerprint)=32)
);
