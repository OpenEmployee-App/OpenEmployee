-- Test-only state after a verified read, before independent human review.
WITH t AS (
    SELECT t.id,t.revision,t.seat_id,s.principal_id
    FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1
), p AS (
    INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
    SELECT gen_random_uuid(),t.id,t.revision,1,'fixture-proof',
           '{"capability":"fixture.read"}','verified' FROM t RETURNING id
), a AS (
    INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
    SELECT gen_random_uuid(),p.id,t.seat_id,1,'verified',gen_random_uuid(),'fixture'
    FROM p,t RETURNING id
), r AS (
    INSERT INTO receipts(attempt_id,verified,evidence)
    SELECT id,true,'{"source":"fixture-readback"}' FROM a RETURNING attempt_id
)
INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by)
SELECT t.id,t.revision,$2,ARRAY[r.attempt_id],t.principal_id FROM t,r
