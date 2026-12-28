-- Opening an upstream item consumes the allowance even on denial, worker
-- interruption or a failed remote read. The database owns this counter.
ALTER TABLE task_research ADD COLUMN upstream_reads integer NOT NULL DEFAULT 0
    CHECK (upstream_reads BETWEEN 0 AND 384);
