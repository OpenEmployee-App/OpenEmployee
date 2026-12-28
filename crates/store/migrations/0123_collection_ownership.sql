-- Offers attest to two existing local grants, never to source credentials.
-- Keep original references after a grant is replaced or the owner departs.
CREATE TABLE knowledge_ownership_offers (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    generation bigint NOT NULL CHECK (generation > 0),
    owner_id uuid NOT NULL REFERENCES principals(id),
    recipient_id uuid NOT NULL REFERENCES principals(id),
    owner_session uuid NOT NULL,
    owner_binding uuid NOT NULL,
    recipient_binding uuid NOT NULL,
    owner_profile text NOT NULL CHECK (length(owner_profile)=64),
    selection text NOT NULL CHECK (length(selection)=64),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL,
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','accepted','declined','canceled','invalidated')),
    ended_at timestamptz,
    CHECK (owner_id<>recipient_id AND owner_binding<>recipient_binding),
    CHECK (expires_at<=created_at+interval '15 minutes'),
    CHECK ((ended_at IS NULL)=(state='pending'))
);
CREATE UNIQUE INDEX knowledge_one_open_offer ON knowledge_ownership_offers(collection_id)
    WHERE state='pending';

-- Logout, passkey revocation and restore all end sessions. An offer is
-- tied to the original sign-in, even after a new one is established.
CREATE INDEX knowledge_offering_session ON knowledge_ownership_offers(owner_session)
    WHERE state='pending';
CREATE FUNCTION end_knowledge_offering_session() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE knowledge_ownership_offers SET state='invalidated',ended_at=clock_timestamp()
        WHERE owner_session=OLD.session_id AND state='pending';
    RETURN NEW;
END
$$;
CREATE TRIGGER end_knowledge_offering_session AFTER UPDATE OF revoked_at ON sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION end_knowledge_offering_session();

ALTER TABLE knowledge_precedence DROP CONSTRAINT knowledge_precedence_end_reason_check,
    ADD CONSTRAINT knowledge_precedence_end_reason_check CHECK (
        end_reason IN ('withdrawn','source_changed','expired','owner_disabled','owner_changed'));
