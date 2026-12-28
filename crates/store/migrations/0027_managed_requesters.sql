CREATE TABLE managed_request_authorities (
    id uuid PRIMARY KEY,
    expires_at timestamptz NOT NULL
);
CREATE TABLE managed_request_seats (
    authority_id uuid NOT NULL REFERENCES managed_request_authorities(id) ON DELETE CASCADE,
    seat_id uuid NOT NULL REFERENCES seats(id),
    PRIMARY KEY(seat_id,authority_id)
);
CREATE INDEX managed_request_seats_by_authority ON managed_request_seats(authority_id);
CREATE TABLE managed_request_members (
    authority_id uuid NOT NULL REFERENCES managed_request_authorities(id) ON DELETE CASCADE,
    principal_id uuid NOT NULL REFERENCES principals(id),
    PRIMARY KEY(authority_id,principal_id)
);

CREATE FUNCTION seat_request_granted(seat uuid, actor uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT EXISTS(SELECT 1 FROM request_allowlist a WHERE a.seat_id=$1 AND a.principal_id=$2)
        OR EXISTS(SELECT 1 FROM managed_request_seats s
            JOIN managed_request_authorities a ON a.id=s.authority_id
            JOIN managed_request_members m ON m.authority_id=a.id
            WHERE s.seat_id=$1 AND m.principal_id=$2 AND a.expires_at>statement_timestamp())
$$;
