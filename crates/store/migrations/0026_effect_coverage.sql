CREATE EXTENSION IF NOT EXISTS btree_gist;

-- A whole-record effect intersects every field. Hash collisions only narrow
-- concurrency, since two different fields can then be treated as overlapping.
CREATE FUNCTION effect_coverage(fields text[]) RETURNS int8multirange
LANGUAGE sql IMMUTABLE STRICT SET search_path = pg_catalog AS $$
    SELECT COALESCE(range_agg(int8range(key,key,'[]')), '{(,)}'::int8multirange)
    FROM (SELECT hashtext(lower(name COLLATE "C"))::bigint AS key FROM unnest(fields) AS entries(name)) keys
$$;

ALTER TABLE attempts ADD COLUMN affected_fields text[] NOT NULL DEFAULT '{}';
ALTER TABLE attempts ADD COLUMN affected_coverage int8multirange
    GENERATED ALWAYS AS (effect_coverage(affected_fields)) STORED;
ALTER TABLE attempts ADD CONSTRAINT attempts_open_effects_exclude
    EXCLUDE USING gist (connection WITH =, resource WITH =, affected_coverage WITH &&)
    WHERE (outcome IN ('dispatching','uncertain'));

DROP INDEX attempts_effect_lock;
