-- One exact, two-sided authorization. Never substitute a human requester
-- for the source worker, and never reuse a child as another dispatch slot.
CREATE TABLE peer_delegations (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL CHECK (task_revision > 0),
    commitment_id uuid NOT NULL REFERENCES commitments(id),
    source_seat uuid NOT NULL REFERENCES seats(id),
    source_principal uuid NOT NULL REFERENCES principals(id),
    source_owner uuid NOT NULL REFERENCES principals(id),
    source_role text NOT NULL,
    source_policy bigint NOT NULL,
    destination uuid NOT NULL REFERENCES seats(id),
    recipient_principal uuid NOT NULL REFERENCES principals(id),
    recipient_owner uuid REFERENCES principals(id),
    recipient_role text NOT NULL,
    recipient_policy bigint NOT NULL,
    offer jsonb NOT NULL,
    digest text NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    acceptance jsonb,
    grant_id uuid REFERENCES grants(id),
    accepted_at timestamptz,
    child_id uuid UNIQUE REFERENCES tasks(id),
    delegated_at timestamptz,
    verified_at timestamptz,
    revoked_by uuid REFERENCES principals(id),
    revoked_at timestamptz,
    CHECK (source_seat <> destination AND source_principal <> recipient_principal),
    CHECK (recipient_owner IS DISTINCT FROM source_owner),
    CHECK (num_nonnulls(acceptance,grant_id,recipient_owner,accepted_at) IN (0,4)),
    CHECK ((child_id IS NULL) = (delegated_at IS NULL)),
    CHECK (child_id IS NULL OR accepted_at IS NOT NULL),
    CHECK (verified_at IS NULL OR child_id IS NOT NULL),
    CHECK ((revoked_by IS NULL) = (revoked_at IS NULL))
);
CREATE UNIQUE INDEX peer_slot ON peer_delegations(task_id,task_revision)
    WHERE revoked_at IS NULL OR child_id IS NOT NULL;
CREATE INDEX peer_receiver ON peer_delegations(destination,id);
CREATE INDEX peer_source ON peer_delegations(source_seat,id);
CREATE INDEX task_children ON tasks(parent_id,id) WHERE parent_id IS NOT NULL;
CREATE INDEX task_open_capacity ON tasks(seat_id) WHERE state NOT IN ('done','canceled','closed');
