ALTER TABLE swarm_children ADD COLUMN task_id uuid REFERENCES tasks(id);
CREATE UNIQUE INDEX swarm_child_task ON swarm_children(task_id) WHERE task_id IS NOT NULL;
