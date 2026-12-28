CREATE TABLE workspace_browser_jobs (
    proposal_id uuid PRIMARY KEY REFERENCES proposals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    lease_id uuid UNIQUE NOT NULL REFERENCES workspace_leases(id),
    path text NOT NULL,
    etag text NOT NULL,
    page text CHECK (octet_length(page) BETWEEN 1 AND 32768),
    page_sha256 text NOT NULL,
    state text NOT NULL CHECK (state IN ('queued','matched','held','consumed')),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='queued') = (page IS NOT NULL))
);
CREATE INDEX browser_ready ON workspace_browser_jobs(seat_id,created_at) WHERE state='queued';
