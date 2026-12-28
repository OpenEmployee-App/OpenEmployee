-- The earliest deadline bounds an all-or-nothing opening. The remaining
-- decision time and reminder for each route follow its own original window.
WITH due AS MATERIALIZED (
    SELECT c.*,clock_timestamp() AS observed FROM oe_group_review_cycles c
    WHERE c.id=$1 AND c.state='scheduled' AND c.scheduled_for<=clock_timestamp()
    FOR UPDATE
), original AS MATERIALIZED (
    SELECT a.* FROM due d JOIN oe_group_review_state a ON a.campaign_id=d.series_id
), checked AS (
    SELECT d.*,CASE
      WHEN (SELECT count(*) FROM original)<>d.item_count THEN 'route_changed'
      WHEN EXISTS(SELECT FROM original WHERE license_id<>$2 OR license_revision<>$3) THEN 'term_changed'
      WHEN EXISTS(SELECT FROM original WHERE invalid_reason IS NOT NULL)
        THEN (SELECT invalid_reason FROM original WHERE invalid_reason IS NOT NULL ORDER BY seq LIMIT 1)
      WHEN EXISTS(SELECT FROM oe_group_review_cycles c JOIN oe_group_request_reviews r ON r.campaign_id=c.id
           WHERE c.series_id=d.series_id AND r.outcome IN ('removed','withdrawn')) THEN 'route_changed'
      WHEN EXISTS(SELECT FROM original a JOIN oe_group_review_state other
           ON other.group_id=a.group_id AND other.seat_id=a.seat_id
           WHERE other.license_id=$2 AND other.license_revision=$3
             AND other.status IN ('pending','scheduled')) THEN 'review_conflict'
    END AS fault FROM due d
), result AS (
    SELECT c.*,CASE WHEN c.observed>=c.deadline THEN 'missed'
                    WHEN c.fault IS NOT NULL THEN 'blocked' ELSE 'opened' END AS outcome
    FROM checked c
), opened AS (
    INSERT INTO oe_group_request_reviews(group_id,group_revision,group_label,seat_id,seat_revision,
        seat_label,roster,member_count,owner_id,owner_revision,reviewer_id,reviewer_revision,
        account_revision,license_id,license_revision,stream_epoch,purpose,reference,opened_at,
        deadline,campaign_id,starts_at,remind_at)
    SELECT a.group_id,a.group_revision,a.group_label,a.seat_id,a.seat_revision,
        a.seat_label,a.roster,a.member_count,a.owner_id,a.owner_revision,a.reviewer_id,a.reviewer_revision,
        a.account_revision,a.license_id,a.license_revision,a.stream_epoch,a.purpose,a.reference,r.observed,
        w.deadline,r.id,r.observed,
        CASE WHEN a.remind_at IS NOT NULL
             THEN greatest(r.observed,w.deadline-(a.deadline-a.remind_at)) END
    FROM result r CROSS JOIN original a
    CROSS JOIN LATERAL (SELECT least(r.scheduled_for+(a.deadline-a.starts_at),$4) AS deadline) w
    WHERE r.outcome='opened' AND r.observed<w.deadline
    ORDER BY a.seq RETURNING id
), recorded AS (
    UPDATE oe_group_review_cycles c SET state=r.outcome,recorded_at=r.observed,
        reason=CASE WHEN r.outcome='blocked' THEN r.fault END
    FROM result r WHERE c.series_id=r.series_id AND c.state='scheduled'
      AND (c.id=r.id OR r.outcome='blocked')
    RETURNING c.id,c.state,c.item_count
)
SELECT state,item_count,(SELECT count(*) FROM opened) FROM recorded WHERE id=$1
