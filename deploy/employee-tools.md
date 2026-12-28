# Manage an AI employee's tools

Use the read-only **Connected tools** catalogue to answer "Can this employee
look up a Linear issue?" or "Would renaming the issue need a review?" A
company administrator or the employee's team owner can inspect it. Being in
the directory, requesting a task or reviewing one does not grant access.

## Change MCP access

In Community, a company administrator or the employee's team owner can
change which approved scopes an employee has. A company administrator
first [registers the server and approves the team's resources](connectors.md#approved-mcp-tools).
The [invoice definition](../fixtures/mcp/invoice-connection.json) uses
`update_invoice`. The employee's published role must separately declare
`billing.reconcile` to add that capability. Importing the example does not
change a role or assign access.

1. In **AI employees > Manage**, open **MCP tools**. Select the server
   and **Choose scopes** or **Edit scopes** for the named tool.
2. Check each resource, capability, expiration, restricted input names
   and approval requirement. **Exact item** excludes children. An existing
   **Removal only** scope can be kept or dropped but cannot be added again
   under current rules.
3. Choose **Review changes**. Check **Add**, **Keep** and **Remove**, then
   **Save access**. To remove every scope of that tool on this server,
   use **Turn off tool > Confirm turn off**. Other employees, other tools
   and team approvals stay as they were.

**On** means at least one scope is selected and none are restricted to
removal. **Removal only** means every listed scope is an existing
assignment that current rules no longer allow you to add. **Limited**
means the list includes both kinds of scopes. If you uncheck a removal-only
scope by mistake, use **Cancel** to discard your edits and reload the current
selection. After saving, you cannot add it back under the same rules.

After saving, the editor checks the current selection again. If another
editor has changed it or the tool has left the page, check the current
scopes before editing again. OpenEmployee does not repeat the save.

Two capabilities on the
same server can refer to the same tool name. For example, removing
`billing.reconcile` while keeping an `orders.adjust` alias for
`update_invoice` leaves that tool on. Check each server separately.
Use **Connected tools** to see current live availability; a paused
employee can have selected scopes without live tools.

Additions require a safe checkpoint: no task lease, dispatch in progress,
uncertain write, or queued, running or uncertain workspace code job.
If work blocks an addition, the whole change is rejected. Save urgent
removals separately. Removing
access can stop a call before dispatch but cannot undo one already sent.
An actual change invalidates outstanding proposals for this employee.
When Enterprise policy requires release signoff, an addition pauses the
employee for approval and a separate resume. A removal never resumes work.

### Change one tool through the API

Use `GET /api/v1/seats/{seat_id}/mcp-tools?limit=5`. This editor is for
existing, non-retired employees outside replay mode. Pages count servers
(default 5, bounded to 1-20), not individual scopes. Follow `next_after`
as `after` until null. Servers without a visible choice do not take a slot.
Each item includes the server
`connection_id`, tool `name`, `revision` and all its eligible bindings.
`enabled` describes the employee's current selection. Only add a binding
with `can_enable: true`. Restricted inputs are named without their values.

Send `PUT /api/v1/seats/{seat_id}/mcp-tools` for **one** server and tool.
Replace these examples with the IDs and revision from that employee's GET:

```json
{
  "connection_id": "00000000-0000-4000-8000-000000000002",
  "name": "update_invoice",
  "expected_revision": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "enabled_bindings": ["00000000-0000-4000-8000-000000000003"]
}
```

Send the **complete desired set** of distinct binding IDs for this tool,
including any aliases you want to keep. Omitting an enabled ID removes it;
`[]` turns off the tool. Additions cannot take the employee above 128
active bindings across all connections.

Success returns 204. On 409, refresh and check the scopes, in-progress work
and binding limit before reviewing again. If the reply is lost, use
**Refresh access** or repeat the GET. Compare the enabled IDs with the intended
set. A match confirms the current state, not who saved it. If they differ,
review the new state before another PUT. Never reuse an old revision.

## Search connected tools

In **AI employees**, find the employee, choose **Manage** and open
**Connected tools**. Search by app or action. **Details** shows input
counts, expiration and the binding reference. The open list hides tools
as their access expires according to the browser clock, without calling
an app or model. **Refresh tools** checks current grants again, including
earlier withdrawals. Every use still requires a server-side check.
Practice employees have no live catalogue.

With your regular authenticated API client, request:

```http
GET /api/v1/seats/{seat_id}/tools?q=issue&limit=10
```

For example, a supervised employee with one approved rename binding can return:

```json
{
  "items": [
    {
      "id": "b23b0582-0514-4a6a-8dd9-c7b63a637a8f",
      "title": "Rename an issue",
      "capability": "tracker.issue.rename",
      "provider": "linear",
      "effect": "write",
      "review": "required",
      "scope": "exact",
      "required_inputs": 1,
      "optional_inputs": 0,
      "expires_at": null
    }
  ],
  "next_after": null
}
```

- Omit `q` to browse. Search matches a literal, case-insensitive substring
  of the title, capability or provider. Use at most 128 UTF-8 bytes and no
  control characters. Hidden configuration is never searched.
- The default page size is 25. A supplied unsigned `limit` is bounded to
  1 through 50. Repeat the same request with `after={next_after}` until
  the cursor is null. Start over when changing search terms.
- Each row identifies a deployed binding, in ascending binding ID order.
  Two bindings to the same tool can have different scopes. Match the ID
  against the team's [approved setup choices](README.md) if necessary.
  The cursor is only a position; every page checks access again.
- A missing employee and one you cannot manage both return 404. A
  successful response uses `Cache-Control: private, no-store`. Administrator
  inspection records the employee and displayed binding IDs, without the
  search text or private configuration.

## Interpret a result

`read` and `write` describe the registered operation. For example, Linear's
exact issue query is a read despite its HTTP method. A write-capable MCP
tool stays a write even when its name suggests otherwise. `required` means
the binding, mode, public web rules or company policy already require review.
`checked_at_use` means the broker must still decide for the specific request.
Neither value permits execution.

`exact` covers a named resource and `subtree` includes permitted descendants.
Input counts cover the registered arguments, including those made mandatory
by restricted values. Resource identifiers, argument names and allowed
values, connection labels, endpoints, credentials and raw definitions are
not returned. A null expiry means the binding has no fixed expiry; it can
still be revoked.

## Why a tool may be missing

The catalogue starts with an active employee, the currently installed role,
the available primary model and a matching deployed grant. It checks team
scope, the current connection and operation, expiry, model data rules and
company restrictions. A paused employee, pending release or replay-only
employee has no listed live operations. Shadow employees show reads only.
Team-wide choices that were never deployed, role capabilities without a
grant and inverse-only corrections do not appear.

This view covers connector configuration, not workspace services, task
controls or every built-in skill. It does not switch to a fallback, inspect
an active task's pinned model, contact an app, test its availability, or
spend model credits. A listed tool can still require a specific task,
workspace, evidence, budget or approval. Normal checks at proposal and
dispatch still apply. See [connector setup](connectors.md).
