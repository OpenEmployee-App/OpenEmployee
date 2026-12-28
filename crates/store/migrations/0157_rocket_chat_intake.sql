-- A dedicated outgoing webhook, not a bot or a Rocket.Chat API credential.
CREATE TABLE rocket_chat_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    server_origin text NOT NULL,
    channel_id text NOT NULL,
    post_as_id text NOT NULL,
    audience text NOT NULL UNIQUE,
    token_sha256 text NOT NULL UNIQUE CHECK(token_sha256 ~ '^[0-9a-f]{64}$'),
    digest text NOT NULL,
    retired_at timestamptz,
    UNIQUE(connection_id,channel_id)
);
CREATE UNIQUE INDEX rocket_chat_active_channel ON rocket_chat_ingress(server_origin,channel_id)
    WHERE retired_at IS NULL;

CREATE TABLE rocket_chat_routes (
    connection_id uuid NOT NULL,
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(connection_id,external_actor),
    FOREIGN KEY(connection_id,conversation) REFERENCES rocket_chat_ingress(connection_id,channel_id)
);
CREATE INDEX rocket_chat_employee ON rocket_chat_routes(employee_id);

-- Rejects and accepted messages stay consumed when a webhook is replaced.
CREATE TABLE rocket_chat_messages (
    server_origin text NOT NULL,
    channel_id text NOT NULL,
    message_id text NOT NULL,
    PRIMARY KEY(server_origin,channel_id,message_id)
);

CREATE FUNCTION withdraw_rocket_chat_links() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        DELETE FROM rocket_chat_routes WHERE employee_id=OLD.id;
    ELSE
        UPDATE rocket_chat_ingress SET retired_at=clock_timestamp() WHERE connection_id=OLD.id;
        DELETE FROM rocket_chat_routes WHERE connection_id=OLD.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER rocket_chat_employee_end AFTER UPDATE ON principals
    FOR EACH ROW WHEN (OLD.identity_revision IS DISTINCT FROM NEW.identity_revision)
    EXECUTE FUNCTION withdraw_rocket_chat_links();
CREATE TRIGGER rocket_chat_receiver_end AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.provider='rocket_chat' AND OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION withdraw_rocket_chat_links();
