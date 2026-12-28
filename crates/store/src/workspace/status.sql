-- Only the bound host can run this seat. Observe its controller's existing
-- single-bigint lock without acquiring it or waking the computer.
WITH selected AS (
    SELECT w.*,s.paused,NOT p.enabled AS disabled,s.release_pending,s.unbound_archive_until,
           h.capacity,h.warm_seconds,h.provider,
           d.state AS cleanup_state,
           d.archive_id IS NOT NULL AND
             (d.seat_id,d.host,d.principal_id,d.disk_id,d.generation,d.retired_until) IS DISTINCT FROM
             (s.id,w.host,s.principal_id,w.simulation_disk,w.generation,w.retired_until) AS cleanup_changed,
           hashtextextended('workspace-host:' || h.name,0) AS lock_key
    FROM seats s JOIN principals p ON p.id=s.principal_id
    LEFT JOIN workspaces w ON w.seat_id=s.id
    LEFT JOIN workspace_hosts h ON h.name=w.host
    LEFT JOIN workspace_archive_disposals d ON d.archive_id=w.archive_id
    WHERE s.id=$1
), snapshot AS (
    SELECT selected.*,
           CASE WHEN host IS NOT NULL THEN EXISTS (
               SELECT 1 FROM pg_locks a
               WHERE a.locktype='advisory' AND a.granted AND a.mode='ExclusiveLock'
                 AND a.database=(SELECT oid FROM pg_database WHERE datname=current_database())
                 AND a.objsubid=1 AND a.classid::bigint=((lock_key >> 32) & 4294967295)
                 AND a.objid::bigint=(lock_key & 4294967295)
           ) END AS controller_connected,
           ARRAY(
               SELECT DISTINCT l.purpose FROM current_workspace_leases l
               WHERE l.seat_id=$1
               ORDER BY l.purpose
           ) AS purposes
    FROM selected
)
SELECT statement_timestamp() AS observed_at,host,provider,state,paused,disabled,release_pending,
       coalesce(retired_until,unbound_archive_until) AS retired_until,
       CASE WHEN retired_until<=statement_timestamp() THEN
           CASE WHEN provider<>'simulated' OR archive_id IS NULL OR simulation_disk IS NULL
                     OR cleanup_changed OR cleanup_state IN ('manual','restored') THEN 'manual'
                WHEN cleanup_state='disposed' THEN 'disposed'
                WHEN EXISTS(SELECT FROM eligible_simulated_archives a WHERE a.seat_id=$1) THEN 'pending'
                ELSE 'blocked'
           END
       END AS archive_cleanup,
       controller_connected,purposes,warm_seconds,retry_after,
       idle_since+make_interval(secs=>warm_seconds) AS idle_until,
       coalesce(state='off' AND controller_connected AND cardinality(purposes)>0
           AND retired_until IS NULL AND NOT (paused OR disabled OR release_pending)
           AND (retry_after IS NULL OR retry_after<=statement_timestamp())
           AND (SELECT count(*) FROM workspaces queued
                WHERE queued.host=snapshot.host AND queued.state<>'off')>=capacity,false) AS waiting_for_capacity
FROM snapshot
