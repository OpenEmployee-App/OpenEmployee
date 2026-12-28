-- The connection is approved once. The scan credential may index bytes but
-- is never reused to answer a person or seat's question.
CREATE TABLE knowledge_sources (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    owner_id uuid NOT NULL REFERENCES principals(id),
    anonymous boolean NOT NULL DEFAULT false,
    index_secret bytea,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE knowledge_identities (
    id uuid PRIMARY KEY,
    connection_id uuid NOT NULL REFERENCES knowledge_sources(connection_id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    subject text NOT NULL,
    secret bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz
);
CREATE UNIQUE INDEX knowledge_active_subject ON knowledge_identities(connection_id,principal_id) WHERE revoked_at IS NULL;

CREATE TABLE knowledge_sync (
    collection_id uuid PRIMARY KEY REFERENCES knowledge_collections(id),
    scan_id uuid NOT NULL DEFAULT gen_random_uuid(),
    cursor_secret bytea,
    lease_id uuid,
    lease_until timestamptz,
    pages integer NOT NULL DEFAULT 0,
    failures integer NOT NULL DEFAULT 0,
    state text NOT NULL DEFAULT 'initial',
    due_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at timestamptz,
    CHECK ((lease_id IS NULL) = (lease_until IS NULL))
);
CREATE INDEX knowledge_sync_due ON knowledge_sync (due_at);
ALTER TABLE knowledge_objects ADD COLUMN last_scan uuid;

CREATE FUNCTION knowledge_revoke() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        UPDATE knowledge_identities SET revoked_at=clock_timestamp(),secret=''::bytea
            WHERE principal_id=NEW.id AND revoked_at IS NULL;
        UPDATE knowledge_publishers SET revoked_at=clock_timestamp()
            WHERE issued_by=NEW.id AND revoked_at IS NULL;
        DELETE FROM knowledge_object_rights WHERE principal_id=NEW.id;
        UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=NEW.id AND revoked_at IS NULL;
        DELETE FROM knowledge_challenges WHERE principal_id=NEW.id;
    ELSE
        UPDATE knowledge_identities SET revoked_at=clock_timestamp(),secret=''::bytea
            WHERE connection_id=NEW.id AND revoked_at IS NULL;
        UPDATE knowledge_sources SET index_secret=NULL WHERE connection_id=NEW.id;
        UPDATE knowledge_collections SET paused=true,generation=generation+1 WHERE connection_id=NEW.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER knowledge_departure AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION knowledge_revoke();
CREATE TRIGGER knowledge_disconnection AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION knowledge_revoke();
