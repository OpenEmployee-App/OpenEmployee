-- Configuration tokens are short-lived setup inputs and are never stored.
-- The setup UUID is also the future connection and callback route.
CREATE TABLE slack_app_setups (
    id uuid PRIMARY KEY,
    workspace text NOT NULL,
    label text NOT NULL,
    spec jsonb NOT NULL,
    digest text NOT NULL,
    requested_by uuid NOT NULL REFERENCES principals(id),
    state text NOT NULL CHECK (state IN ('creating','uncertain','rejected','created','installed')),
    app_id text UNIQUE,
    client_id text,
    client_secret bytea,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state IN ('created','installed')) = (app_id IS NOT NULL)),
    CHECK ((state = 'created') = (client_secret IS NOT NULL))
);
CREATE UNIQUE INDEX slack_setup_name ON slack_app_setups(workspace, lower(label))
    WHERE state <> 'rejected';

CREATE TABLE slack_install_challenges (
    setup_id uuid PRIMARY KEY REFERENCES slack_app_setups(id),
    state_hash text NOT NULL UNIQUE,
    browser_hash text NOT NULL,
    administrator uuid NOT NULL REFERENCES principals(id),
    session_id uuid NOT NULL,
    expires_at timestamptz NOT NULL,
    consumed boolean NOT NULL DEFAULT false
);
