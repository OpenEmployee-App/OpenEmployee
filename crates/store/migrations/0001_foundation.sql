CREATE TABLE company (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    id uuid UNIQUE NOT NULL,
    name text NOT NULL
);

CREATE TABLE teams (
    id uuid PRIMARY KEY,
    label text NOT NULL
);

CREATE TABLE principals (
    id uuid PRIMARY KEY,
    name text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('admin', 'employee', 'agent')),
    enabled boolean NOT NULL DEFAULT true
);

CREATE TABLE memberships (
    principal_id uuid NOT NULL REFERENCES principals(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    role text NOT NULL CHECK (role IN ('member', 'owner', 'reviewer')),
    PRIMARY KEY (principal_id, team_id)
);

CREATE TABLE sessions (
    digest bytea PRIMARY KEY,
    principal_id uuid NOT NULL REFERENCES principals(id),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz
);

CREATE TABLE role_versions (
    role text NOT NULL,
    digest text NOT NULL,
    pack jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (role, digest)
);

CREATE TABLE seats (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id),
    principal_id uuid UNIQUE NOT NULL REFERENCES principals(id),
    name text NOT NULL,
    role text NOT NULL,
    role_digest text NOT NULL,
    mode text NOT NULL CHECK (mode IN ('replay', 'shadow', 'supervised', 'autonomous')),
    paused boolean NOT NULL DEFAULT false,
    public_profile boolean NOT NULL DEFAULT true,
    company_requests boolean NOT NULL DEFAULT false,
    policy_revision bigint NOT NULL DEFAULT 1,
    generation bigint NOT NULL DEFAULT 0,
    FOREIGN KEY (role, role_digest) REFERENCES role_versions(role, digest)
);

CREATE TABLE request_allowlist (
    seat_id uuid REFERENCES seats(id),
    principal_id uuid REFERENCES principals(id),
    PRIMARY KEY (seat_id, principal_id)
);

CREATE TABLE grants (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    grant_spec jsonb NOT NULL,
    revoked_at timestamptz
);

CREATE TABLE tasks (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    requester_id uuid NOT NULL REFERENCES principals(id),
    title text NOT NULL,
    input jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    state text NOT NULL CHECK (state IN ('queued', 'running', 'waiting_approval', 'waiting',
        'needs_reconciliation', 'done', 'canceled', 'closed')),
    priority smallint NOT NULL DEFAULT 0,
    ready_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tasks_due ON tasks (priority DESC, ready_at, id) WHERE state = 'queued';

CREATE TABLE intake (
    provider text NOT NULL,
    connection uuid NOT NULL,
    event_id text NOT NULL,
    input_digest text NOT NULL,
    task_id uuid NOT NULL REFERENCES tasks(id),
    PRIMARY KEY (provider, connection, event_id)
);

CREATE TABLE leases (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    task_id uuid UNIQUE NOT NULL REFERENCES tasks(id),
    token uuid UNIQUE NOT NULL,
    generation bigint NOT NULL,
    expires_at timestamptz NOT NULL
);

CREATE TABLE proposals (
    id uuid PRIMARY KEY,
    task_id uuid NOT NULL REFERENCES tasks(id),
    revision bigint NOT NULL,
    policy_revision bigint NOT NULL,
    digest text NOT NULL,
    effect jsonb NOT NULL,
    state text NOT NULL CHECK (state IN ('proposed', 'dispatching', 'verified',
        'previewed', 'rejected', 'uncertain')),
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (task_id, digest)
);
CREATE UNIQUE INDEX proposals_pending ON proposals (task_id)
    WHERE state IN ('proposed','dispatching','uncertain');

CREATE TABLE approvals (
    proposal_id uuid PRIMARY KEY REFERENCES proposals(id),
    actor_id uuid NOT NULL REFERENCES principals(id),
    digest text NOT NULL,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE attempts (
    id uuid PRIMARY KEY,
    proposal_id uuid UNIQUE NOT NULL REFERENCES proposals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    generation bigint NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('dispatching','verified','uncertain','rejected')),
    connection uuid NOT NULL,
    resource text NOT NULL,
    started_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX attempts_effect_lock ON attempts (connection, resource)
    WHERE outcome IN ('dispatching','uncertain');

CREATE TABLE receipts (
    attempt_id uuid PRIMARY KEY REFERENCES attempts(id),
    verified boolean NOT NULL,
    evidence jsonb NOT NULL,
    recorded_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE history (
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    actor_id uuid NOT NULL REFERENCES principals(id),
    task_id uuid REFERENCES tasks(id),
    event text NOT NULL,
    detail jsonb NOT NULL DEFAULT '{}',
    at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE fixture_records (
    connection uuid NOT NULL,
    resource text NOT NULL,
    field text NOT NULL,
    value text NOT NULL,
    revision bigint NOT NULL,
    last_attempt uuid REFERENCES attempts(id),
    PRIMARY KEY (connection, resource, field)
);
