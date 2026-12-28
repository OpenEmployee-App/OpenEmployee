-- A Drive scan stores one ordinary metadata passage per file. Samples are
-- private derivatives of that exact passage, never published local copies.
ALTER TABLE knowledge_media_calls
    ADD COLUMN source_citation uuid REFERENCES knowledge_passages(id),
    ADD COLUMN source_identity uuid REFERENCES knowledge_identities(id),
    ADD CONSTRAINT media_source_anchor CHECK(source_citation IS NULL OR
        (source_identity IS NOT NULL AND external_id IS NOT NULL));

CREATE INDEX media_calls_by_source ON knowledge_media_calls(source_citation)
    WHERE source_citation IS NOT NULL;

CREATE TABLE knowledge_drive_samples (
    sample_id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    citation_id uuid NOT NULL REFERENCES knowledge_passages(id),
    config_id uuid NOT NULL REFERENCES knowledge_media_config(id),
    ordinal int NOT NULL CHECK(ordinal BETWEEN 0 AND 19),
    description text NOT NULL CHECK(octet_length(description) BETWEEN 1 AND 512),
    source_sha256 text NOT NULL,
    projection_sha256 text NOT NULL,
    locator jsonb NOT NULL,
    embedding real[] NOT NULL CHECK(cardinality(embedding) BETWEEN 2 AND 4096),
    source_truncated boolean NOT NULL,
    UNIQUE(citation_id,config_id,ordinal)
);
CREATE INDEX drive_samples_by_config ON knowledge_drive_samples(config_id,citation_id);

-- Match both kinds of sample through the same reader-authorized passage.
CREATE VIEW knowledge_rankable_media AS
SELECT citation_id AS sample_id,citation_id,config_id,source_sha256,projection_sha256,
       locator,embedding,source_truncated,NULL::text AS description
FROM knowledge_media_segments
UNION ALL
SELECT sample_id,citation_id,config_id,source_sha256,projection_sha256,
       locator,embedding,source_truncated,description
FROM knowledge_drive_samples;

CREATE FUNCTION retire_drive_samples() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_drive_samples s USING knowledge_passages p
        WHERE p.object_id=OLD.id AND p.revision=OLD.revision AND p.id=s.citation_id;
    DELETE FROM knowledge_media_reviews v USING knowledge_media_calls a,knowledge_passages p
        WHERE p.object_id=OLD.id AND p.revision=OLD.revision AND p.id=a.source_citation
          AND v.id=a.reservation_id AND v.publication IS NULL;
    RETURN NULL;
END $$;
CREATE TRIGGER retire_drive_samples AFTER UPDATE OF revision,removed ON knowledge_objects
    FOR EACH ROW WHEN (OLD.revision>0 AND (NEW.revision<>OLD.revision OR NEW.removed<>OLD.removed))
    EXECUTE FUNCTION retire_drive_samples();

CREATE FUNCTION disable_drive_media() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM knowledge_drive_samples WHERE config_id=OLD.id;
    DELETE FROM knowledge_media_reviews v USING knowledge_media_calls a
        WHERE a.config_id=OLD.id AND a.source_citation IS NOT NULL
          AND v.id=a.reservation_id AND v.publication IS NULL;
    RETURN NULL;
END $$;
CREATE TRIGGER disable_drive_media AFTER UPDATE OF disabled_at ON knowledge_media_config
    FOR EACH ROW WHEN (OLD.disabled_at IS NULL AND NEW.disabled_at IS NOT NULL)
    EXECUTE FUNCTION disable_drive_media();
