-- This is operator intent, never part of a requester's task input.
CREATE TABLE outcome_report_retries (
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    model_id uuid NOT NULL REFERENCES model_profiles(id),
    reviewer_id uuid NOT NULL REFERENCES principals(id),
    receipt_id uuid NOT NULL REFERENCES receipts(attempt_id),
    run_scope text NOT NULL,
    reservation_id uuid UNIQUE REFERENCES model_reservations(id),
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (task_id, revision)
);

-- A pre-upgrade executor has no report-only code path. It must not acquire
-- this work as an ordinary task, even if a stale API requeues the task.
ALTER TABLE leases ADD COLUMN report_receipt uuid REFERENCES receipts(attempt_id);

CREATE FUNCTION require_report_lease() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.report_receipt IS NULL THEN
        IF NOT EXISTS (SELECT FROM outcome_report_retries WHERE task_id=NEW.task_id) THEN
            RETURN NEW;
        END IF;
    ELSIF EXISTS (
        SELECT FROM outcome_report_retries r JOIN tasks t ON t.id=r.task_id
        WHERE r.task_id=NEW.task_id AND r.revision=t.revision
          AND r.seat_id=NEW.seat_id AND r.seat_id=t.seat_id AND r.model_id=t.pinned_model
          AND r.receipt_id=NEW.report_receipt AND r.reservation_id IS NULL
    ) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'report recovery requires its dedicated lease' USING ERRCODE='23514';
END;
$$;

CREATE TRIGGER require_report_lease BEFORE INSERT OR UPDATE OF task_id,seat_id,report_receipt
    ON leases FOR EACH ROW EXECUTE FUNCTION require_report_lease();

CREATE INDEX outcome_report_period ON outcome_report_retries(seat_id,requested_at);

-- Recovery directed by a reviewer counts as intervention even if a later
-- draft succeeds. Count each decision, including repeated requests.
CREATE VIEW qualification_corrections AS
    SELECT seat_id,task_id,created_at FROM task_feedback WHERE scope='task'
    UNION ALL
    SELECT seat_id,task_id,requested_at FROM outcome_report_retries;
