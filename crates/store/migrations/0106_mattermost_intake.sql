-- The bot token is encrypted on connections, bound to the reviewed endpoint.
CREATE TABLE mattermost_ingress (
    connection_id uuid PRIMARY KEY REFERENCES connections(id),
    remote_team text NOT NULL,
    bot_id text NOT NULL,
    digest text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE mattermost_direct_routes (
    connection_id uuid NOT NULL REFERENCES mattermost_ingress(connection_id),
    external_actor text NOT NULL,
    conversation text NOT NULL,
    employee_id uuid NOT NULL REFERENCES principals(id),
    seat_id uuid NOT NULL REFERENCES seats(id),
    start_ms bigint NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000),
    cursor_ms bigint NOT NULL DEFAULT 0,
    revision bigint NOT NULL DEFAULT 1,
    lease_id uuid,
    lease_until timestamptz,
    next_poll timestamptz NOT NULL DEFAULT now(),
    failure text CHECK (failure IN ('authority','backlog','unavailable','conflict','restore')),
    PRIMARY KEY (connection_id, external_actor),
    UNIQUE (connection_id, conversation),
    CHECK ((lease_id IS NULL) = (lease_until IS NULL))
);
CREATE INDEX mattermost_due ON mattermost_direct_routes(next_poll, connection_id)
    WHERE failure IS NULL OR failure = 'unavailable';

-- A revoke/regrant between polls must not turn messages sent during the
-- gap into commands. Check net access after a transaction replaces groups.
CREATE FUNCTION hold_mattermost_routes() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE employee uuid; target uuid;
BEGIN
    CASE TG_TABLE_NAME
        WHEN 'principals' THEN employee := OLD.id;
        WHEN 'seats' THEN target := OLD.id;
        WHEN 'request_allowlist' THEN employee := OLD.principal_id; target := OLD.seat_id;
        WHEN 'local_group_members', 'managed_request_members' THEN employee := OLD.principal_id;
        WHEN 'local_group_requesters', 'managed_request_seats' THEN target := OLD.seat_id;
        ELSE NULL;
    END CASE;
    UPDATE mattermost_direct_routes r
        SET failure='authority',lease_id=NULL,lease_until=NULL,revision=r.revision+1
    FROM seats s,principals p,principals w
    WHERE (r.failure IS NULL OR r.failure='unavailable') AND s.id=r.seat_id AND p.id=r.employee_id
      AND w.id=s.principal_id AND (employee IS NULL OR p.id=employee OR w.id=employee)
      AND (target IS NULL OR r.seat_id=target)
      AND (NOT p.enabled OR NOT w.enabled OR (NOT s.company_requests AND NOT seat_request_granted(s.id,p.id)));
    RETURN NULL;
END
$$;
DO $$
DECLARE relation text;
BEGIN
    FOREACH relation IN ARRAY ARRAY['request_allowlist','local_group_members','local_group_requesters',
                                     'managed_request_members','managed_request_seats']
    LOOP
        EXECUTE format('CREATE CONSTRAINT TRIGGER mattermost_request_withdrawal
            AFTER DELETE ON %I DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW EXECUTE FUNCTION hold_mattermost_routes()',relation);
    END LOOP;
END
$$;
CREATE CONSTRAINT TRIGGER mattermost_closed_intake AFTER UPDATE ON seats
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (OLD.company_requests AND NOT NEW.company_requests)
    EXECUTE FUNCTION hold_mattermost_routes();
CREATE CONSTRAINT TRIGGER mattermost_departure AFTER UPDATE ON principals
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION hold_mattermost_routes();
CREATE CONSTRAINT TRIGGER mattermost_disabled_group AFTER UPDATE ON local_groups
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
    EXECUTE FUNCTION hold_mattermost_routes();
CREATE CONSTRAINT TRIGGER mattermost_expired_group AFTER UPDATE ON managed_request_authorities
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (NEW.expires_at<=clock_timestamp())
    EXECUTE FUNCTION hold_mattermost_routes();
