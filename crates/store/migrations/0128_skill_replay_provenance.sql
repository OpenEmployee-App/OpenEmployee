-- A previous passing result cannot authorize a later failed or unfinished
-- trial. Retain legacy rows as evidence, but require a guarded replay for use.
ALTER TABLE seat_skill_checks
    ADD COLUMN state text NOT NULL DEFAULT 'legacy'
        CHECK (state IN ('legacy','testing','passed','failed')),
    ADD COLUMN run_id uuid,
    ADD COLUMN replay_digest text,
    ADD COLUMN coverage jsonb,
    ALTER COLUMN verified_at DROP NOT NULL;

ALTER TABLE seat_skill_versions ADD COLUMN generated boolean NOT NULL DEFAULT false;
CREATE UNIQUE INDEX generated_skill_basis ON seat_skill_versions
    (seat_id,role_digest,duty,task_id,attempt_id,feedback_id) NULLS NOT DISTINCT
    WHERE generated;
