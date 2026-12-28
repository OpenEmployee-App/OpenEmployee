-- A local collection is an explicit publication. Source-synchronized objects
-- additionally require a current upstream entitlement. No admin bypass.
CREATE TABLE knowledge_collections (
    id uuid PRIMARY KEY,
    label text NOT NULL CHECK (length(label) BETWEEN 1 AND 160),
    owner_id uuid NOT NULL REFERENCES principals(id),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    generation bigint NOT NULL DEFAULT 1,
    paused boolean NOT NULL DEFAULT false,
    origin text NOT NULL CHECK(origin IN ('published','synchronized','live')),
    connection_id uuid REFERENCES connections(id),
    external_id text,
    CHECK ((origin='published')=(connection_id IS NULL)),
    CHECK ((connection_id IS NULL)=(external_id IS NULL)),
    UNIQUE(connection_id,external_id)
);

CREATE TABLE knowledge_members (
    collection_id uuid REFERENCES knowledge_collections(id),
    principal_id uuid REFERENCES principals(id),
    can_publish boolean NOT NULL DEFAULT false,
    can_delegate boolean NOT NULL DEFAULT false,
    expires_at timestamptz,
    binding uuid NOT NULL UNIQUE,
    PRIMARY KEY(collection_id,principal_id)
);
CREATE INDEX knowledge_by_reader ON knowledge_members(principal_id,collection_id);

CREATE TABLE knowledge_objects (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    external_id text NOT NULL,
    revision bigint NOT NULL DEFAULT 0,
    removed boolean NOT NULL DEFAULT false,
    UNIQUE(collection_id,external_id)
);
CREATE TABLE knowledge_revisions (
    object_id uuid REFERENCES knowledge_objects(id),
    revision bigint NOT NULL,
    source_revision text NOT NULL,
    digest text NOT NULL,
    title text NOT NULL,
    url text,
    observed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    effective_from timestamptz,
    effective_until timestamptz,
    authority text NOT NULL CHECK(authority IN ('reference','procedure','record','communication')),
    PRIMARY KEY(object_id,revision),
    UNIQUE(object_id, source_revision),
    CHECK (effective_until IS NULL OR effective_from IS NULL OR effective_until>effective_from)
);
CREATE TABLE knowledge_passages (
    id uuid PRIMARY KEY,
    object_id uuid NOT NULL,
    revision bigint NOT NULL,
    ordinal integer NOT NULL,
    locator text NOT NULL,
    content text NOT NULL,
    lexemes tsvector NOT NULL,
    UNIQUE(object_id,revision,ordinal),
    FOREIGN KEY(object_id,revision) REFERENCES knowledge_revisions ON DELETE CASCADE
);
CREATE INDEX knowledge_terms ON knowledge_passages USING gin (lexemes);
CREATE INDEX knowledge_external_ids ON knowledge_objects (lower(external_id)) WHERE NOT removed;
CREATE TABLE knowledge_object_rights (
    object_id uuid REFERENCES knowledge_objects(id),
    principal_id uuid REFERENCES principals(id),
    revision bigint NOT NULL,
    checked_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    PRIMARY KEY(object_id,principal_id),
    CHECK(expires_at <= checked_at + interval '5 minutes')
);

CREATE VIEW readable_passages AS
SELECT m.principal_id, m.binding, c.id AS collection_id,c.generation,c.origin,c.connection_id,
    o.id AS object_id,o.external_id,r.revision,r.source_revision,r.title,r.authority,r.url,
    r.observed_at,r.effective_from,r.effective_until,r.digest,
    p.id AS citation_id,p.ordinal,p.locator,p.content,p.lexemes
FROM knowledge_members m JOIN principals a ON a.id=m.principal_id AND a.enabled
JOIN knowledge_collections c ON c.id=m.collection_id AND NOT c.paused
JOIN knowledge_objects o ON o.collection_id=c.id AND NOT o.removed
JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision
WHERE (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
 AND (r.effective_from IS NULL OR r.effective_from<=statement_timestamp())
 AND (r.effective_until IS NULL OR r.effective_until>statement_timestamp())
 AND (c.origin='published' OR (c.origin='synchronized' AND EXISTS(
    SELECT 1 FROM knowledge_object_rights g JOIN connections k ON k.id=c.connection_id
    WHERE g.object_id=o.id AND g.revision=o.revision AND g.principal_id=m.principal_id
      AND g.expires_at>statement_timestamp() AND k.enabled)));

CREATE TABLE knowledge_queries (
    id uuid PRIMARY KEY,
    principal_id uuid NOT NULL REFERENCES principals(id),
    collection_id uuid REFERENCES knowledge_collections(id),
    at timestamptz NOT NULL DEFAULT clock_timestamp(),
    hits integer NOT NULL,
    elapsed_ms bigint NOT NULL
);
CREATE INDEX knowledge_queries_by_principal ON knowledge_queries(principal_id,at DESC);

CREATE TABLE knowledge_publishers (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    label text NOT NULL,
    digest bytea NOT NULL UNIQUE,
    issued_by uuid NOT NULL REFERENCES principals(id),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz,
    last_used timestamptz
);
