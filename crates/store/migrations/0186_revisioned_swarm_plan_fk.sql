-- Bind each run to the exact immutable plan revision it started from.
-- Drop the old dependent key before changing the referenced primary key.
ALTER TABLE swarm_runs DROP CONSTRAINT swarm_runs_plan_id_fkey;
ALTER TABLE swarm_plans DROP CONSTRAINT swarm_plans_pkey;
ALTER TABLE swarm_plans ADD PRIMARY KEY (id, revision);
ALTER TABLE swarm_plans ADD CONSTRAINT swarm_plans_revision_fk UNIQUE (id, revision);

ALTER TABLE swarm_runs ADD COLUMN plan_revision bigint;
UPDATE swarm_runs r
SET plan_revision = p.revision
FROM swarm_plans p
WHERE p.id = r.plan_id;
ALTER TABLE swarm_runs ALTER COLUMN plan_revision SET NOT NULL;
ALTER TABLE swarm_runs ADD CONSTRAINT swarm_runs_plan_fk
    FOREIGN KEY (plan_id, plan_revision) REFERENCES swarm_plans(id, revision);
