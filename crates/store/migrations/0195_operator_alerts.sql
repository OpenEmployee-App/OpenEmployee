-- Delivery is opt-in and follows the same device lifetime as Work Desk.
ALTER TABLE operator_devices
    DROP CONSTRAINT operator_devices_push_channel_check,
    ADD CONSTRAINT operator_devices_push_channel_check
        CHECK (push_channel IN ('apns','apns_sandbox','fcm')),
    ADD COLUMN alert_check_at timestamptz NOT NULL DEFAULT clock_timestamp();

CREATE INDEX operator_alert_check ON operator_devices(push_channel,alert_check_at,id)
    WHERE push_channel IS NOT NULL AND revoked_at IS NULL;

CREATE TABLE operator_alerts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    device_id uuid NOT NULL REFERENCES operator_devices(id) ON DELETE CASCADE,
    task_id uuid NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    revision bigint NOT NULL,
    requested_at timestamptz NOT NULL,
    attempted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    result text NOT NULL DEFAULT 'unconfirmed' CHECK (result IN ('accepted','refused','unconfirmed')),
    UNIQUE (device_id,task_id,revision,requested_at)
);
