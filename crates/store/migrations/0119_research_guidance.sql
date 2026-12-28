-- No raw correction text or identity is copied into a research receipt.
ALTER TABLE research_call_evidence ADD COLUMN feedback_sha256 text
    CHECK (feedback_sha256 ~ '^[0-9a-f]{64}$');
