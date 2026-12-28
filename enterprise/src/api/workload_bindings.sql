-- Local registration only: no token, signing material, provider consent,
-- or connection credential is ever stored in a workload review.
CREATE TABLE IF NOT EXISTS oe_workload_bindings (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    binding_id uuid NOT NULL REFERENCES eligible_bindings(id),
    tenant_id uuid NOT NULL,
    client_id uuid NOT NULL,
    owner_id uuid NOT NULL REFERENCES principals(id),
    registration jsonb NOT NULL,
    digest text NOT NULL CHECK(length(digest)=64),
    expires_at timestamptz NOT NULL,
    reviewed_at timestamptz,
    withdrawn_by uuid REFERENCES principals(id),
    withdrawn_at timestamptz,
    CHECK((withdrawn_by IS NULL)=(withdrawn_at IS NULL)),
    CHECK(reviewed_at IS NULL OR reviewed_at<expires_at)
);
-- A replacement requires explicit withdrawal, including after lapse or restore.
CREATE UNIQUE INDEX IF NOT EXISTS oe_workload_seat ON oe_workload_bindings(seat_id)
    WHERE withdrawn_at IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS oe_workload_app ON oe_workload_bindings(tenant_id,client_id)
    WHERE withdrawn_at IS NULL;
