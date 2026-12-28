-- Existing command-line installation checks never authorize inbound work.
-- One application can deliver to one reviewed guild and one logical company.
CREATE TABLE discord_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    application_id text NOT NULL UNIQUE,
    guild_id text NOT NULL,
    command_id text NOT NULL UNIQUE,
    public_key bytea NOT NULL CHECK (octet_length(public_key)=32),
    audience text NOT NULL UNIQUE,
    digest text NOT NULL
);

-- A shared channel does not enroll its members. Each sender has a single
-- reviewed channel/worker pair, independent of other members of that channel.
CREATE TABLE discord_command_routes (
    connection_id uuid NOT NULL REFERENCES discord_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (connection_id, external_actor)
);
CREATE INDEX discord_employee_links ON discord_command_routes(employee_id);

CREATE FUNCTION withdraw_discord_appointment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM discord_command_routes WHERE employee_id=OLD.id;
    RETURN NEW;
END
$$;
CREATE TRIGGER discord_appointment_end AFTER UPDATE ON principals
    FOR EACH ROW WHEN (OLD.identity_revision IS DISTINCT FROM NEW.identity_revision)
    EXECUTE FUNCTION withdraw_discord_appointment();
