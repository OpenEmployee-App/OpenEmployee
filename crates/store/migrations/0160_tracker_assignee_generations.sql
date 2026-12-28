-- One owner version per (connection, assignee). A migration must not make
-- an old mapping look like a new assignment or change any open work.
ALTER TABLE tracker_assignees ADD COLUMN generation bigint NOT NULL DEFAULT 1
    CHECK (generation > 0);

-- Older clients still change an owner through tracker-assignees. Keep the
-- version on the row so even an A -> B -> A change invalidates a review.
CREATE FUNCTION advance_tracker_assignee_generation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.generation := OLD.generation;
    IF NEW.seat_id IS DISTINCT FROM OLD.seat_id THEN
        NEW.generation := OLD.generation + 1;
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER tracker_assignee_generation BEFORE UPDATE ON tracker_assignees
    FOR EACH ROW EXECUTE FUNCTION advance_tracker_assignee_generation();
