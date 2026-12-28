-- Add-on requests are scoped to the exact project, audience and company.
-- No outbound credential, collaboration card or delegation authority.
CREATE TABLE google_chat_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    project_number text UNIQUE NOT NULL,
    audience text UNIQUE NOT NULL,
    domain_id text NOT NULL
);

-- A personal conversation belongs to one user of one app. Its route and
-- identity cannot be recombined with a different user's conversation.
CREATE TABLE google_chat_direct_routes (
    connection_id uuid NOT NULL REFERENCES google_chat_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY (connection_id,external_actor),
    UNIQUE (connection_id,conversation)
);
