-- Both the SAML operator command and access-review installation can run first.
CREATE TABLE IF NOT EXISTS oe_saml_bindings (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    idp_entity_id text NOT NULL,
    sp_entity_id text NOT NULL,
    subject text NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    UNIQUE(idp_entity_id,sp_entity_id,subject)
);

-- The active mapping is unique and is deleted on unbind. Keep only a
-- deployment-scoped digest for detecting a later reassignment in reviews.
CREATE TABLE IF NOT EXISTS oe_review_saml_accounts (
    fingerprint bytea NOT NULL CHECK(octet_length(fingerprint)=32),
    principal_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY(fingerprint,principal_id)
);
CREATE INDEX IF NOT EXISTS oe_review_saml_principal ON oe_review_saml_accounts(principal_id);

-- This profile accepts only qualified persistent NameIDs, never aliases
-- supplied by the SP. Omit email-shaped and non-opaque admin inputs too.
CREATE OR REPLACE FUNCTION oe_review_saml_key(issuer text,service text,name_id text)
RETURNS bytea LANGUAGE sql STABLE STRICT AS $$
    SELECT sha256(convert_to(jsonb_build_array('oe-review-saml-v1',id,issuer,service,name_id)::text,'UTF8'))
    FROM company WHERE singleton AND octet_length(name_id) BETWEEN 1 AND 256
      AND name_id !~ '[[:space:][:cntrl:]@]'
$$;

CREATE OR REPLACE FUNCTION oe_remember_saml_account() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO oe_review_saml_accounts(fingerprint,principal_id)
    SELECT key,NEW.principal_id FROM oe_review_saml_key(NEW.idp_entity_id,NEW.sp_entity_id,NEW.subject) key
      WHERE key IS NOT NULL ON CONFLICT DO NOTHING;
    RETURN NULL;
END $$;

-- Serialize the first backfill with binding changes, including older CLI
-- processes. An unbind must not erase a previously established conflict.
DO $$
BEGIN
    IF NOT EXISTS (SELECT FROM pg_trigger WHERE tgrelid='oe_saml_bindings'::regclass
                   AND tgname='oe_saml_review_binding') THEN
        CREATE TRIGGER oe_saml_review_binding AFTER INSERT OR UPDATE ON oe_saml_bindings
            FOR EACH ROW EXECUTE FUNCTION oe_remember_saml_account();
        INSERT INTO oe_review_saml_accounts(fingerprint,principal_id)
        SELECT key,b.principal_id FROM oe_saml_bindings b
        CROSS JOIN LATERAL oe_review_saml_key(b.idp_entity_id,b.sp_entity_id,b.subject) key
        WHERE key IS NOT NULL ON CONFLICT DO NOTHING;
    END IF;
END $$;
