-- The app's own webhook signing secret is sealed in connections.secret.
-- One reviewed bot can have only one inbound route namespace.
CREATE TABLE zoom_chat_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    account_id text NOT NULL,
    bot_jid text NOT NULL,
    audience text NOT NULL UNIQUE,
    digest text NOT NULL
);
CREATE UNIQUE INDEX zoom_chat_bot ON zoom_chat_ingress (lower(bot_jid));

-- Preserve the external actor's case and the exact JID independently.
CREATE TABLE zoom_chat_direct_routes (
    connection_id uuid NOT NULL REFERENCES zoom_chat_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    linked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (connection_id, external_actor)
);
CREATE UNIQUE INDEX zoom_chat_direct_jid ON zoom_chat_direct_routes (connection_id, lower(conversation));
