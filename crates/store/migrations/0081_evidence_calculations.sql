-- References and commitments only. Access to the underlying figures is
-- checked again before confirming a calculation and before opening its proof.
CREATE TABLE knowledge_calculations (
    id uuid PRIMARY KEY,
    principal_id uuid NOT NULL REFERENCES principals(id),
    specification jsonb NOT NULL,
    proposal_digest text NOT NULL,
    expires_at timestamptz NOT NULL,
    approved_at timestamptz,
    receipt_digest text,
    CHECK ((approved_at IS NULL) = (receipt_digest IS NULL)),
    CHECK (approved_at IS NULL OR approved_at < expires_at)
);
CREATE INDEX knowledge_calculations_owner ON knowledge_calculations(principal_id,approved_at DESC,id);
CREATE INDEX knowledge_calculations_open ON knowledge_calculations(expires_at) WHERE approved_at IS NULL;
