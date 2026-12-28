-- A passage ID already identifies an immutable object, revision and ordinal.
-- Retain the historical decision even when a new publication ends its use.
CREATE TABLE knowledge_precedence (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    owner_id uuid NOT NULL REFERENCES principals(id),
    governing uuid NOT NULL REFERENCES knowledge_passages(id),
    alternative uuid NOT NULL REFERENCES knowledge_passages(id),
    confirmed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    valid_until timestamptz,
    ended_at timestamptz,
    end_reason text CHECK (end_reason IN ('withdrawn','source_changed','expired','owner_disabled')),
    CHECK (governing <> alternative),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
);
CREATE UNIQUE INDEX knowledge_governing_active ON knowledge_precedence(governing) WHERE ended_at IS NULL;
CREATE UNIQUE INDEX knowledge_alternative_active ON knowledge_precedence(alternative) WHERE ended_at IS NULL;
CREATE INDEX knowledge_precedence_history ON knowledge_precedence(collection_id,confirmed_at DESC,id);

-- Serialize decisions and publications on the collection. End rather than
-- retarget a decision even if the new version has identical text.
CREATE FUNCTION end_changed_precedence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE knowledge_precedence d SET ended_at=clock_timestamp(),end_reason='source_changed'
    WHERE d.ended_at IS NULL AND d.collection_id=OLD.collection_id AND EXISTS(
        SELECT 1 FROM knowledge_passages p WHERE p.object_id=OLD.id AND p.revision=OLD.revision
          AND p.id IN (d.governing,d.alternative));
    IF FOUND THEN
        UPDATE knowledge_collections SET generation=generation+1 WHERE id=OLD.collection_id;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER end_changed_precedence AFTER UPDATE OF revision,removed ON knowledge_objects
    FOR EACH ROW WHEN (OLD.revision>0 AND (NEW.revision<>OLD.revision OR NEW.removed<>OLD.removed))
    EXECUTE FUNCTION end_changed_precedence();

CREATE FUNCTION end_disabled_precedence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    WITH ended AS (
        UPDATE knowledge_precedence SET ended_at=clock_timestamp(),end_reason='owner_disabled'
        WHERE owner_id=OLD.id AND ended_at IS NULL RETURNING collection_id
    ) UPDATE knowledge_collections SET generation=generation+1 WHERE id IN (SELECT collection_id FROM ended);
    RETURN NEW;
END $$;
CREATE TRIGGER end_disabled_precedence AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled) EXECUTE FUNCTION end_disabled_precedence();

-- Retain every existing ACL condition in the original view. Only a local
-- publication can have a peer; both passages must be readable by this viewer.
ALTER VIEW readable_passages RENAME TO authorized_source_passages;
CREATE VIEW readable_passages AS
SELECT p.*,
    CASE WHEN p.origin='published' THEN (
        SELECT jsonb_build_object(
            'decision_id',d.id,
            'status',CASE WHEN d.governing=p.citation_id THEN 'governing' ELSE 'superseded' END,
            'peer',other.citation_id,'confirmed_at',d.confirmed_at,'valid_until',d.valid_until)
        FROM knowledge_precedence d
        JOIN authorized_source_passages other ON other.principal_id=p.principal_id
          AND other.collection_id=p.collection_id
          AND other.citation_id=CASE WHEN d.governing=p.citation_id THEN d.alternative ELSE d.governing END
        WHERE d.collection_id=p.collection_id AND d.ended_at IS NULL
          AND (d.valid_until IS NULL OR d.valid_until>statement_timestamp())
          AND (d.governing=p.citation_id OR d.alternative=p.citation_id)
    ) END AS precedence
FROM authorized_source_passages p;

-- A clock boundary can end precedence without any application write.
ALTER TABLE knowledge_dependencies ADD COLUMN precedence_id uuid REFERENCES knowledge_precedence(id);
ALTER TABLE task_knowledge_dependencies ADD COLUMN precedence_id uuid REFERENCES knowledge_precedence(id);

CREATE OR REPLACE FUNCTION task_knowledge_readable(work uuid, viewer uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS(
        SELECT 1 FROM task_knowledge_dependencies d
        WHERE d.task_id=work AND NOT EXISTS(
            SELECT 1 FROM readable_passages p WHERE p.principal_id=viewer
                AND p.citation_id=d.citation_id AND p.collection_id=d.collection_id
                AND p.revision=d.revision AND p.digest=d.digest
                AND d.precedence_id IS NOT DISTINCT FROM (p.precedence->>'decision_id')::uuid
        )
    )
$$;

CREATE OR REPLACE FUNCTION task_knowledge_current(work uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS(
        SELECT 1 FROM task_knowledge_dependencies d
        WHERE d.task_id=work AND NOT EXISTS(
            SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id
            JOIN task_knowledge_dependencies own ON own.task_id=t.id AND own.principal_id=s.principal_id
                AND own.citation_id=d.citation_id AND own.collection_id=d.collection_id
                AND own.revision=d.revision AND own.digest=d.digest
                AND own.precedence_id IS NOT DISTINCT FROM d.precedence_id
            JOIN readable_passages p ON p.principal_id=own.principal_id AND p.citation_id=own.citation_id
                AND p.collection_id=own.collection_id AND p.revision=own.revision AND p.digest=own.digest
                AND p.binding=own.binding AND p.generation=own.generation
                AND own.precedence_id IS NOT DISTINCT FROM (p.precedence->>'decision_id')::uuid
            WHERE t.id=work
        )
    )
$$;
