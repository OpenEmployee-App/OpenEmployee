-- A directory-managed employee must never become a local account just
-- because the directory is offline or its license has expired.
CREATE TABLE local_employee_accounts (
    principal_id uuid PRIMARY KEY REFERENCES principals(id),
    revision uuid NOT NULL DEFAULT gen_random_uuid(),
    closed_at timestamptz
);

-- Only the Core account creation path records this event. Leave records
-- without affirmative provenance under their existing lifecycle authority.
INSERT INTO local_employee_accounts(principal_id)
SELECT DISTINCT p.id
FROM principals p JOIN history h ON h.detail->>'id'=p.id::text
WHERE p.kind='employee' AND h.event='employee.created';

CREATE FUNCTION guard_local_employee_status() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.enabled IS DISTINCT FROM NEW.enabled THEN
        UPDATE local_employee_accounts SET revision=gen_random_uuid()
        WHERE principal_id=OLD.id AND closed_at IS NULL;
        IF NOT FOUND AND NEW.enabled AND EXISTS (
            SELECT 1 FROM local_employee_accounts WHERE principal_id=OLD.id AND closed_at IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'a closed employee account cannot be reactivated';
        END IF;
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER guard_local_employee_status BEFORE UPDATE OF enabled ON principals
    FOR EACH ROW WHEN (OLD.kind='employee') EXECUTE FUNCTION guard_local_employee_status();
