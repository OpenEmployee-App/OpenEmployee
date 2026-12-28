-- Run as an authorized database owner against the chosen company database.
-- Do not run automatically on upgrade or in an empty restore target.
\set ON_ERROR_STOP on
BEGIN;
CREATE EXTENSION IF NOT EXISTS btree_gist;
CREATE EXTENSION IF NOT EXISTS vector;
DO $$
DECLARE
    installed text;
BEGIN
    SELECT extversion INTO STRICT installed FROM pg_extension WHERE extname='vector';
    IF string_to_array(installed,'.')::int[] < ARRAY[0,8] THEN
        RAISE EXCEPTION 'pgvector 0.8 or newer required, found %', installed;
    END IF;
END $$;
-- Exercise the exact distance operator and index kind used by the runtime.
CREATE TEMP TABLE oe_vector_setup_probe (v vector(2)) ON COMMIT DROP;
INSERT INTO oe_vector_setup_probe VALUES ('[1,0]'), ('[0,1]');
CREATE INDEX ON oe_vector_setup_probe USING hnsw(v vector_cosine_ops);
SET LOCAL hnsw.iterative_scan = 'strict_order';
SELECT v <=> '[1,0]'::vector AS closest_distance FROM oe_vector_setup_probe
ORDER BY v <=> '[1,0]'::vector LIMIT 1;
SELECT extname,extversion FROM pg_extension WHERE extname IN ('btree_gist','vector') ORDER BY extname;
COMMIT;
