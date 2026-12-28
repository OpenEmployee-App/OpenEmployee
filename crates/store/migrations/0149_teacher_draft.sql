-- Teacher-authored first drafts are human interventions. The existing
-- model-source constraint requires a null profile for this revision kind.
ALTER TABLE onboarding_revisions
    DROP CONSTRAINT onboarding_revisions_change_kind_check,
    ADD CONSTRAINT onboarding_revisions_change_kind_check
        CHECK (change_kind IN ('create','recommend','answer','draft','correct','exercise','teacher_draft'));
