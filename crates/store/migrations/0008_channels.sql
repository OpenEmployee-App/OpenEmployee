CREATE TABLE slack_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    workspace text NOT NULL,
    signing_secret bytea NOT NULL
);

CREATE TABLE slack_actor_links (
    connection_id uuid NOT NULL REFERENCES slack_ingress(connection_id),
    external_id text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY (connection_id,external_id)
);

CREATE TABLE slack_intake_routes (
    connection_id uuid NOT NULL REFERENCES slack_ingress(connection_id),
    channel text NOT NULL,
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY (connection_id,channel)
);

CREATE TABLE task_reply_routes (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    provider text NOT NULL,
    connection_id uuid NOT NULL REFERENCES connections(id),
    channel text NOT NULL,
    thread_id text NOT NULL,
    external_actor text NOT NULL
);
