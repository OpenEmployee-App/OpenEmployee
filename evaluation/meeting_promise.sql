-- Postconditions for a fresh, single-scenario promise_room fixture.
BEGIN READ ONLY;
SELECT set_config('openemployee.promise_case', :'scenario', true);
DO $$
DECLARE
    scenario text := current_setting('openemployee.promise_case');
    promise meeting_promises%ROWTYPE;
    visit meeting_visits%ROWTYPE;
    receipts text[];
    expected text[] := ARRAY['commitment.recorded','meeting.started'];
BEGIN
    SELECT * INTO STRICT promise FROM meeting_promises;
    SELECT * INTO STRICT visit FROM meeting_visits;
    IF scenario NOT IN ('submitted','interrupted','changed','wrong')
        OR visit.id<>promise.visit_id OR promise.task_id<>visit.task_id
        OR promise.approved_at>visit.started_at OR visit.ended_at IS NULL
        OR visit.room<>'planning' OR promise.words<>'I will prepare a written update within 24 hours.'
        OR NOT EXISTS (SELECT FROM tasks t JOIN commitments c ON c.id=promise.commitment_id
            WHERE t.id=promise.follow_up AND t.parent_id=visit.task_id
            AND t.seat_id=visit.seat_id AND c.seat_id=visit.seat_id
            AND t.state='queued' AND c.state='planned'
            AND c.created_by=visit.approved_by AND t.requester_id=visit.approved_by
            AND t.created_at<=visit.started_at AND c.created_at<=visit.started_at
            AND c.due_at BETWEEN promise.approved_at+interval '23 hours 59 minutes' AND promise.approved_at+interval '24 hours')
        OR (SELECT count(*) FROM commitment_tasks WHERE commitment_id=promise.commitment_id
            AND task_id IN (promise.task_id,promise.follow_up))<>2 THEN
        RAISE EXCEPTION 'expected a single preexisting, open promise with the original worker and follow-up';
    END IF;
    IF scenario<>'wrong' THEN
        expected:=array_append(expected,'meeting.promise_attempted');
        IF promise.recipient<>'colleague' OR promise.room_sid IS NULL OR promise.participant_sid IS NULL
            OR promise.attempted_at NOT BETWEEN visit.started_at AND visit.ended_at THEN
            RAISE EXCEPTION 'missing pinned recipient or dispatch';
        END IF;
    ELSIF promise.attempted_at IS NOT NULL THEN
        RAISE EXCEPTION 'dispatch without reviewed attendee';
    END IF;
    IF scenario='submitted' THEN
        expected:=array_append(expected,'meeting.promise_submitted');
    END IF;
    expected:=array_append(expected,'meeting.ended');
    SELECT array_agg(event ORDER BY seq) INTO receipts FROM history
      WHERE task_id=visit.task_id AND detail->>'visit'=visit.id::text
        AND event IN ('commitment.recorded','meeting.started','meeting.promise_attempted','meeting.promise_submitted','meeting.ended')
        AND actor_id=CASE WHEN event='commitment.recorded' THEN visit.approved_by ELSE visit.principal_id END;
    IF receipts IS DISTINCT FROM expected OR (promise.submitted_at IS NOT NULL)<>(scenario='submitted') THEN
        RAISE EXCEPTION 'inconsistent promise dispatch, completion or actor';
    END IF;
END;
$$;
COMMIT;
SELECT 'PASS: exact scope, promise and follow-up precede host, no replay, attributed delivery state' AS result;
