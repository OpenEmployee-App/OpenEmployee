-- A later deadline cannot recreate an expired agreement; retain the
-- originally reviewed offer and shorten only its effective authorization.
CREATE INDEX peer_active_commitment ON peer_delegations(commitment_id)
    WHERE verified_at IS NULL AND revoked_at IS NULL;

-- Schema 143 tracked the revision, but not the sequence of prior terms.
-- Keep untouched plans and the normal one-step communication of a plan.
-- A subsequent revision could have moved the deadline away and back.
UPDATE peer_delegations d SET expires_at=statement_timestamp()
FROM commitments c WHERE c.id=d.commitment_id
  AND d.verified_at IS NULL AND d.revoked_at IS NULL AND d.expires_at>statement_timestamp()
  AND (c.seat_id<>d.source_seat OR c.due_at<d.expires_at
       OR NOT ((c.state='planned' AND c.revision=1)
            OR (c.state='communicated' AND c.revision=2)));

CREATE FUNCTION end_changed_promise_authority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE peer_delegations SET expires_at=statement_timestamp()
    WHERE commitment_id=OLD.id AND revoked_at IS NULL AND verified_at IS NULL
        AND expires_at>statement_timestamp();
    RETURN NEW;
END
$$;
CREATE TRIGGER end_changed_promise_authority
    AFTER UPDATE OF due_at,outcome,seat_id,state ON commitments
    FOR EACH ROW WHEN (
        OLD.due_at<>NEW.due_at OR OLD.outcome<>NEW.outcome OR OLD.seat_id<>NEW.seat_id
        OR (OLD.state<>NEW.state AND NOT (OLD.state='planned' AND NEW.state='communicated'))
    ) EXECUTE FUNCTION end_changed_promise_authority();
