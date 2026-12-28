-- Read-only postconditions for the one-visit disposable fixture. An ended
-- local visit alone is not proof that the second participant saw it leave.
BEGIN READ ONLY;
DO $$
DECLARE
    visit meeting_visits%ROWTYPE;
    receipts text[];
BEGIN
    SELECT * INTO STRICT visit FROM meeting_visits;
    IF NOT (visit.listen AND visit.speak AND visit.transcript_seconds > 0)
        OR visit.started_at IS NULL OR visit.revoked_at IS NULL OR visit.ended_at IS NULL
        OR visit.started_at > visit.revoked_at OR visit.revoked_at > visit.ended_at
        OR EXISTS (SELECT FROM meeting_transcripts) THEN
        RAISE EXCEPTION 'expected one revoked, ended visit and no retained segments';
    END IF;
    SELECT array_agg(event ORDER BY seq) INTO receipts FROM history
    WHERE task_id = visit.task_id AND detail->>'visit' = visit.id::text
        AND event IN ('meeting.authorized','meeting.started','meeting.revoked','meeting.ended')
        AND actor_id = CASE WHEN event IN ('meeting.authorized','meeting.revoked')
            THEN visit.approved_by ELSE visit.principal_id END;
    IF receipts IS DISTINCT FROM ARRAY[
        'meeting.authorized','meeting.started','meeting.revoked','meeting.ended'
    ] OR NOT EXISTS (
        SELECT FROM history WHERE task_id = visit.task_id AND event = 'meeting.transcript_read'
            AND actor_id = visit.approved_by AND detail->>'visit' = visit.id::text
    ) OR EXISTS (
        SELECT FROM history WHERE event LIKE 'meeting.%' AND
            (detail::text LIKE '%Test turn%' OR detail ?| ARRAY['token','api_secret','text'])
    ) THEN
        RAISE EXCEPTION 'missing or misattributed receipts, or private data in history';
    END IF;
END;
$$;
COMMIT;
SELECT 'PASS: owner and worker history; one revoked and ended visit; no retained segments' AS result;
