CREATE TABLE workspace_package_sources (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    base_url text NOT NULL,
    reviewer_id uuid REFERENCES principals(id),
    registered_by uuid NOT NULL REFERENCES principals(id),
    revoked_at timestamptz,
    UNIQUE (id, seat_id)
);
CREATE UNIQUE INDEX workspace_package_source_active ON workspace_package_sources(seat_id, base_url)
    WHERE revoked_at IS NULL;

CREATE TABLE workspace_packages (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL,
    source_id uuid NOT NULL,
    name text NOT NULL CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    version text NOT NULL CHECK (version ~ '^[0-9][a-zA-Z0-9_.-]{0,47}$'),
    sha256 text NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    content text NOT NULL CHECK (octet_length(content) BETWEEN 1 AND 32768),
    staged_by uuid NOT NULL REFERENCES principals(id),
    staged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    approved_by uuid REFERENCES principals(id),
    approved_at timestamptz,
    revoked_at timestamptz,
    FOREIGN KEY (source_id, seat_id) REFERENCES workspace_package_sources(id, seat_id),
    CHECK ((approved_by IS NULL) = (approved_at IS NULL)),
    UNIQUE (source_id, name, version, sha256)
);
CREATE INDEX workspace_packages_by_seat ON workspace_packages(seat_id, staged_at, id);
