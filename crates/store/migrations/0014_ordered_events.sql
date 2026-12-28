ALTER TABLE history ADD COLUMN stream_seq bigint;
UPDATE history SET stream_seq=seq WHERE task_id IS NOT NULL;

CREATE TABLE task_event_heads (
    task_id uuid PRIMARY KEY REFERENCES tasks(id),
    head bigint NOT NULL CHECK (head > 0)
);
INSERT INTO task_event_heads(task_id,head)
SELECT task_id,max(stream_seq) FROM history WHERE task_id IS NOT NULL GROUP BY task_id;

-- Global sequence allocation can race transaction commit. Serialize each task's
-- cursor so a subscriber advancing past a visible event cannot miss a late one.
CREATE FUNCTION set_task_event_sequence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.task_id IS NOT NULL THEN
        INSERT INTO task_event_heads(task_id,head) VALUES(NEW.task_id,1)
        ON CONFLICT(task_id) DO UPDATE SET head=task_event_heads.head+1
        RETURNING head INTO NEW.stream_seq;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER task_event_sequence BEFORE INSERT ON history
FOR EACH ROW EXECUTE FUNCTION set_task_event_sequence();

CREATE UNIQUE INDEX task_event_stream ON history(task_id,stream_seq) WHERE task_id IS NOT NULL;
