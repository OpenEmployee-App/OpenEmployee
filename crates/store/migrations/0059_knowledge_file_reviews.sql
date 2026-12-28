-- Raw uploads are never written to this table. Only the submitting
-- publisher may review the bounded text before publication.
CREATE TABLE knowledge_file_reviews (
    id uuid PRIMARY KEY,
    collection_id uuid NOT NULL REFERENCES knowledge_collections(id),
    editor_id uuid NOT NULL REFERENCES principals(id),
    request_id uuid NOT NULL,
    binding uuid NOT NULL,
    generation bigint NOT NULL,
    input_digest text NOT NULL,
    digest text NOT NULL,
    metadata jsonb NOT NULL,
    extraction jsonb,
    publication jsonb,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '24 hours',
    UNIQUE(editor_id,request_id),
    CHECK ((publication IS NULL) <> (extraction IS NULL))
);
CREATE INDEX file_review_expiry ON knowledge_file_reviews(expires_at,id);
CREATE TABLE knowledge_file_provenance (
    object_id uuid NOT NULL,
    revision bigint NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    file_digest text NOT NULL,
    review_digest text NOT NULL,
    format text NOT NULL,
    byte_count bigint NOT NULL,
    warnings jsonb NOT NULL,
    locators jsonb NOT NULL,
    PRIMARY KEY(object_id,revision),
    FOREIGN KEY(object_id,revision) REFERENCES knowledge_revisions(object_id,revision) ON DELETE CASCADE
);
