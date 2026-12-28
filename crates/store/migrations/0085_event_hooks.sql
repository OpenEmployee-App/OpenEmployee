-- Operational events for one named seat. Registration alone never enables
-- delivery. Every activation starts a new epoch without historical backfill.
CREATE TABLE event_hooks (
    id uuid PRIMARY KEY,
    label text NOT NULL CHECK(length(label) BETWEEN 1 AND 160),
    seat_id uuid NOT NULL REFERENCES seats(id),
    team_id uuid NOT NULL REFERENCES teams(id),
    registered_by uuid NOT NULL REFERENCES principals(id),
    activated_by uuid REFERENCES principals(id),
    endpoint text NOT NULL,
    events text[] NOT NULL CHECK(cardinality(events) BETWEEN 1 AND 16),
    receiver_key text NOT NULL CHECK(length(receiver_key)=64),
    sender_key text NOT NULL CHECK(length(sender_key)=64),
    signing_seed bytea,
    revision bigint NOT NULL DEFAULT 1 CHECK(revision>0),
    state text NOT NULL DEFAULT 'paused' CHECK(state IN ('paused','active','revoked')),
    reason text NOT NULL DEFAULT 'not_activated',
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    CHECK((state='active')=(activated_by IS NOT NULL)),
    CHECK((state='revoked')=(signing_seed IS NULL))
);
CREATE INDEX enabled_hooks ON event_hooks(seat_id) WHERE state='active';
CREATE INDEX team_hooks ON event_hooks(team_id,created_at DESC);

CREATE TABLE hook_deliveries (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    hook_id uuid NOT NULL REFERENCES event_hooks(id),
    hook_revision bigint NOT NULL,
    task_id uuid NOT NULL REFERENCES tasks(id),
    task_revision bigint NOT NULL,
    stream_seq bigint NOT NULL,
    event text NOT NULL,
    occurred_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    state text NOT NULL DEFAULT 'pending'
        CHECK(state IN ('pending','sending','verified','failed','canceled')),
    attempts integer NOT NULL DEFAULT 0,
    ready_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    lease_until timestamptz,
    attempt_id uuid,
    last_result text,
    UNIQUE(hook_id,task_id,stream_seq),
    CHECK((state='sending')=(lease_until IS NOT NULL))
);
CREATE INDEX hook_due ON hook_deliveries(ready_at,id) WHERE state IN ('pending','sending');
CREATE INDEX hook_status ON hook_deliveries(hook_id,created_at DESC,id DESC);
CREATE INDEX hook_task_pending ON hook_deliveries(task_id) WHERE state IN ('pending','sending');

CREATE TABLE hook_attempts (
    id uuid PRIMARY KEY,
    delivery_id uuid NOT NULL REFERENCES hook_deliveries(id),
    number integer NOT NULL CHECK(number>0),
    signed_at bigint NOT NULL,
    body_sha256 text NOT NULL CHECK(length(body_sha256)=64),
    signature text NOT NULL CHECK(length(signature)=128),
    status smallint CHECK(status BETWEEN 100 AND 599),
    receipt text CHECK(length(receipt)=128),
    outcome text,
    finished_at timestamptz,
    UNIQUE(delivery_id,number)
);

-- The same filter applies to operator views (including aggregate counts)
-- and the independent dispatcher's final permission check.
CREATE FUNCTION hook_task_visible(work_id uuid, worker_id uuid, viewer uuid)
RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT EXISTS(SELECT 1 FROM tasks t
        WHERE t.id=work_id AND t.seat_id=worker_id
        AND task_knowledge_current(t.id) AND task_knowledge_readable(t.id,viewer)
        AND NOT EXISTS(SELECT 1 FROM task_delegations x WHERE x.task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM task_requested_sources x WHERE x.task_id=t.id))
$$;

-- Copy a fixed envelope only. History.detail, actor, title and task input
-- must never be copied into the outbox or reconstructed for a callback.
CREATE FUNCTION enqueue_hook_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.task_id IS NOT NULL AND NEW.event IN (
        'task.assigned','task.waiting','task.held','task.revised','task.canceled',
        'task.outcome_proposed','task.outcome_verified','task.manually_closed',
        'task.human_review_requested','effect.waiting_approval','effect.uncertain',
        'effect.reconciled','commitment.recorded','commitment.fulfilled','artifact.published'
    ) THEN
        INSERT INTO hook_deliveries(hook_id,hook_revision,task_id,task_revision,stream_seq,event,occurred_at)
        SELECT h.id,h.revision,t.id,t.revision,NEW.stream_seq,NEW.event,NEW.at
        FROM tasks t JOIN seats s ON s.id=t.seat_id AND NOT s.paused
            AND NOT s.release_pending AND s.mode IN ('supervised','autonomous')
        JOIN event_hooks h ON h.seat_id=s.id AND h.team_id=s.team_id
        WHERE t.id=NEW.task_id AND h.state='active' AND h.expires_at>clock_timestamp()
          AND NEW.event=ANY(h.events)
        ON CONFLICT DO NOTHING;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER enqueue_team_hook AFTER INSERT ON history
    FOR EACH ROW EXECUTE FUNCTION enqueue_hook_event();

CREATE FUNCTION cancel_hook_epoch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE hook_deliveries SET state='canceled',lease_until=NULL,last_result=NEW.reason
        WHERE hook_id=NEW.id AND state IN ('pending','sending') AND hook_revision<>NEW.revision;
    RETURN NEW;
END $$;
CREATE TRIGGER fence_hook_epoch AFTER UPDATE OF revision ON event_hooks
    FOR EACH ROW EXECUTE FUNCTION cancel_hook_epoch();

CREATE FUNCTION cancel_hook_attempt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE hook_attempts SET outcome='fenced',finished_at=clock_timestamp()
        WHERE id=OLD.attempt_id AND finished_at IS NULL;
    RETURN NEW;
END $$;
CREATE TRIGGER fence_sending_hook AFTER UPDATE OF state ON hook_deliveries
    FOR EACH ROW WHEN (OLD.state='sending' AND NEW.state='canceled') EXECUTE FUNCTION cancel_hook_attempt();

-- Re-adding an owner must not implicitly reactivate an old approval.
CREATE FUNCTION suspend_hook_owner() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.role='owner' AND (TG_OP='DELETE' OR NEW.role<>'owner'
        OR NEW.team_id<>OLD.team_id OR NEW.principal_id<>OLD.principal_id) THEN
        UPDATE event_hooks SET revision=revision+1,state='paused',activated_by=NULL,
            reason='permission_lost',changed_at=clock_timestamp()
        WHERE state='active' AND team_id=OLD.team_id AND activated_by=OLD.principal_id;
    END IF;
    RETURN NULL;
END $$;
CREATE TRIGGER suspend_hook_membership AFTER DELETE OR UPDATE ON memberships
    FOR EACH ROW EXECUTE FUNCTION suspend_hook_owner();

CREATE FUNCTION suspend_hook_identity() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE event_hooks SET revision=revision+1,state='paused',activated_by=NULL,
        reason='permission_lost',changed_at=clock_timestamp()
    WHERE state='active' AND (registered_by=OLD.id OR activated_by=OLD.id OR
        seat_id IN (SELECT id FROM seats WHERE principal_id=OLD.id));
    RETURN NEW;
END $$;
CREATE TRIGGER suspend_hook_principal AFTER UPDATE OF enabled,kind ON principals
    FOR EACH ROW WHEN (NOT NEW.enabled OR NEW.kind<>OLD.kind) EXECUTE FUNCTION suspend_hook_identity();

CREATE FUNCTION cancel_hook_transfer() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE hook_deliveries SET state='canceled',lease_until=NULL,last_result='task_moved'
        WHERE task_id=NEW.id AND state IN ('pending','sending');
    RETURN NEW;
END $$;
CREATE TRIGGER fence_hook_transfer AFTER UPDATE OF seat_id ON tasks
    FOR EACH ROW WHEN (NEW.seat_id<>OLD.seat_id) EXECUTE FUNCTION cancel_hook_transfer();

CREATE FUNCTION suspend_hook_seat() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE event_hooks SET revision=revision+1,state='paused',activated_by=NULL,
        reason='seat_changed',changed_at=clock_timestamp()
    WHERE state='active' AND seat_id=OLD.id;
    RETURN NEW;
END $$;
CREATE TRIGGER suspend_hook_on_pause AFTER UPDATE OF paused,release_pending,team_id,mode ON seats
    FOR EACH ROW WHEN (NEW.paused OR NEW.release_pending OR NEW.team_id<>OLD.team_id OR NEW.mode<>OLD.mode)
    EXECUTE FUNCTION suspend_hook_seat();
