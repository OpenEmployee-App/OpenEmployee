-- Status only. Keep the renewal window in step with reserve_reader_refresh.
CASE
    WHEN i.id IS NULL THEN 'disconnected'
    WHEN g.identity_id IS NULL THEN
        CASE WHEN i.expires_at<=statement_timestamp() THEN 'expired' ELSE 'connected' END
    WHEN g.reconnect OR g.refresh_secret IS NULL OR g.lease_until<=statement_timestamp()
        OR g.consent_until<=statement_timestamp()+interval '2 minutes' THEN 'reconnect'
    WHEN g.lease IS NOT NULL THEN 'renewing'
    WHEN i.expires_at<=statement_timestamp()+interval '2 minutes' THEN 'renewable'
    ELSE 'connected'
END
