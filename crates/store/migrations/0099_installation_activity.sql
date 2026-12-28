-- Shared by every API replica. A new UTC day replaces the one prior snapshot.
CREATE TABLE installation_activity (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    usage_since timestamptz,
    report_day date,
    report_id uuid,
    humans integer CHECK (humans >= 0),
    agents integer CHECK (agents >= 0),
    tasks_created integer CHECK (tasks_created >= 0),
    tasks_completed integer CHECK (tasks_completed >= 0),
    attempts smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    next_attempt_at timestamptz,
    delivered_at timestamptz,
    CHECK ((tasks_created IS NULL) = (tasks_completed IS NULL)),
    CHECK (tasks_created IS NULL OR usage_since IS NOT NULL),
    CHECK (num_nonnulls(report_day,report_id,humans,agents) IN (0,4)),
    CHECK (delivered_at IS NULL OR next_attempt_at IS NULL)
);
INSERT INTO installation_activity DEFAULT VALUES;
