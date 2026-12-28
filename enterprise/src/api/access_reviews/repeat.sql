-- Called under the local-role write barrier after locking the participants.
-- Compare the original appointment even after "keep" recorded a final outcome.
WITH due_cycle AS MATERIALIZED (
    SELECT c.*,clock_timestamp() AS observed
    FROM oe_access_review_cycles c WHERE c.id=$1 AND c.state='scheduled'
      AND c.scheduled_for<=clock_timestamp()
    FOR UPDATE
), source AS MATERIALIZED (
    SELECT a.* FROM due_cycle w JOIN oe_access_review_state a ON a.campaign_id=w.series_id
), checked AS (
    SELECT w.*,
      CASE
        WHEN (SELECT count(*) FROM source)<>w.item_count THEN 'appointment_changed'
        WHEN EXISTS(SELECT FROM source WHERE license_id<>$2 OR license_revision<>$3)
            THEN 'term_changed'
        WHEN EXISTS(SELECT FROM source WHERE invalid_reason IS NOT NULL)
            THEN (SELECT invalid_reason FROM source WHERE invalid_reason IS NOT NULL ORDER BY seq LIMIT 1)
        WHEN EXISTS(SELECT FROM source WHERE prior_expiry<=w.limit_until)
            THEN 'appointment_changed'
        WHEN EXISTS(SELECT FROM source a JOIN oe_access_review_state other
            ON other.role_id=a.role_id AND other.role_revision=a.role_revision
            WHERE other.license_id=$2 AND other.license_revision=$3
              AND other.status IN ('pending','scheduled'))
            THEN 'review_conflict'
      END AS fault
    FROM due_cycle w
), result AS (
    SELECT c.*,CASE WHEN c.observed>=c.deadline THEN 'missed'
                      WHEN c.fault IS NOT NULL THEN 'blocked'
                      ELSE 'opened' END AS outcome
    FROM checked c
), opened AS (
    INSERT INTO oe_access_reviews(role_id,role_revision,role_label,permissions,prior_expiry,
          subject_id,subject_revision,owner_id,owner_revision,reviewer_id,reviewer_revision,account_revision,
          license_id,license_revision,stream_epoch,purpose,reference,opened_at,deadline,limit_until,
          campaign_id,starts_at)
    SELECT a.role_id,a.role_revision,a.role_label,a.permissions,a.prior_expiry,
           a.subject_id,a.subject_revision,a.owner_id,a.owner_revision,a.reviewer_id,a.reviewer_revision,
           a.account_revision,a.license_id,a.license_revision,a.stream_epoch,a.purpose,a.reference,
           r.observed,r.deadline,r.limit_until,r.id,r.observed
    FROM result r CROSS JOIN source a WHERE r.outcome='opened' ORDER BY a.seq
    RETURNING id
), recorded AS (
    UPDATE oe_access_review_cycles c SET state=r.outcome,recorded_at=r.observed,
        reason=CASE WHEN r.outcome='blocked' THEN r.fault END
    FROM result r WHERE c.series_id=r.series_id AND c.state='scheduled'
      AND (c.id=r.id OR r.outcome='blocked')
    RETURNING c.id,c.state,c.item_count
)
SELECT state,item_count,(SELECT count(*) FROM opened) FROM recorded WHERE id=$1;
