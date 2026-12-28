-- An invitation points to a private immutable revision. It never contains the
-- handbook, examples, teacher notes, credentials or an additional editor.
CREATE TABLE onboarding_handbook_offers (
    id uuid PRIMARY KEY,
    session_id uuid NOT NULL,
    revision bigint NOT NULL,
    sender_id uuid NOT NULL REFERENCES principals(id),
    sender_session uuid NOT NULL,
    request_id uuid NOT NULL,
    recipient_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    role_digest text NOT NULL CHECK (length(role_digest)=64),
    policy_revision bigint NOT NULL,
    handbook_revision bigint NOT NULL CHECK (handbook_revision>=0),
    selection text NOT NULL CHECK (length(selection)=64),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT statement_timestamp()+interval '1 hour',
    state text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending','accepted','declined','withdrawn','invalidated')),
    ended_at timestamptz,
    FOREIGN KEY (session_id,revision) REFERENCES onboarding_revisions(session_id,revision),
    UNIQUE(sender_id,request_id),
    CHECK(sender_id<>recipient_id),
    CHECK((state='pending')=(ended_at IS NULL)),
    CHECK(expires_at<=created_at+interval '1 hour')
);
CREATE UNIQUE INDEX onboarding_one_pending_offer ON onboarding_handbook_offers(session_id)
    WHERE state='pending';
CREATE INDEX onboarding_received_offers ON onboarding_handbook_offers(recipient_id,expires_at,id)
    WHERE state='pending';
CREATE INDEX onboarding_sending_session ON onboarding_handbook_offers(sender_session)
    WHERE state='pending';

-- A sign-out, departure or restored backup cannot revive an earlier offer.
CREATE FUNCTION cancel_teaching_offers() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='sessions' THEN
        UPDATE onboarding_handbook_offers SET state='invalidated',ended_at=clock_timestamp()
        WHERE sender_session=OLD.session_id AND state='pending';
    ELSE
        UPDATE onboarding_handbook_offers SET state='invalidated',ended_at=clock_timestamp()
        WHERE state='pending' AND (sender_id=OLD.id OR recipient_id=OLD.id);
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER cancel_teaching_after_logout AFTER UPDATE OF revoked_at ON sessions
    FOR EACH ROW WHEN (OLD.revoked_at IS NULL AND NEW.revoked_at IS NOT NULL)
    EXECUTE FUNCTION cancel_teaching_offers();
CREATE TRIGGER cancel_teaching_after_departure AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION cancel_teaching_offers();
