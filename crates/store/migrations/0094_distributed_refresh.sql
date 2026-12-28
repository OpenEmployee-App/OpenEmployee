-- A fresh token identifies all unrefreshed remote batches through this
-- checkpoint. A late acknowledgement must not clear a newer batch.
ALTER TABLE knowledge_index_positions ADD COLUMN pending_refresh uuid;

-- During a rolling upgrade an older API may still try to switch the
-- active generation without checking the visibility fence.
CREATE FUNCTION require_visible_knowledge_index() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT FROM knowledge_index_positions
               WHERE generation_id = NEW.id AND pending_refresh IS NOT NULL) THEN
        RAISE EXCEPTION 'knowledge index still needs a refresh'
            USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER knowledge_index_visibility
BEFORE UPDATE OF state ON knowledge_hybrid_indexes
FOR EACH ROW WHEN (NEW.state = 'active')
EXECUTE FUNCTION require_visible_knowledge_index();
