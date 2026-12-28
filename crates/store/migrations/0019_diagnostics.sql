CREATE TABLE diagnostic_windows (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    requested_by uuid NOT NULL REFERENCES principals(id),
    started_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL,
    stopped_at timestamptz
);
CREATE INDEX diagnostic_windows_seat ON diagnostic_windows(seat_id,expires_at DESC) WHERE stopped_at IS NULL;

CREATE TABLE run_diagnostics (
    window_id uuid NOT NULL REFERENCES diagnostic_windows(id),
    task_id uuid NOT NULL REFERENCES tasks(id),
    event_seq bigint NOT NULL REFERENCES history(seq),
    event text NOT NULL,
    at timestamptz NOT NULL,
    PRIMARY KEY(window_id,event_seq)
);
CREATE INDEX run_diagnostics_task ON run_diagnostics(task_id,event_seq DESC);

-- Copy only event metadata. The complete history payload is deliberately
-- unavailable to a diagnostic export, even during an active window.
CREATE FUNCTION capture_task_diagnostic() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.task_id IS NOT NULL AND NEW.event IN (
        'task.assigned','task.claimed','task.held','task.outcome_proposed','task.outcome_verified',
        'model.call_reserved','model.pinned','lease.expired','effect.proposed','effect.dispatch_journaled',
        'effect.verified','effect.uncertain','effect.reconciled','effect.rejected',
        'effect.previewed','effect.waiting_approval','workspace.code_queued','workspace.code_finished',
        'content.detected','tracker.assignment_observed','slack.result_verified','slack.result_uncertain'
    ) THEN
        INSERT INTO run_diagnostics(window_id,task_id,event_seq,event,at)
        SELECT w.id,NEW.task_id,NEW.seq,NEW.event,clock_timestamp()
        FROM diagnostic_windows w JOIN tasks t ON t.seat_id=w.seat_id
        WHERE t.id=NEW.task_id AND w.stopped_at IS NULL AND w.expires_at>clock_timestamp()
        ORDER BY w.started_at DESC LIMIT 1;
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER capture_task_diagnostic_event AFTER INSERT ON history
FOR EACH ROW EXECUTE FUNCTION capture_task_diagnostic();
