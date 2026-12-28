CREATE TABLE chat_card_settings (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    revision uuid NOT NULL,
    desk_url text NOT NULL,
    approvals boolean NOT NULL
);
CREATE TABLE chat_cards (
    id uuid PRIMARY KEY,
    -- Disclosed only by authenticated private inbox responses, never the issuance API.
    action_ref uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    task_id uuid NOT NULL REFERENCES tasks(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    connection_id uuid NOT NULL REFERENCES connections(id),
    settings_revision uuid NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    external_actor text NOT NULL,
    issued_by uuid NOT NULL REFERENCES principals(id),
    proposal_id uuid REFERENCES proposals(id),
    proposal_digest text,
    instruction text NOT NULL,
    state text NOT NULL CHECK (state IN ('offered','accepted','completed','approved','withdrawn')),
    evidence text,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((proposal_id IS NULL) = (proposal_digest IS NULL))
);
CREATE INDEX chat_inbox ON chat_cards(connection_id,external_actor,created_at) WHERE state IN ('offered','accepted');
CREATE INDEX chat_task_history ON chat_cards(task_id,created_at DESC);
CREATE VIEW chat_actor_directory AS
    SELECT l.connection_id,'slack'::text AS provider,i.workspace AS realm,l.external_id AS external_actor,l.employee_id
    FROM slack_actor_links l JOIN slack_ingress i ON i.connection_id=l.connection_id
    UNION ALL
    SELECT l.connection_id,'teams',i.tenant::text,l.object_id::text,l.employee_id
    FROM teams_actor_links l JOIN teams_ingress i ON i.connection_id=l.connection_id;
CREATE TABLE chat_card_callbacks (
    connection_id uuid NOT NULL REFERENCES connections(id),
    event_id text NOT NULL,
    card_id uuid NOT NULL REFERENCES chat_cards(id),
    fingerprint text NOT NULL,
    PRIMARY KEY (connection_id,event_id)
);
