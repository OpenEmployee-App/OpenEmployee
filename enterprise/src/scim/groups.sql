CREATE TABLE IF NOT EXISTS oe_scim_groups (
    id uuid PRIMARY KEY,
    external_id text NOT NULL UNIQUE,
    display_name text NOT NULL
);

CREATE TABLE IF NOT EXISTS oe_scim_group_members (
    group_id uuid NOT NULL REFERENCES oe_scim_groups(id) ON DELETE CASCADE,
    employee_id uuid NOT NULL REFERENCES oe_scim_users(id),
    PRIMARY KEY(group_id,employee_id)
);
ALTER TABLE oe_scim_groups ADD COLUMN IF NOT EXISTS version uuid NOT NULL DEFAULT gen_random_uuid();
CREATE INDEX IF NOT EXISTS oe_scim_groups_by_employee ON oe_scim_group_members(employee_id,group_id);
