CREATE TABLE workspace_hosts (
    name text PRIMARY KEY,
    provider text NOT NULL CHECK (provider IN ('simulated','libvirt')),
    capacity integer NOT NULL CHECK (capacity > 0),
    warm_seconds integer NOT NULL CHECK (warm_seconds >= 0)
);

CREATE TABLE workspaces (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    host text NOT NULL REFERENCES workspace_hosts(name),
    state text NOT NULL DEFAULT 'off' CHECK (state IN ('off','starting','running','stopping')),
    generation bigint NOT NULL DEFAULT 0,
    idle_since timestamptz,
    retry_after timestamptz,
    last_error text,
    retired_until timestamptz
);
CREATE INDEX workspaces_host ON workspaces(host,state);

CREATE TABLE workspace_leases (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES workspaces(seat_id),
    actor_id uuid NOT NULL REFERENCES principals(id),
    purpose text NOT NULL CHECK (purpose IN ('browser','code','desktop','viewer','service')),
    expires_at timestamptz NOT NULL,
    closed_at timestamptz,
    requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    task_id uuid REFERENCES tasks(id),
    task_generation bigint
);
CREATE INDEX workspace_live_leases ON workspace_leases (seat_id,expires_at)
    WHERE closed_at IS NULL;

CREATE TABLE workspace_task_grants (
    seat_id uuid NOT NULL REFERENCES seats(id),
    host text NOT NULL REFERENCES workspace_hosts(name),
    purpose text NOT NULL CHECK (purpose IN ('browser','code','desktop')),
    PRIMARY KEY (seat_id,host,purpose)
);
