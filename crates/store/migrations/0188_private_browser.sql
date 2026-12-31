-- Interactive sign-in uses a separate workstation key. No login material,
-- page or browser cookie is installed in this database.
CREATE TABLE browser_sign_in_providers (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    binding_id uuid NOT NULL REFERENCES eligible_bindings(id),
    role_digest text NOT NULL,
    origin text NOT NULL,
    verifier bytea NOT NULL CHECK (octet_length(verifier)=32),
    epoch uuid NOT NULL DEFAULT gen_random_uuid()
);

ALTER TABLE browser_handoffs
    ADD COLUMN fill_nonce uuid,
    ADD COLUMN submitted_at timestamptz,
    ADD COLUMN readback_digest text;

-- Pre-upgrade handoffs were not bound to an installed provider. Never
-- carry their session or any putative proof across the migration.
UPDATE browser_handoffs SET state='revoked', human_session=NULL
WHERE state IN ('pending','human_active');
UPDATE browser_handoffs SET state='revoked' WHERE state='reconciliation'
AND task_id IN (SELECT task_id FROM browser_handoffs WHERE state='reconciliation'
                GROUP BY task_id HAVING count(*)>1);
CREATE UNIQUE INDEX browser_handoffs_active ON browser_handoffs(task_id)
    WHERE state IN ('pending','human_active','reconciliation');

-- Cover independent work paths (approval, delayed wake, retry, callbacks)
-- in the same database transaction that changes the task.
CREATE FUNCTION fence_private_browser() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.state IN ('canceled','closed','done') THEN
        UPDATE browser_handoffs SET state='revoked', human_session=NULL,
            fill_nonce=NULL, updated_at=clock_timestamp()
        WHERE task_id=NEW.id AND state IN ('pending','human_active');
    ELSIF EXISTS (SELECT 1 FROM browser_handoffs WHERE task_id=NEW.id
                  AND state IN ('pending','human_active','reconciliation')) THEN
        IF NEW.state NOT IN ('waiting','needs_reconciliation')
           OR NEW.seat_id<>OLD.seat_id OR NEW.revision<>OLD.revision OR NEW.wake_on IS NOT NULL THEN
            RAISE EXCEPTION 'Finish or revoke the private browser handoff first'
                USING ERRCODE='23514', CONSTRAINT='browser_handoff_fence';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER fence_private_browser_task BEFORE UPDATE OF state,seat_id,revision,wake_on ON tasks
    FOR EACH ROW EXECUTE FUNCTION fence_private_browser();
