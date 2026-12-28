-- A later activation can authorize new work, never a pre-departure decision
-- or destination. Keep the original route as provenance for an open task.
ALTER TABLE task_reply_routes ADD COLUMN withdrawn_at timestamptz;
CREATE INDEX task_requester_history ON tasks(requester_id,id);
CREATE INDEX outcome_reviewers ON task_outcomes(reviewed_by,task_id);
CREATE INDEX approval_reviewers ON approvals(actor_id,proposal_id);
CREATE INDEX active_cards_recipient ON chat_cards(employee_id) WHERE state IN ('offered','accepted');
CREATE INDEX active_cards_issuer ON chat_cards(issued_by) WHERE state IN ('offered','accepted');

CREATE FUNCTION withdraw_employee_work(employee uuid) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    UPDATE approvals a SET expires_at=clock_timestamp()
    FROM proposals p WHERE a.actor_id=employee AND a.proposal_id=p.id
      AND a.expires_at>clock_timestamp() AND p.state IN ('proposed','dispatching');

    UPDATE chat_cards SET state='withdrawn'
    WHERE (employee_id=employee OR issued_by=employee) AND state IN ('offered','accepted');
    UPDATE knowledge_delegations SET revoked_at=clock_timestamp()
    WHERE employee_id=employee AND revoked_at IS NULL;

    -- Once a send has been journaled the provider may already have accepted
    -- it. Leave its attempt token intact so a late receipt can settle it.
    WITH withdrawn AS (
        UPDATE task_reply_routes SET withdrawn_at=clock_timestamp()
        WHERE withdrawn_at IS NULL AND task_id IN (
            SELECT id FROM tasks WHERE requester_id=employee
            UNION SELECT task_id FROM task_outcomes WHERE reviewed_by=employee
        ) RETURNING task_id
    ), slack AS (
        UPDATE slack_deliveries SET state='blocked',token=NULL,lease_until=NULL
        WHERE state IN ('queued','reserved') AND task_id IN (SELECT task_id FROM withdrawn)
    )
    UPDATE teams_deliveries SET state='blocked',token=NULL,lease_until=NULL
    WHERE state IN ('queued','reserved') AND task_id IN (SELECT task_id FROM withdrawn);
END
$$;

CREATE FUNCTION employee_work_departure() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM withdraw_employee_work(NEW.id);
    RETURN NEW;
END
$$;
CREATE TRIGGER employee_work_departure AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled AND OLD.kind IN ('employee','admin'))
    EXECUTE FUNCTION employee_work_departure();
SELECT withdraw_employee_work(id) FROM principals WHERE NOT enabled AND kind IN ('employee','admin');
