-- Only concurrent reads need ordering. Losing pending state after a crash
-- rejects the late response; no stored item name, report or grant is needed.
CREATE UNLOGGED TABLE knowledge_pending_personal_reads (
    scope_digest text PRIMARY KEY,
    nonce uuid NOT NULL,
    expires_at timestamptz NOT NULL
);
CREATE INDEX knowledge_personal_read_expiry ON knowledge_pending_personal_reads(expires_at);
