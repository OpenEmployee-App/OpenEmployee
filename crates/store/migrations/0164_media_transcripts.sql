-- Opt-in applies to one indexing request. NULL means no transcription
-- requested. An empty array records that a processor returned no cues.
ALTER TABLE knowledge_media_calls ADD COLUMN transcribe boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT transcribe_audio_only CHECK
        (NOT transcribe OR (media_type='audio' AND external_id IS NOT NULL));

ALTER TABLE knowledge_media_segments ADD COLUMN transcript jsonb,
    ADD CONSTRAINT media_audio_transcript CHECK (transcript IS NULL OR
        (locator->>'kind'='audio' AND jsonb_array_length(transcript) <= 16));
ALTER TABLE knowledge_drive_samples ADD COLUMN transcript jsonb,
    ADD CONSTRAINT drive_audio_transcript CHECK (transcript IS NULL OR
        (locator->>'kind'='audio' AND jsonb_array_length(transcript) <= 16));

-- Keep the derivative on the sample. Drive replacement and withdrawal
-- remove it along with the embeddings, not via a separate retention job.
CREATE OR REPLACE VIEW knowledge_rankable_media AS
SELECT citation_id AS sample_id,citation_id,config_id,source_sha256,projection_sha256,
       locator,embedding,source_truncated,NULL::text AS description,transcript
FROM knowledge_media_segments
UNION ALL
SELECT sample_id,citation_id,config_id,source_sha256,projection_sha256,
       locator,embedding,source_truncated,description,transcript
FROM knowledge_drive_samples;
