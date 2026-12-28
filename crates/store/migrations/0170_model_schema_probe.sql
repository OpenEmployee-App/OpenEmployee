-- Existing probes reserved exactly four calls. A fifth sample is opt-in.
ALTER TABLE model_probes ADD COLUMN call_count smallint NOT NULL DEFAULT 4
    CHECK (call_count IN (4,5));
ALTER TABLE model_calls DROP CONSTRAINT model_calls_probe_slot_check,
    ADD CONSTRAINT model_calls_probe_slot_check CHECK (probe_slot BETWEEN 0 AND 4);
