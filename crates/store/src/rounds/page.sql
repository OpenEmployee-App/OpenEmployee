page AS MATERIALIZED (
    SELECT * FROM authorized WHERE $6::uuid IS NULL OR (created_at,id) <
        (SELECT created_at,id FROM authorized WHERE id=$6)
    ORDER BY created_at DESC,id DESC LIMIT 26
),
