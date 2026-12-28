# Confluence Cloud space synchronization

Use the `confluence` connector with the Cloud REST v2 base ending in
`/wiki/api/v2`. The connection needs `read:space:confluence` and
`read:page:confluence`, plus access to the intended space. Discover the
current spaces and select the numeric space ID. Configure a separate
indexing credential and bind each authorized reader's own identity.
Indexing a page does not grant a reader access to it.

This connector indexes visible text from current pages. It does not expand
macros, fetch attachments or follow links. The reviewed page operation
in [job actions](job-actions.md#confluence-cloud-v2) is a separate setup.

## Upgrade and recovery

Drain all older knowledge pollers before upgrading. Run a fresh scan of
each selected space after the upgrade. Older pollers can mark an unseen
page removed without checking its ID. A new scan can recover a current
page omitted by an earlier pass. Repeat the reader lookup to establish
current access.

Each poll lists up to 25 pages. The continuation can come from the HTTP
`Link` header or the response's `_links.next`. The previous and next links
can appear in separate header fields or one list. One trailing comma
is tolerated. Two next links, even identical ones, stop the scan.
If the header and body both supply a next cursor they must agree.
The poller uses only the cursor for the same
space and reconstructs the request. A repeated or expired cursor or an
overlap across batches restarts the scan. An invalid response does not
advance the saved position.

Moving an early page out of the space can shift another page behind the
cursor. Before retiring an omitted page, the poller checks that page's
ID, space and status without requesting the body. A current page still
in the selected space triggers a fresh scan. A verified move to another
space, archive, trash or deletion can retire the old entry. The poller
checks up to eight omitted pages per poll, for at most nine requests
including the listing. A saved scan with progress and no provider cursor
continues those checks without listing the space again.

Use **Refresh status** to check the last complete scan, pending items
and retry time. A missing page can be private: a 404 or refusal alone
does not establish removal. Check the indexing identity's access and
retry. A throttle leaves the current batch pending and preserves the
longer of the local delay and the server's retry interval across restart.
Cached and in-flight reader checks for omitted pages are invalidated.
A refused listing or inconsistent traversal can also invalidate checks
across the space.

The listing is not a snapshot. A new page that was never indexed may
wait for the next traversal. Repeated ambiguous responses can keep a
scan pending. Local verification uses a loopback service and disposable
PostgreSQL; tenant scopes, quotas and visibility of archived pages need
separate verification.
