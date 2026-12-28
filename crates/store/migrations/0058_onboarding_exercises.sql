-- Keep draft assessments in the private interview history. Nothing here
-- creates a published role replay check or qualifies a live worker.
ALTER TABLE onboarding_revisions
    DROP CONSTRAINT onboarding_revisions_change_kind_check,
    DROP CONSTRAINT onboarding_revisions_check,
    ADD CONSTRAINT onboarding_revisions_change_kind_check
        CHECK (change_kind IN ('create','recommend','answer','draft','correct','exercise')),
    ADD CONSTRAINT onboarding_revisions_model_source
        CHECK ((change_kind IN ('recommend','draft','exercise')) = (profile_id IS NOT NULL));
