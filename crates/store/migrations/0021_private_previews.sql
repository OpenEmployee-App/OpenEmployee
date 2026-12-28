CREATE TABLE preview_services (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    host text NOT NULL REFERENCES workspace_hosts(name),
    label text NOT NULL,
    endpoint text NOT NULL,
    origin text NOT NULL UNIQUE,
    authority text NOT NULL UNIQUE,
    max_seconds integer NOT NULL CHECK (max_seconds BETWEEN 30 AND 3600),
    enabled boolean NOT NULL DEFAULT true
);
CREATE TABLE preview_viewers (
    service_id uuid NOT NULL REFERENCES preview_services(id),
    actor_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY(service_id,actor_id)
);
CREATE TABLE preview_sessions (
    id uuid PRIMARY KEY,
    service_id uuid NOT NULL REFERENCES preview_services(id),
    actor_id uuid NOT NULL REFERENCES principals(id),
    lease_id uuid NOT NULL REFERENCES workspace_leases(id),
    entry_hash text UNIQUE,
    cookie_hash text UNIQUE,
    revoked_at timestamptz
);
