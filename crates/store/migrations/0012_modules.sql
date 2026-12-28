CREATE TABLE tool_releases (
    role text NOT NULL,
    role_digest text NOT NULL,
    name text NOT NULL,
    sha256 text NOT NULL CHECK(length(sha256)=64),
    bytes bigint NOT NULL CHECK(bytes BETWEEN 8 AND 1048576),
    staged_by uuid NOT NULL REFERENCES principals(id),
    staged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    approved_by uuid REFERENCES principals(id),
    replay jsonb,
    revoked_at timestamptz,
    PRIMARY KEY(role,role_digest,name),
    FOREIGN KEY(role,role_digest) REFERENCES role_versions(role,digest)
);
