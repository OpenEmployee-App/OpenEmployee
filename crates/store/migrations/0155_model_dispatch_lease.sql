-- Old reservations still count against spend, but we cannot reconstruct the
-- lease which prepared them. Do not bless them with the current generation.
ALTER TABLE model_reservations
    ADD COLUMN lease_generation bigint,
    ADD COLUMN task_revision bigint,
    ADD COLUMN policy_revision bigint;
