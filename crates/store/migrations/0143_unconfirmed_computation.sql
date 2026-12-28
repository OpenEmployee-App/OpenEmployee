-- A human can close an inconclusive run after the computer has stopped.
-- It must never count as a successful computation or carry guest output.
ALTER TABLE workspace_code_jobs
    DROP CONSTRAINT workspace_code_jobs_state_check,
    ADD CONSTRAINT workspace_code_jobs_state_check CHECK (
        state IN ('queued','running','done','failed','uncertain','fenced')
        OR (state='unconfirmed' AND result IS NULL)
    );
