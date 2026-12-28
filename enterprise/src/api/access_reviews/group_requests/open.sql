-- Select every requested route against the same current membership and clock.
WITH stamp AS (SELECT clock_timestamp() AS at),
requested AS (
    SELECT * FROM jsonb_to_recordset($1::jsonb) AS w(
        group_id uuid,group_revision bigint,seat_id uuid,seat_revision bigint,roster text,
        reviewer_id uuid,review_minutes int,remind_minutes int)
), times AS (
    SELECT w.*,s.at AS opened,s.at+make_interval(mins=>$2) AS starts,
           least(s.at+make_interval(mins=>$2+w.review_minutes),$3) AS due
    FROM requested w CROSS JOIN stamp s
)
INSERT INTO oe_group_request_reviews(
    group_id,group_revision,group_label,seat_id,seat_revision,seat_label,roster,member_count,
    owner_id,owner_revision,reviewer_id,reviewer_revision,account_revision,
    license_id,license_revision,stream_epoch,purpose,reference,opened_at,deadline,
    campaign_id,starts_at,remind_at)
SELECT g.group_id,g.group_revision,g.group_label,g.seat_id,g.seat_revision,g.seat_label,g.roster,g.member_count,
       a.id,a.identity_revision,r.id,r.identity_revision,k.revision,$5,$6,t.stream_epoch,$7,$8,
       w.opened,w.due,$9,CASE WHEN $9::uuid IS NOT NULL THEN w.starts END,
       CASE WHEN w.remind_minutes IS NOT NULL THEN greatest(w.starts,w.due-make_interval(mins=>w.remind_minutes)) END
FROM times w JOIN oe_group_review_grants g USING(group_id,group_revision,seat_id,seat_revision)
JOIN principals a ON a.id=$4 AND a.kind='admin' AND a.enabled
JOIN principals r ON r.id=w.reviewer_id AND r.enabled AND r.kind='employee'
JOIN local_passkey_accounts k ON k.principal_id=r.id AND NOT k.suspended
JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required
WHERE encode(g.roster,'hex')=w.roster AND w.starts<w.due
  AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=r.id)
  AND NOT EXISTS(SELECT FROM oe_review_accounts(r.id) linked WHERE linked.id=ANY(g.members))
  AND NOT EXISTS(SELECT FROM oe_group_review_state prior
    WHERE prior.group_id=g.group_id AND prior.seat_id=g.seat_id
      AND prior.status IN ('pending','scheduled') AND prior.license_id=$5 AND prior.license_revision=$6)
ORDER BY g.group_id,g.seat_id
RETURNING id,group_id,seat_id
