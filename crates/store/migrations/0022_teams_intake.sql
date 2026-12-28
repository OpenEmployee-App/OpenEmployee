CREATE TABLE teams_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    tenant uuid NOT NULL,
    bot_app_id uuid NOT NULL,
    service_url text NOT NULL,
    jwks_endpoint text NOT NULL
);
CREATE TABLE teams_actor_links (
    connection_id uuid NOT NULL REFERENCES teams_ingress(connection_id),
    object_id uuid NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY(connection_id,object_id)
);
CREATE TABLE teams_intake_routes (
    connection_id uuid NOT NULL REFERENCES teams_ingress(connection_id),
    conversation text NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY(connection_id,conversation)
);
