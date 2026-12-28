-- Older publications discarded this flag with the private review. Do not
-- infer completeness from the number of segments or a final timestamp.
ALTER TABLE knowledge_media_segments ADD COLUMN source_truncated boolean;
