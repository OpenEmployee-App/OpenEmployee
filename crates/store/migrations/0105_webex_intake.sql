-- Both credentials are held in connections.secret. Revocation removes them together.
CREATE TABLE webex_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    org_id text NOT NULL,
    bot_id text NOT NULL,
    origin text NOT NULL,
    audience text NOT NULL UNIQUE,
    digest text NOT NULL,
    state text NOT NULL CHECK (state IN ('pending','uncertain','rejected','ready')),
    webhook_id text UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((state='ready') = (webhook_id IS NOT NULL))
);
CREATE INDEX webex_ingress_bot ON webex_ingress(bot_id);

CREATE TABLE webex_direct_routes (
    connection_id uuid NOT NULL REFERENCES webex_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY (connection_id, external_actor),
    UNIQUE (connection_id, conversation)
);
