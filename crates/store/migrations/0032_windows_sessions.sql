ALTER TABLE workspace_hosts DROP CONSTRAINT workspace_hosts_provider_check;
ALTER TABLE workspace_hosts ADD CONSTRAINT workspace_hosts_provider_check
    CHECK (provider IN ('simulated','libvirt','windows_attached','windows_provisioned'));

-- Retain the binding even after revocation so the controller can release it.
CREATE TABLE windows_bindings (
    seat_id uuid PRIMARY KEY REFERENCES seats(id),
    host text NOT NULL REFERENCES workspace_hosts(name),
    target text NOT NULL,
    dedicated boolean NOT NULL,
    enabled boolean NOT NULL
);
CREATE UNIQUE INDEX windows_dedicated_session ON windows_bindings (host,target) WHERE dedicated;
