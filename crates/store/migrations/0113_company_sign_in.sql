-- SAML is an authentication method, not an upstream personal access grant.
-- Keep verified_employee_sessions and OIDC-bound passkeys independent.
ALTER TABLE sessions DROP CONSTRAINT sessions_proof_kind_check,
    ADD CONSTRAINT sessions_proof_kind_check CHECK (proof_kind IN ('chat','oidc','saml'));
