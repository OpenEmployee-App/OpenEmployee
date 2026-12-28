-- A watch authorizes only the native GitHub policy reader. There is no
-- general tool binding and these rows cannot be claimed as model tasks.
CREATE TABLE github_pull_watches (
    id uuid PRIMARY KEY,
    seat_id uuid NOT NULL REFERENCES seats(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    principal_id uuid NOT NULL REFERENCES principals(id),
    role_digest text NOT NULL,
    policy_revision bigint NOT NULL,
    approved_by uuid NOT NULL REFERENCES principals(id),
    connection_id uuid NOT NULL REFERENCES connections(id),
    repository text NOT NULL,
    repository_id text NOT NULL,
    target text NOT NULL,
    ci_config_sha256 text NOT NULL,
    minimum_approvals integer NOT NULL CHECK (minimum_approvals BETWEEN 1 AND 100),
    github jsonb NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    state text NOT NULL DEFAULT 'active' CHECK (state IN ('active','paused','revoked')),
    webhook_key bytea,
    request_key text NOT NULL,
    request_digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK ((state='active')=(webhook_key IS NOT NULL)),
    UNIQUE(approved_by,request_key)
);
CREATE UNIQUE INDEX github_pull_watch_active
    ON github_pull_watches(seat_id,repository_id,target) WHERE state='active';

CREATE TABLE github_pull_events (
    watch_id uuid NOT NULL REFERENCES github_pull_watches(id),
    delivery_id uuid NOT NULL,
    kind text NOT NULL,
    digest text NOT NULL,
    received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (watch_id,delivery_id)
);

CREATE TABLE github_pull_reviews (
    watch_id uuid NOT NULL REFERENCES github_pull_watches(id),
    number integer NOT NULL CHECK (number>0),
    generation bigint NOT NULL DEFAULT 1,
    pull_id text,
    announced_head text,
    head text,
    state text NOT NULL DEFAULT 'queued' CHECK (state IN
        ('queued','reading','pending','blocked','passed','unsupported','fork','closed','unavailable')),
    reason text,
    evidence jsonb,
    checked_at timestamptz,
    next_check_at timestamptz DEFAULT clock_timestamp(),
    failures integer NOT NULL DEFAULT 0,
    lease uuid,
    lease_until timestamptz,
    PRIMARY KEY (watch_id,number),
    CHECK ((lease IS NULL)=(lease_until IS NULL)),
    CHECK ((state='reading')=(lease IS NOT NULL)),
    CHECK (state<>'passed' OR (evidence IS NOT NULL AND head IS NOT NULL AND checked_at IS NOT NULL))
);
CREATE INDEX github_pull_due ON github_pull_reviews(next_check_at,watch_id,number)
    WHERE next_check_at IS NOT NULL;
CREATE INDEX github_pull_head ON github_pull_reviews(watch_id,head);
CREATE INDEX github_pull_announced ON github_pull_reviews(watch_id,announced_head);
CREATE INDEX github_pull_inflight ON github_pull_reviews(watch_id,lease_until) WHERE lease IS NOT NULL;

CREATE TABLE github_pull_backfills (
    watch_id uuid NOT NULL REFERENCES github_pull_watches(id),
    actor_id uuid NOT NULL REFERENCES principals(id),
    request_key text NOT NULL,
    revision bigint NOT NULL,
    page integer NOT NULL,
    queued integer NOT NULL CHECK (queued BETWEEN 0 AND 50),
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(watch_id,actor_id,request_key)
);

-- Pausing must also fence a call that returns after a quick resume.
CREATE FUNCTION fence_pull_reviews() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE github_pull_reviews j SET generation=generation+1,state='queued',lease=NULL,
        lease_until=NULL,next_check_at=clock_timestamp(),reason=NULL,evidence=NULL
    FROM github_pull_watches w WHERE w.id=j.watch_id AND w.seat_id=NEW.id AND w.state='active';
    RETURN NEW;
END
$$;
CREATE TRIGGER fence_pull_reviews_on_pause AFTER UPDATE OF paused ON seats
FOR EACH ROW WHEN (NEW.paused AND NOT OLD.paused) EXECUTE FUNCTION fence_pull_reviews();

CREATE VIEW github_pull_authority AS
SELECT w.id, s.name AS seat_name,
    w.state='active' AND w.principal_id=s.principal_id AND w.team_id=s.team_id
      AND w.role_digest=s.role_digest AND w.policy_revision=s.policy_revision
      AND p.enabled AND h.enabled AND h.kind='admin'
      AND s.mode IN ('supervised','autonomous') AND NOT s.release_pending
      AND r.pack->'capabilities' ? 'governance.pull.review'
      AND c.enabled AND c.provider='github.delivery' AND c.secret IS NOT NULL
      AND (c.team_id IS NULL OR c.team_id=w.team_id) AS authorized,
    s.paused
FROM github_pull_watches w JOIN seats s ON s.id=w.seat_id
JOIN principals p ON p.id=s.principal_id JOIN principals h ON h.id=w.approved_by
JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
JOIN connections c ON c.id=w.connection_id;
