-- The webhook extension is separate from the CLI's dormant Deluge bot.
CREATE TABLE cliq_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    organization_id text NOT NULL,
    extension_id text NOT NULL,
    chat_id text NOT NULL,
    public_key text NOT NULL,
    audience text NOT NULL UNIQUE,
    digest text NOT NULL,
    retired_at timestamptz,
    UNIQUE(connection_id,chat_id)
);
CREATE UNIQUE INDEX cliq_extension_active ON cliq_ingress(extension_id) WHERE retired_at IS NULL;
CREATE UNIQUE INDEX cliq_chat_active ON cliq_ingress(organization_id,chat_id) WHERE retired_at IS NULL;

CREATE TABLE cliq_command_routes (
    connection_id uuid NOT NULL,
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(connection_id,external_actor),
    FOREIGN KEY(connection_id,conversation) REFERENCES cliq_ingress(connection_id,chat_id)
);
CREATE INDEX cliq_employee_links ON cliq_command_routes(employee_id);

-- A response URL is an expiring capability: retain only its digest.
-- Suppress ambiguous same-actor, same-chat, same-millisecond invocations.
CREATE TABLE cliq_deliveries (
    response_digest text PRIMARY KEY,
    invocation_digest text NOT NULL UNIQUE
);

CREATE FUNCTION cliq_withdraw_link() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        DELETE FROM cliq_command_routes WHERE employee_id=OLD.id;
    ELSE
        UPDATE cliq_ingress SET retired_at=clock_timestamp() WHERE connection_id=OLD.id;
        DELETE FROM cliq_command_routes WHERE connection_id=OLD.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER cliq_employee_end AFTER UPDATE ON principals
    FOR EACH ROW WHEN (OLD.identity_revision IS DISTINCT FROM NEW.identity_revision)
    EXECUTE FUNCTION cliq_withdraw_link();
CREATE TRIGGER cliq_receiver_end AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.provider='zoho_cliq' AND OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION cliq_withdraw_link();
