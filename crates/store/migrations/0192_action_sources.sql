-- One compact, access-independent fence per task. No message, sender, URL,
-- query, file name, report or provider identifier is retained in this table.
-- Bits: direct 1, other intake 2, mail 4, web 8, document 16, delegation 32.
CREATE TABLE action_source_fences (
    task_id uuid PRIMARY KEY REFERENCES tasks(id) ON DELETE CASCADE,
    generation uuid NOT NULL DEFAULT gen_random_uuid(),
    kinds integer NOT NULL DEFAULT 0,
    withdrawn boolean NOT NULL DEFAULT false
);
CREATE INDEX IF NOT EXISTS intake_task_sources ON intake(task_id);
CREATE FUNCTION action_intake_kind(provider text) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN provider='direct' THEN 1
                WHEN provider IN ('google.gmail','microsoft.graph','mail','email') THEN 4
                WHEN provider IN ('handoff','peer','peer.delegation') THEN 32 ELSE 2 END
$$;
CREATE FUNCTION action_receipt_kind(capability text) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN capability IN ('web.read','web.search') THEN 8
                WHEN capability='mail.message.read' THEN 4 ELSE 0 END
$$;

-- Existing external work receives the same restrictions on upgrade. A
-- completed public read with no remaining receipt still cannot become clean.
WITH records AS (
    SELECT task_id,action_intake_kind(provider) kind,false lost FROM intake
    UNION ALL SELECT task_id,4,false FROM mail_items
    UNION ALL SELECT task_id,16,revoked_at IS NOT NULL FROM document_reviews
    UNION ALL SELECT task_id,32,false FROM task_delegations
    UNION ALL SELECT task_id,32,revoked_at IS NOT NULL FROM peer_delegations WHERE child_id IS NOT NULL
    UNION ALL SELECT child_id,32,revoked_at IS NOT NULL FROM peer_delegations WHERE child_id IS NOT NULL
    UNION ALL SELECT task_id,0,conflicting_evidence FROM task_follow_ups
    UNION ALL SELECT p.task_id,action_receipt_kind(p.effect->>'capability'),r.attempt_id IS NULL OR NOT r.verified
      FROM proposals p JOIN attempts a ON a.proposal_id=p.id LEFT JOIN receipts r ON r.attempt_id=a.id
      WHERE (r.attempt_id IS NOT NULL OR a.outcome='verified') AND action_receipt_kind(p.effect->>'capability')<>0
    UNION ALL SELECT task_id,4,false FROM history WHERE event='mail.received' AND task_id IS NOT NULL
)
INSERT INTO action_source_fences(task_id,kinds,withdrawn)
SELECT t.id,coalesce(bit_or(r.kind),0),coalesce(bool_or(r.lost),false)
FROM tasks t LEFT JOIN records r ON r.task_id=t.id GROUP BY t.id;

CREATE FUNCTION touch_action_source(target uuid,kind integer,lost boolean) RETURNS void
LANGUAGE sql AS $$
    UPDATE action_source_fences SET kinds=kinds|kind,generation=gen_random_uuid(),withdrawn=withdrawn OR lost
    WHERE task_id=target
$$;

CREATE FUNCTION record_action_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        INSERT INTO action_source_fences(task_id) VALUES(NEW.id);
    ELSIF NEW.parent_id IS DISTINCT FROM OLD.parent_id OR NEW.requester_id<>OLD.requester_id THEN
        PERFORM touch_action_source(NEW.id,0,OLD.parent_id IS NOT NULL OR NEW.requester_id<>OLD.requester_id);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER action_task_source AFTER INSERT OR UPDATE OF parent_id,requester_id ON tasks
    FOR EACH ROW EXECUTE FUNCTION record_action_task();

CREATE FUNCTION record_action_input() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    kind integer := TG_ARGV[0]::integer;
BEGIN
    IF TG_OP='UPDATE' AND NEW IS NOT DISTINCT FROM OLD THEN RETURN NULL; END IF;
    IF TG_OP<>'INSERT' THEN
        IF TG_TABLE_NAME='intake' THEN kind:=action_intake_kind(OLD.provider); END IF;
        PERFORM touch_action_source(OLD.task_id,kind,TG_OP='DELETE' OR OLD.task_id<>NEW.task_id OR TG_TABLE_NAME='intake');
    END IF;
    IF TG_OP<>'DELETE' THEN
        IF TG_TABLE_NAME='intake' THEN kind:=action_intake_kind(NEW.provider); END IF;
        PERFORM touch_action_source(NEW.task_id,kind,false);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER action_intake_source AFTER INSERT OR UPDATE OR DELETE ON intake
    FOR EACH ROW EXECUTE FUNCTION record_action_input('2');
CREATE TRIGGER action_mail_source AFTER INSERT OR UPDATE OR DELETE ON mail_items
    FOR EACH ROW EXECUTE FUNCTION record_action_input('4');
CREATE TRIGGER action_document_source AFTER INSERT OR UPDATE OR DELETE ON document_reviews
    FOR EACH ROW EXECUTE FUNCTION record_action_input('16');
CREATE TRIGGER action_delegated_source AFTER INSERT OR UPDATE OR DELETE ON task_delegations
    FOR EACH ROW EXECUTE FUNCTION record_action_input('32');
CREATE TRIGGER action_follow_up_source AFTER INSERT OR UPDATE OR DELETE ON task_follow_ups
    FOR EACH ROW EXECUTE FUNCTION record_action_input('0');

CREATE FUNCTION record_action_peer() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP<>'INSERT' AND OLD.child_id IS NOT NULL THEN
        PERFORM touch_action_source(OLD.task_id,32,TG_OP='DELETE' OR NEW.child_id IS DISTINCT FROM OLD.child_id);
        PERFORM touch_action_source(OLD.child_id,32,TG_OP='DELETE' OR NEW.child_id IS DISTINCT FROM OLD.child_id);
    END IF;
    IF TG_OP<>'DELETE' AND NEW.child_id IS NOT NULL THEN
        PERFORM touch_action_source(NEW.task_id,32,NEW.revoked_at IS NOT NULL);
        PERFORM touch_action_source(NEW.child_id,32,NEW.revoked_at IS NOT NULL);
    END IF;
    RETURN NULL;
END;
$$;
CREATE TRIGGER action_peer_source AFTER INSERT OR UPDATE OR DELETE ON peer_delegations
    FOR EACH ROW EXECUTE FUNCTION record_action_peer();

CREATE FUNCTION record_action_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    src record;
BEGIN
    IF TG_OP='UPDATE' AND NEW IS NOT DISTINCT FROM OLD THEN RETURN NULL; END IF;
    FOR src IN SELECT p.task_id,action_receipt_kind(p.effect->>'capability') kind
               FROM attempts a JOIN proposals p ON p.id=a.proposal_id
               WHERE a.id IN (OLD.attempt_id,NEW.attempt_id)
    LOOP
        IF src.kind<>0 THEN
            PERFORM touch_action_source(src.task_id,src.kind,TG_OP='DELETE' OR NOT NEW.verified
                OR (TG_OP='UPDATE' AND OLD.attempt_id<>NEW.attempt_id));
        END IF;
    END LOOP;
    RETURN NULL;
END;
$$;
CREATE TRIGGER action_receipt_source AFTER INSERT OR UPDATE OR DELETE ON receipts
    FOR EACH ROW EXECUTE FUNCTION record_action_receipt();
