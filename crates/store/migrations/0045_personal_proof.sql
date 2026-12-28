-- Local sessions (including ones created by a company administrator) carry
-- no independent proof of the employee's identity.
ALTER TABLE sessions ADD COLUMN session_id uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    ADD COLUMN proof_kind text CHECK (proof_kind IN ('chat','oidc')),
    ADD COLUMN proof_connection uuid REFERENCES connections(id),
    ADD COLUMN proof_actor text,
    ADD COLUMN proof_realm text,
    ADD CONSTRAINT chat_proof_fields CHECK(
        (proof_kind IS NOT DISTINCT FROM 'chat') =
        (proof_connection IS NOT NULL AND proof_actor IS NOT NULL AND proof_realm IS NOT NULL)
    );

CREATE TABLE knowledge_challenges (
    connection_id uuid NOT NULL REFERENCES connections(id),
    event_digest bytea NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    realm text NOT NULL,
    external_actor text NOT NULL,
    secret_digest bytea UNIQUE NOT NULL,
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    PRIMARY KEY(connection_id,event_digest)
);

CREATE VIEW verified_employee_sessions AS
SELECT s.principal_id,s.session_id,s.expires_at FROM sessions s
JOIN principals p ON p.id=s.principal_id AND p.enabled AND p.kind IN ('admin','employee')
WHERE s.revoked_at IS NULL AND s.expires_at>statement_timestamp() AND (
    s.proof_kind='oidc' OR (s.proof_kind='chat' AND EXISTS(
       SELECT 1 FROM chat_actor_directory a JOIN connections c ON c.id=a.connection_id AND c.enabled
       WHERE a.connection_id=s.proof_connection AND c.provider=a.provider
       AND a.external_actor=s.proof_actor AND a.realm=s.proof_realm AND a.employee_id=p.id
    )));
CREATE INDEX knowledge_challenge_expiry ON knowledge_challenges(expires_at);
