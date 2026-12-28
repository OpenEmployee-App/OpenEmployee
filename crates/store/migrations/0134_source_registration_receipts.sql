-- Keep the request reserved even if the original source is later removed.
-- Settings and the sealed index credential remain on the source only.
CREATE TABLE source_registration_receipts (
    actor_id uuid NOT NULL REFERENCES principals(id),
    request_id uuid NOT NULL,
    connection_id uuid UNIQUE REFERENCES knowledge_sources(connection_id) ON DELETE SET NULL,
    PRIMARY KEY (actor_id, request_id)
);
