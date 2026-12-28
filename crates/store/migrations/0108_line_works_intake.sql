-- One immutable bot and domain per receiver. A separate access token for
-- directory reads can be renewed without changing the bot's callback key.
CREATE TABLE line_works_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    bot_id bigint UNIQUE NOT NULL CHECK (bot_id > 0),
    domain_id bigint NOT NULL CHECK (domain_id > 0),
    audience text NOT NULL UNIQUE,
    signing_tag text NOT NULL UNIQUE,
    digest text NOT NULL,
    revision bigint NOT NULL DEFAULT 1
);
CREATE TABLE line_works_direct_routes (
    connection_id uuid NOT NULL REFERENCES line_works_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL CHECK (conversation = external_actor),
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (connection_id, external_actor)
);

-- LINE WORKS does not retry failed deliveries. Stage a signed private
-- request before acknowledging it; a separate verification must pass
-- before creating a task. Discard its ciphertext on every terminal path.
CREATE TABLE line_works_pending (
    id uuid PRIMARY KEY,
    connection_id uuid NOT NULL REFERENCES line_works_ingress(connection_id),
    actor text NOT NULL,
    issued_ms bigint NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    digest text NOT NULL,
    sealed bytea,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    expires_at timestamptz NOT NULL DEFAULT clock_timestamp() + interval '5 minutes',
    due_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    attempts int NOT NULL DEFAULT 0,
    lease uuid,
    status text NOT NULL DEFAULT 'pending' CHECK (status IN
        ('pending','received','denied','expired','conflict','restored')),
    CHECK ((status='pending') = (sealed IS NOT NULL)),
    CHECK (status='pending' OR lease IS NULL),
    UNIQUE(connection_id, actor, issued_ms)
);
CREATE INDEX line_works_due ON line_works_pending(due_at) WHERE status='pending';
CREATE INDEX line_works_actor ON line_works_pending(employee_id) WHERE status='pending';

CREATE FUNCTION withdraw_line_works() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='connections' THEN
        UPDATE line_works_pending SET status='denied',sealed=NULL,lease=NULL
            WHERE connection_id=NEW.id AND status='pending';
    ELSE
        UPDATE line_works_pending SET status='denied',sealed=NULL,lease=NULL
            WHERE employee_id=NEW.id AND status='pending';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER line_works_employee_disabled AFTER UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION withdraw_line_works();
CREATE TRIGGER line_works_connection_disabled AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled AND OLD.provider='line_works')
    EXECUTE FUNCTION withdraw_line_works();
