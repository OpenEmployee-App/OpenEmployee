-- Keep dependency identifiers even after an upstream tombstone. Deleting or
-- retiring a source must never accidentally waive a visibility requirement.
CREATE TABLE task_knowledge_dependencies (
    task_id uuid NOT NULL REFERENCES tasks(id),
    citation_id uuid NOT NULL,
    principal_id uuid NOT NULL REFERENCES principals(id),
    collection_id uuid NOT NULL,
    revision bigint NOT NULL,
    digest text NOT NULL,
    binding uuid NOT NULL,
    generation bigint NOT NULL,
    pinned_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(task_id,citation_id,principal_id)
);

-- A reviewer or recipient must have their own current access to every exact
-- revision. A seat's binding is not a transferable permission.
CREATE FUNCTION task_knowledge_readable(work uuid, viewer uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS(
        SELECT 1 FROM task_knowledge_dependencies d
        WHERE d.task_id=work AND NOT EXISTS(
            SELECT 1 FROM readable_passages p WHERE p.principal_id=viewer
                AND p.citation_id=d.citation_id AND p.collection_id=d.collection_id
                AND p.revision=d.revision AND p.digest=d.digest
        )
    )
$$;

-- Every planning pass contributes to the dependency set. A new owner must
-- independently bind the same evidence before acting on earlier work.
CREATE FUNCTION task_knowledge_current(work uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT NOT EXISTS(
        SELECT 1 FROM task_knowledge_dependencies d
        WHERE d.task_id=work AND NOT EXISTS(
            SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id
            JOIN task_knowledge_dependencies own ON own.task_id=t.id AND own.principal_id=s.principal_id
                AND own.citation_id=d.citation_id AND own.collection_id=d.collection_id
                AND own.revision=d.revision AND own.digest=d.digest
            JOIN readable_passages p ON p.principal_id=own.principal_id AND p.citation_id=own.citation_id
                AND p.collection_id=own.collection_id AND p.revision=own.revision AND p.digest=own.digest
                AND p.binding=own.binding AND p.generation=own.generation
            WHERE t.id=work
        )
    )
$$;
