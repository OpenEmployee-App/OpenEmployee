-- Overlapping search passages cannot be joined to recover an exact source.
-- Only local, editable text receives this current-revision projection.
CREATE TABLE knowledge_editable_text (
    object_id uuid PRIMARY KEY,
    revision bigint NOT NULL,
    document jsonb NOT NULL,
    FOREIGN KEY(object_id,revision) REFERENCES knowledge_revisions ON DELETE CASCADE
);
CREATE FUNCTION retire_editable_text() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_editable_text WHERE object_id=OLD.id;
    RETURN NEW;
END $$;
CREATE TRIGGER retire_editable_text AFTER UPDATE OF revision,removed ON knowledge_objects
    FOR EACH ROW WHEN (NEW.removed OR NEW.revision<>OLD.revision)
    EXECUTE FUNCTION retire_editable_text();

-- An immutable suggestion is addressed by the caller's request UUID.
-- Approval and the corresponding new publication share one transaction.
CREATE TABLE knowledge_corrections (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    handbook_id uuid NOT NULL REFERENCES seat_handbook_versions(id),
    proposed_by uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '7 days',
    scope jsonb NOT NULL,
    change jsonb NOT NULL,
    digest text NOT NULL CHECK(length(digest)=64),
    state text NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','published','dismissed')),
    decided_at timestamptz,
    decided_by uuid REFERENCES principals(id),
    publication jsonb,
    routine_id uuid,
    CHECK((state='published')=(publication IS NOT NULL)),
    CHECK((state='pending')=(decided_by IS NULL)),
    CHECK((state='pending')=(decided_at IS NULL))
);
CREATE INDEX seat_corrections ON knowledge_corrections(seat_id,collection_id,created_at DESC,id DESC);

-- A one-use reference refresh is tied to two exact, independent documents.
-- It can run only when a human next approves the matching handbook term.
CREATE TABLE knowledge_term_rules (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    authorized_by uuid NOT NULL REFERENCES principals(id),
    scope jsonb NOT NULL,
    digest text NOT NULL CHECK(length(digest)=64),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    ended_at timestamptz,
    outcome text CHECK(outcome IN ('applied','revoked','skipped','restored')),
    CHECK((outcome IS NULL)=(ended_at IS NULL))
);
CREATE UNIQUE INDEX active_term_rule ON knowledge_term_rules(seat_id) WHERE ended_at IS NULL;
ALTER TABLE knowledge_corrections ADD FOREIGN KEY(routine_id) REFERENCES knowledge_term_rules(id);
