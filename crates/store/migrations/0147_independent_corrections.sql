-- An existing, unassigned suggestion remains an ordinary suggestion. Before
-- a decision, every publisher must reopen it for a session-bound comparison.
ALTER TABLE knowledge_corrections
    ADD COLUMN reviewer_id uuid REFERENCES principals(id),
    ADD COLUMN review_binding text,
    ADD COLUMN author_session uuid,
    ADD CONSTRAINT correction_review_rule CHECK (
        num_nonnulls(reviewer_id,review_binding,author_session)=0
        OR (num_nonnulls(reviewer_id,review_binding,author_session)=3
            AND routine_id IS NULL AND reviewer_id<>proposed_by
            AND length(review_binding)=64
            AND (state<>'published' OR decided_by=reviewer_id))
    );
