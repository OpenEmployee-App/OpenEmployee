-- A count is derived from the whole named roster. Withhold a round with an
-- unreadable assignment before pagination or aggregation; never shrink it.
WITH readable_rounds AS NOT MATERIALIZED (
    SELECT r.* FROM team_rounds r
    WHERE task_knowledge_readable(r.task_id,$1)
      AND NOT EXISTS (
          SELECT FROM team_round_assignments a
          JOIN tasks t ON t.id=a.task_id JOIN seats s ON s.id=t.seat_id
          WHERE a.round_id=r.id AND (s.team_id<>r.team_id OR NOT task_knowledge_readable(a.task_id,$1))
      )
),
