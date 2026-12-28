-- Used by both the stand-alone identity command and the access review API.
CREATE TABLE IF NOT EXISTS oe_oidc_bindings (
    issuer text NOT NULL,
    client_id text NOT NULL,
    subject text NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY(issuer,client_id,subject)
);
CREATE INDEX IF NOT EXISTS oe_oidc_bound_principal ON oe_oidc_bindings(principal_id);
CREATE INDEX IF NOT EXISTS oe_oidc_bound_subject
    ON oe_oidc_bindings(issuer COLLATE "C",subject COLLATE "C",principal_id);
