ALTER TABLE swarm_runs
    ADD COLUMN reserved_provider_micros bigint NOT NULL DEFAULT 0 CHECK (reserved_provider_micros >= 0),
    ADD COLUMN reserved_tool_calls integer NOT NULL DEFAULT 0 CHECK (reserved_tool_calls >= 0),
    ADD COLUMN reserved_messages integer NOT NULL DEFAULT 0 CHECK (reserved_messages >= 0),
    ADD COLUMN reserved_storage_bytes bigint NOT NULL DEFAULT 0 CHECK (reserved_storage_bytes >= 0);
