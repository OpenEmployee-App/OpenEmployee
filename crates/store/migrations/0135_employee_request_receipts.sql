-- Desk replies and chat callbacks compete over the same chat_cards row.
-- Keep desk idempotency independent of a provider's event identifiers.
CREATE TABLE employee_request_receipts (
    employee_id uuid NOT NULL REFERENCES principals(id),
    request_id uuid NOT NULL,
    card_id uuid NOT NULL REFERENCES chat_cards(id),
    fingerprint text NOT NULL,
    PRIMARY KEY (employee_id, request_id)
);

CREATE INDEX employee_request_inbox ON chat_cards(employee_id,expires_at,created_at,id)
    WHERE state IN ('offered','accepted') AND proposal_id IS NULL;

-- Both paging and the final state transition use this projection. The
-- recipient gets the shared instruction, never the parent task or chat ref.
CREATE VIEW employee_request_inbox_items AS
SELECT c.id,c.employee_id,c.instruction,i.name AS requested_by,c.state,c.expires_at,c.created_at
FROM chat_cards c
JOIN verified_employee_sessions v ON v.principal_id=c.employee_id
    AND v.session_id=nullif(current_setting('openemployee.reader_session',true),'')::uuid
JOIN chat_card_settings g ON g.connection_id=c.connection_id AND g.revision=c.settings_revision
JOIN connections k ON k.id=c.connection_id AND k.enabled
JOIN chat_actor_directory a ON a.connection_id=k.id AND a.provider=k.provider
    AND a.employee_id=c.employee_id AND a.external_actor=c.external_actor
JOIN tasks t ON t.id=c.task_id AND t.seat_id=c.seat_id AND t.revision=c.revision
JOIN seats s ON s.id=t.seat_id AND NOT s.paused AND s.policy_revision=c.policy_revision
JOIN principals w ON w.id=s.principal_id AND w.enabled
JOIN principals i ON i.id=c.issued_by AND i.enabled
WHERE c.proposal_id IS NULL AND c.state IN ('offered','accepted')
  AND t.state='waiting' AND c.expires_at>statement_timestamp()
  AND (k.team_id IS NULL OR k.team_id=s.team_id)
  AND (i.kind='admin' OR (i.kind='employee' AND EXISTS (
      SELECT 1 FROM memberships m WHERE m.principal_id=i.id AND m.team_id=s.team_id
      AND m.role IN ('owner','reviewer'))))
  AND task_knowledge_readable(t.id,c.employee_id) AND task_knowledge_current(t.id);
