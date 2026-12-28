CREATE TABLE model_profiles (
    id uuid PRIMARY KEY,
    profile jsonb NOT NULL,
    secret bytea,
    enabled boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE seats ADD COLUMN primary_model uuid REFERENCES model_profiles(id);
ALTER TABLE seats ADD COLUMN fallback_model uuid REFERENCES model_profiles(id);
ALTER TABLE tasks ADD COLUMN pinned_model uuid REFERENCES model_profiles(id);

CREATE TABLE connections (
    id uuid PRIMARY KEY,
    team_id uuid REFERENCES teams(id),
    label text NOT NULL,
    provider text NOT NULL,
    endpoint text NOT NULL,
    secret bytea,
    enabled boolean NOT NULL DEFAULT true
);

CREATE TABLE operations (
    connection_id uuid NOT NULL REFERENCES connections(id),
    capability text NOT NULL,
    definition jsonb NOT NULL,
    PRIMARY KEY (connection_id,capability)
);

CREATE TABLE eligible_bindings (
    id uuid PRIMARY KEY,
    team_id uuid NOT NULL REFERENCES teams(id),
    connection_id uuid NOT NULL REFERENCES connections(id),
    capability text NOT NULL,
    grant_spec jsonb NOT NULL,
    enabled boolean NOT NULL DEFAULT true,
    FOREIGN KEY (connection_id,capability) REFERENCES operations(connection_id,capability)
);

ALTER TABLE grants ADD COLUMN binding_id uuid REFERENCES eligible_bindings(id);
CREATE UNIQUE INDEX grants_binding_per_seat ON grants(seat_id,binding_id)
    WHERE binding_id IS NOT NULL AND revoked_at IS NULL;

CREATE TABLE model_replay_checks (
    profile_id uuid NOT NULL REFERENCES model_profiles(id),
    role text NOT NULL,
    role_digest text NOT NULL,
    verified_at timestamptz NOT NULL DEFAULT now(),
    evidence jsonb NOT NULL,
    PRIMARY KEY(profile_id, role, role_digest),
    FOREIGN KEY (role, role_digest) REFERENCES role_versions(role,digest)
);
