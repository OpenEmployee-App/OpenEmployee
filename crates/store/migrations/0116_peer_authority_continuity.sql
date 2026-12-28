-- A newly appointed owner cannot revive an agreement from a prior
-- appointment. Keep the original signed-off terms and shorten only
-- the effective authorization window.
-- Older agreements have no record of interruptions in ownership.
UPDATE peer_delegations SET expires_at=statement_timestamp()
WHERE verified_at IS NULL AND revoked_at IS NULL AND expires_at>statement_timestamp();

CREATE INDEX peer_active_sender_owner ON peer_delegations(source_owner)
    WHERE revoked_at IS NULL AND verified_at IS NULL;
CREATE INDEX peer_active_receiver_owner ON peer_delegations(recipient_owner)
    WHERE revoked_at IS NULL AND verified_at IS NULL;

CREATE FUNCTION expire_departed_peer_authority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE peer_delegations d SET expires_at=statement_timestamp()
    WHERE verified_at IS NULL AND revoked_at IS NULL AND expires_at>statement_timestamp()
      AND (d.source_owner=OLD.id OR d.recipient_owner=OLD.id
        OR d.source_principal=OLD.id OR d.recipient_principal=OLD.id
        OR d.task_id IN (SELECT id FROM tasks WHERE requester_id=OLD.id));
    RETURN NEW;
END
$$;
CREATE TRIGGER expire_departed_peer_authority AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION expire_departed_peer_authority();

CREATE FUNCTION expire_demoted_peer_authority() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.role='owner' THEN
        RETURN NEW;
    END IF;
    UPDATE peer_delegations d SET expires_at=statement_timestamp()
    WHERE verified_at IS NULL AND revoked_at IS NULL AND expires_at>statement_timestamp()
      AND ((d.source_owner=OLD.principal_id AND d.source_seat IN
            (SELECT id FROM seats WHERE team_id=OLD.team_id))
        OR (d.recipient_owner=OLD.principal_id AND d.destination IN
            (SELECT id FROM seats WHERE team_id=OLD.team_id)));
    RETURN NULL;
END
$$;
CREATE TRIGGER expire_demoted_peer_authority AFTER DELETE OR UPDATE OF role ON memberships
    FOR EACH ROW WHEN (OLD.role='owner')
    EXECUTE FUNCTION expire_demoted_peer_authority();
