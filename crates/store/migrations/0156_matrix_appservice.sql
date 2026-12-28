-- Inbound-only: a verifier, never the registration's outbound AS token.
CREATE TABLE matrix_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    service_id text NOT NULL UNIQUE,
    server_name text NOT NULL,
    sender text NOT NULL,
    room_id text NOT NULL,
    audience text NOT NULL UNIQUE,
    receiver_sha256 text NOT NULL UNIQUE CHECK (receiver_sha256 ~ '^[0-9a-f]{64}$'),
    digest text NOT NULL,
    retired_at timestamptz,
    UNIQUE(connection_id,room_id)
);
CREATE UNIQUE INDEX matrix_room_owner ON matrix_ingress(server_name,room_id) WHERE retired_at IS NULL;

CREATE TABLE matrix_command_routes (
    connection_id uuid NOT NULL,
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(connection_id,external_actor),
    FOREIGN KEY(connection_id,conversation) REFERENCES matrix_ingress(connection_id,room_id)
);
CREATE INDEX matrix_employee_links ON matrix_command_routes(employee_id);

-- Also remember rejected commands. Granting access later cannot turn a
-- previous delivery into a new request, even under another transaction ID.
CREATE TABLE matrix_transactions (
    connection_id uuid NOT NULL REFERENCES matrix_ingress(connection_id),
    transaction_id text NOT NULL,
    digest text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(connection_id,transaction_id)
);
CREATE TABLE matrix_command_events (
    connection_id uuid NOT NULL REFERENCES matrix_ingress(connection_id),
    event_id text NOT NULL,
    PRIMARY KEY(connection_id,event_id)
);

CREATE FUNCTION matrix_end_link() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME='principals' THEN
        DELETE FROM matrix_command_routes WHERE employee_id=OLD.id;
    ELSE
        UPDATE matrix_ingress SET retired_at=clock_timestamp() WHERE connection_id=OLD.id;
        DELETE FROM matrix_command_routes WHERE connection_id=OLD.id;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER matrix_appointment_end AFTER UPDATE ON principals
    FOR EACH ROW WHEN (OLD.identity_revision IS DISTINCT FROM NEW.identity_revision)
    EXECUTE FUNCTION matrix_end_link();
CREATE TRIGGER matrix_receiver_end AFTER UPDATE OF enabled ON connections
    FOR EACH ROW WHEN (OLD.provider='matrix' AND OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION matrix_end_link();
