-- Keep references to every model input, even if the answer cites only one.
-- The employee's question and generated answer are not part of this history.
CREATE TABLE knowledge_evidence (
    id uuid PRIMARY KEY,
    principal_id uuid NOT NULL REFERENCES principals(id),
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    count smallint NOT NULL CHECK(count BETWEEN 1 AND 24)
);
CREATE TABLE knowledge_dependencies (
    evidence_id uuid REFERENCES knowledge_evidence(id) ON DELETE CASCADE,
    position smallint NOT NULL,
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    binding uuid NOT NULL,
    generation bigint NOT NULL,
    digest text NOT NULL,
    PRIMARY KEY(evidence_id, position),
    UNIQUE(evidence_id,citation_id)
);
CREATE INDEX knowledge_title_exact ON knowledge_revisions(lower(title));
