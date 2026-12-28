# Teaching a portal form

In Role Studio, import `fixtures/portal/role.json`. Open **Teach a portal
form**, choose the `match` duty and `invoice.reconcile` action, and select
`fixtures/portal/original.html`. Select **Confirm match** and **Add to draft**.
The editor shows what to check after saving. Expand **Portal guides** to
review the control and its approved labels before publishing. Only the duty,
action, field name, type of control and approved button labels are recorded.
Use examples with generic labels. The example file, its form action and
input values stay in the operator's browser. The example is parsed in
an inert template. Original
scripts and event handlers never run.

`fixtures/portal/changed.html` moves the control into a different section,
reverses control order and adds the same button for another invoice.
`fixtures/portal/ambiguous.html` contains two indistinguishable actions. The
first change can be matched by its meaning and exact record. The second needs
review. Teach a reviewed alternative button label by repeating the flow on a
new example with the same duty and field. No CSS selector, absolute address,
origin, credential, task input, or actual permission is part of a guide.

## Teaching one choice

Start again from `fixtures/portal/role.json`. Choose `choice.html` in the same
folder, select **Confirm match**, and add the guide. This time the form offers
an invoice status from a dropdown. Now open `choice-changed.html`. The portal
has moved the submit button, reversed the choices, switched to radio buttons
and added another invoice. Choose **Record match** for `/invoices/1042` and
add it. The guide now recognizes both button labels. If both appear on the
same matching record, the worker must stop for review.

Teaching a choice does not authorize any of its values. The operation must
explicitly allow the approved code, such as `matched`. That exact code must
also be offered on the current record. The portal's default selection and the
visible option text are never used as the answer. The original text guide
cannot switch to choices automatically. Use a new draft to change the type
of control.

The form must have a single field, an unnamed submit button, an explicit
root-relative action and method POST. Use text, a bounded date or count, a single-select
dropdown or one radio group. Choices require 2 to 16 distinct, explicit non-secret codes,
each a short identifier such as `pending`. Multiple selections, hidden or
disabled controls, extra fields, action overrides, page-defined base URLs and
ambiguous fields are unsupported. A second unsupported POST to the same
record blocks the match. Use a typed connector for richer effects.
`fixtures/portal/operation.json` describes the separate operation and readback
that a company admin can bind to a role.
Importing or publishing the role does not create that binding.

## Teaching a delivery date

In the source examples or a v27 or later offline installation, open
`fixtures/portal/delivery-role.json` and teach with `delivery.html`.
Use `delivery-changed.html` to check the renamed button on order 1042.
The extra order 1043 is not the target. The separate operation example
is `delivery-operation.json`; the role alone cannot submit the date.

Use a role with the duty `schedule`, the capabilities `workspace.browser`
and `order.delivery.set`, and a check that the dispatch record for the
same order shows the approved date. Choose a sample HTML file such as:

```html
<form method="post" action="/orders/1042">
  <label>Promised delivery
    <input type="date" name="delivery_date" min="2028-02-27" max="2028-03-03">
  </label>
  <button>Save delivery date</button>
</form>
```

Select **Save delivery date**, check the duty and expected result, then
choose **Add to draft**. If the portal later moves the button and calls
it **Confirm arrival**, teach that label with another reviewed example.
The guide records the date field and accepted labels. The example date,
range and order number stay out of the role.

Bind the operation to one order. Use a required text argument named
`delivery_date` and allow 1 to 16 exact calendar dates in `YYYY-MM-DD`
format. Submit only that field to `/orders/{resource}` and compare it with
`/delivery_date` on a separate GET of `/dispatch/{resource}`. A reviewer
must approve the exact change even for an autonomous employee. The current
form must offer that day within its inclusive minimum and maximum. The
default date never supplies the answer.

Both bounds are required. Omit `step` or use `step="1"`. A missing or
invalid bound, another step, a linked list of suggested dates, disabled
validation or two matching actions on the same record stops the match.
Use a typed operation for time slots, time zones or additional effects.

## Teaching a stock count

Use a role with a counting duty, the capabilities `workspace.browser` and
`stock.count.set`, and an outcome check that the stock record for the
same item shows the exact approved quantity. Choose that duty and action
in **Teach a portal form**. Here is a complete local example page:

```html
<form action="/stock/1042" method="post">
  <label>Physical count
    <input type="number" name="quantity" min="0" max="60" value="17">
  </label>
  <button>Save count</button>
</form>
```

Choose **Save count**, review the expected result, then **Add to draft**.
If the page changes, teach the new label on the same record. The button
can move above the field. A second form for another item is not a match.
Two matching controls for the same item require review. The guide keeps
the field name, control kind `count` and approved labels with the action
and duty. The sample value, item ID and limits stay out of the role.

For this example the administrator registers this operation separately
and limits the grant to item `1042`:

```json
{
  "capability": "stock.count.set",
  "method": "post",
  "resource_depth": 1,
  "path": [{"kind":"literal","text":"stock"},{"kind":"resource"}],
  "arguments": {"quantity":{"kind":"integer","required":true,"allowed":[42]}},
  "body": {"quantity":{"$arg":"quantity"}},
  "verification": {
    "kind":"readback",
    "path":[{"kind":"literal","text":"counts"},{"kind":"resource"}],
    "pointer":"/quantity",
    "argument":"quantity"
  }
}
```

A human must approve each exact count, including in autonomous mode.
Allow 1 to 16 explicit integers from 0 through 1,000,000. Both inclusive
limits must be present on the current form as plain, nonnegative decimal
integers. Use the default step or `step="1"`. A changed range that no
longer includes the approved number stops the update. The default in the
form does not supply the count. Use a typed operation for fractional
quantities, combined updates or additional side effects.

## Running the guide

Register a `browser.form` connection with `POST /api/v1/connections`, an
approved base endpoint, and the operation from `fixtures/portal/operation.json`.
Bind `invoice.reconcile` to the exact permitted resource (example `1042`) and
restrict `status` to `matched`. Independently grant a Linux host with
`POST /api/v1/workspaces/{seat}/browser-grant` and a body such as
`{"host":"finance-linux","enabled":true}`. The browser grant does not allow
Python work. Install the current guest runner and Chromium at `/usr/bin/chromium`
inside the networkless Linux image. Use a Chromium executable that supports
headless operation under unprivileged user namespaces and the guest filesystem
described in `README.md`. Keep the browser sandbox enabled.

Only use this adapter with an app that serves a bounded, non-secret HTML view
(UTF-8, at most 32 KiB) at the exact record URL, returns a strong ETag, honors
`If-Match` on form POST, and supplies an independent JSON readback. The broker
fetches the page with the bound app identity after the normal decision. The
guest receives no app authorization header, cookie jar or network interface.
It inspects a detached template and returns only form descriptors, including
the currently offered codes or date bounds. They are used for the match
and do not become part of the guide. The guest cannot choose the app,
URL, data, or method. A single matching control can move
within the page. Its action must still be the exact record path. The broker
rechecks current authority and version, submits the one approved value, and
requires the declared readback to match.

**Readback contract for all guides:** return a complete HTTP 200 JSON
object with an `id` string equal to the target resource and the approved
field with its exact type and value. For example, the stock readback at
`/counts/1042` returns `{"id":"1042","quantity":42}`. The string `"42"`
does not confirm a number. Older portals that returned only the value
must add the record ID before enabling work. The gateway requests a fresh
read and saves only that ID and field. Partial or duplicate fields, the
wrong record or a missing confirmation leave a possible write in
reconciliation. Check the original record without resubmitting the form.
Scripts, login pages, multi-step navigation, and
arbitrary browsing are not supported by this adapter.

The queue removes the snapshot on completion, cancellation, restore, or the
controller's expiry sweep. Include the database in private backups. A restored
page must be requested again. The local portal test uses a simulated guest
reply and real loopback HTTP state. Test Chromium, network isolation and cold
boot separately on the target KVM host. Upgrade the guest runner with the
controller before teaching choices, dates or counts. An older runner cannot identify
new control types.
Previously published text guides omit the `control` field and keep their
original digest.
