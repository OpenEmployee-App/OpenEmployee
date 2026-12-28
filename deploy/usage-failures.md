# What did failed model requests cost?

In **Company usage** or **Worker usage**, choose the period, model or
employee. The failed request line beneath the totals covers the entire
selection, including requests beyond the first page. Those charges already
contribute to **Known spend**.

Compare this with **Requests**. The reserved amount is the sum of the
original limits for requests in this report. It is not a charge or a
forecast. **Today's budget** also counts unused reservations and ignores
the report filters.

Under **Review missing usage**, select **Pending**, **No price** or
**No token count** to see the affected requests. **Pending** means there
is no completion record yet. A pending request can already have a price
or token counts. Its recorded price contributes to **Known spend**.
The other two filters count finished calls only and can overlap.
A provider may return a charge even if it cuts off a reply and supplies
no token counts. A missing price is not a zero charge. **Clear filter**
returns to your previous selection.

Choose **Review failures** to narrow the chart, rankings and request list
to invalid replies, unavailable models and rejections. An unfinished call
is pending, even if it has been waiting for a long time. A reservation that
was never used is not a call.

| Price | What you know |
| --- | --- |
| Reported | The provider or gateway supplied the amount, possibly zero. It is not a reconciled invoice. |
| Estimated | The amount uses the recorded tokens and the rates in effect for that request. A later rate change does not reprice it. |
| Free | The model profile was explicitly free and no provider charge was reported. |
| Unpriced | The call ended without enough information to determine the price. Its cost is unknown. |

For example, if three failures include a $0.04 reported charge, a $0.01
estimate and an unpriced request, the known subtotal is $0.05. That covers
two of the three failures. A subsequent successful call costing $0.03 raises
the known spend for all four attempts to $0.08. The failure subtotal stays
$0.05. The report counts each attempt independently. A shared task alone
does not establish which requests were retries.

Use **Cost source** to isolate one kind of price or **Review requests** to
find failures above the original reservation. **Clear failure filter** and
**Clear excess filter** remove just their respective restrictions. Today's
budget continues to show all reservations in its scope. Neither filter
changes budget limits, runs a model or retries a request.

Company reports require administrator access or **View company usage**.
They omit task links and worker identifiers. Worker reports require
administrator or team owner access. To inspect a particular task's
attempts, open it from **Recent requests** and expand **Usage and cost**.
The [task and source access checks](README.md#model-usage-and-spend)
still apply. Costs stay local.

## Reconcile a team total

In **Worker usage**, **All team usage** includes calls made for the team
without an AI employee, such as a knowledge search. The **Shared services**
row accounts for these calls separately. Select it to review only those
requests. A background study session still counts toward its employee,
even though it has no task.

In either dashboard, use **Filters > Charged to** to compare **AI employees**
with **Shared services** for the same dates and model. Company totals also
cover services without a team, including gateway requests. Selecting shared
services clears any individual employee filter. Today's employee budgets
still show only reservations made for those employees.

## Check one charge

In **Recent requests**, select the cost, **Awaiting price** or **Unknown**.
Each opening checks the current record and your access. The request counts
on the UTC day it started, even if it finished after midnight. In a worker
report, **Charged to** names the worker or **Shared services**. Transferring
the task does not move that charge. **Reserved** is the original allowance.

To investigate a disputed entry, open **Recent requests > Find by usage ID**.
Paste the full OpenEmployee usage ID from the cost dialog, a gateway receipt
or an individual statement comparison, then choose **Find request**.
This looks up one attempt across all pages of the selected report, keeping
your dates and filters. It never contacts a model provider. A missing match
can mean a different team, period or filter. Check those before changing
your selection. A provider request ID or idempotency key is not a usage ID.

With a keyboard, tab to the request's cost and press **Enter**. Focus starts
on **Close**. Press **Tab** to reach **Cost breakdown**, then use **Page Down**
or **End** to read the last lines. The heading and **Close** stay visible.
Press **Escape** to dismiss the dialog, or **Shift+Tab** and **Enter** to
use **Close**. Focus returns to the original cost unless the report needs
to refresh.

An estimate counts cached input separately from regular input. Reasoning
tokens are part of output. For example, 8,000 input tokens including 3,000
cached, plus 1,000 output tokens, at $2, $0.50 and $5 per million respectively,
cost $0.01 + $0.0015 + $0.005 = $0.0165. If cache use was not reported, the
estimate uses the regular rate for all input. Only administrators and
people with **Edit model rates** in addition to report access can see the rate
breakdown when a historical price is available.

If a pending request finishes or its price or token counts change,
closing the updated detail refreshes the report. Loading older requests
also refreshes from the first page when the totals have changed.
The keyboard shortcuts **Skip to older requests**
and **Back to usage breakdown** appear when focused.

## API

`GET /api/v1/usage?failed=true` applies the same restrictions to totals,
breakdowns, recent rows and pagination. Combine it with existing filters
such as `team`, `seat`, `cost`, `over` or `purpose`. Keep the filters when
passing `next_before` as `before`. Do not sum page subtotals.

Use `attribution=worker` or `attribution=shared` for calls with or without
an employee on the original reservation. Do not pair `seat` with
`attribution=shared`. The `series` entries with `dimension=attribution`
split the filtered total by these two keys. Only nonempty groups appear.
They do not add any task or employee identifiers to the company report.

Use `missing=pending`, `missing=price` or `missing=tokens` to filter the
report by incomplete data. The existing `cost=unknown` includes pending
calls with no price. The [`coverage` object](../schemas/runtime-v1.json)
(`UsageCoverage`) gives exact reservation amounts as decimal strings in
microdollars across all pages. Pending and finished requests without prices
have separate reservation subtotals. Requests without tokens may have a
known cost.

Each `series` row includes `pending`, `finished_unpriced` and
`finished_unmetered`. Use those counts directly. A pending request may
already have a price or token count, so subtracting all pending requests
from a missing-price total can hide a finished request. If an older
response omits the pending count, the desk still shows known charges
and request totals. Refresh to recover the status breakdown.

Each recent row returns `cost_nanos` as a decimal string or null. Parse
the string as an integer before converting to dollars. Earlier preview
versions sent JSON numbers, which could lose precision in browsers.

Every aggregate response includes [`failure_costs`](../schemas/runtime-v1.json)
(`UsageFailureCosts`). It is null when no calls in the selection failed.
The four price counts sum to `calls`. The reported and estimated amounts
are exact decimal strings in billionths of a US dollar, or null when that
source is absent. For a provider-reported zero the value is `"0"`.

`GET /api/v1/usage?request=<id>` returns a single `request` in the same
shape as a recent row, plus `team`, the UTC dispatch `day` and nullable
`finished_at`. Keep the date range and scope of the original report.
All supplied filters apply, so omit `missing=pending` when checking whether
an old request has since finished. A request outside the selection returns
404. Do not combine `request` and `before`. Company detail omits worker and
task attribution just like the company list.

Only an estimated request with a recorded rate card and current
`manage_rates` access includes `dispatch_rates`. Its `revision` is a decimal
string. Its `rates` fields `input_nanos`, `cached_input_nanos` and
`output_nanos` are integer billionths of a US dollar **per token**.
Neither the list nor the detail includes the prompt or model output.

## Export a filtered report

In **Worker usage** or **Company usage**, set your dates and filters,
then choose **Export usage**. Review the totals and choose **Download CSV**.
The preview covers every matching page. It excludes unused reservations.
If a request changes, even when the total stays the same, the download
waits for you to review the new figures and choose **Download CSV** again.
If the report is unavailable or you lose access, no file is created.

Each CSV row is one request. Sum `known_usd` for recorded cost, including
prices that arrived before completion. Use `price_source` to distinguish
reported, estimated and free requests from those awaiting a price or
finished unpriced. A blank amount or token count means unknown. Empty
reservation subset columns mean the request is outside that subset.
Amounts use decimal USD with up to nine fractional digits. To keep full
precision, import the amount columns as text or exact decimal values.
Use the internal usage ID to check a line in **Recent requests**.

`GET /api/v1/usage?export=true&from=YYYY-MM-DD&to=YYYY-MM-DD` returns
one complete [UsageExport](../schemas/runtime-v1.json) snapshot. Include
the same `team`, `seat`, `profile`, `purpose`, `attribution`, `cost`,
`failed`, `missing` and `over` filters as the dashboard. The dates are
inclusive UTC dispatch days. Do not combine an export with a cursor,
single-request lookup or statement comparison. More than 5,000 requests
returns 422; narrow the selection instead of treating one page as a ledger.

The response includes the applied selection, exact totals and one line per
dispatched call. Prices use decimal integer strings in nanodollars and
reservations use microdollars. A pending call can already have a reported
price. Its reservation counts toward pending reservations, not reservations
for finished calls without a price. Do not add either subset to the total.
Company exports have no seat identifiers. Neither view exports task
references, prompts, provider credentials or rate cards. Each successful
read records `usage.export_prepared` without financial details. This records
the snapshot, not whether a browser saved a file.

## Compare daily statement totals

In **Company usage** or **Worker usage**, choose the statement dates,
then **Compare statement**. Pick one model profile and select **Get CSV
template**. The template fills in the dates and the current profile and
scope IDs, not the costs. Use the corresponding provider billing scope:
a company statement must not be compared with just one team's work.
Clear employee and request filters first. The period includes both end
dates and can span up to 90 UTC days.

In the template, enter one row per **UTC dispatch day**. Include every
attempt, including charged failures, only once. Use a UTF-8, comma-separated
file up to 64 KiB. Keep the columns and IDs in the template. These are
normalized totals, not an arbitrary vendor export.

| Column | What to enter |
| --- | --- |
| `day`, `scope`, `profile_id` | Keep the supplied date, `company` or the selected team's ID, and the profile ID. |
| `requests` | Number of attempts. Use zero for an unused day. |
| `input_tokens`, `cached_tokens`, `output_tokens`, `reasoning_tokens` | Whole numbers; leave unknown counts blank. Input already includes cached input. Output already includes reasoning. |
| `billed_usd` | The amount billed after the adjustments below. Use a decimal point, up to nine decimal places and no currency symbol or thousands separators. |
| `discount_usd`, `fees_usd`, `rounding_usd` | Documented adjustments that the app's recorded prices do not already include. Discounts and fees are positive; rounding can have either sign. Blank adjustments mean zero. |

Select **Choose CSV**. Only your browser reads the file. It requests a
fresh local summary and compares each day separately, so two differences
cannot cancel out unnoticed. For example, $1.20 recorded minus a $0.10
discount plus a $0.02 fee gives $1.12 expected. **Net difference** is
the billed amount minus that expected amount. Missing days, unpriced
requests and pending work prevent a final difference. Estimates, unknown
token counts and mismatched days still need review even if the net is zero.
Closing the dialog discards the comparison; it never reprices a request.

Use `GET /api/v1/usage?statement=true&profile=...&from=...&to=...`
with optional `team` for the same read. The [UsageStatement](../schemas/runtime-v1.json)
response has one day per date. Token counts are decimal integer strings
or null when any request lacks that count. Prices are decimal strings in
nanodollars. The response includes no provider statement or request IDs.
It requires ordinary report access and excludes all request subsets and
pagination. For per-request mapping and rate verification, use the tool below.

## Compare individual requests

Daily totals can hide two different prices assigned to the wrong
requests. Under **Compare statement**, choose **Individual requests**
and select the model profile. This uses the same company or team and
UTC dates as the daily check. **Get CSV template** checks your access
again and fills in the dispatch dates, scope, profile and usage IDs. It
does not fill in local prices or token counts.

Use the daily CSV format above with `usage_id` in place of `requests`.
Use the internal OpenEmployee usage ID for each row. Match it to the
provider's statement using independent records. For gateway calls an
administrator can use [Find a request](gateway.md#accounting-and-retries).
Do not assume that a provider ID or a client's Idempotency-Key is the
usage ID. Never match by time, price or prompt alone.

- Keep one row per attempt, including billed failures. Order does not
  matter. Enter explicit zeros when reported. Blank prices and counts
  mean unknown. Leave the ID blank if the mapping is unknown.
- Use **Choose CSV** to compare. The file stays in the browser. No
  supplied ID triggers a lookup. A missing or unmatched ID, a missing
  price or a pending call prevents a final net difference. A duplicate
  ID requires correction before comparison.
- Use **Review issues** to jump to the first disputed row. Differences
  are per request, even if the total is zero. Local estimates and missing
  token details still need review. Closing the dialog discards the result.

This check supports up to 5,000 requests and a UTF-8 CSV up to 4 MiB.
Use a shorter period for larger reports. If one day exceeds that limit,
use the offline procedure below. Neither flow proves that the provider
billed the correct account or that a payment was made.

The request view uses `GET /api/v1/usage?statement=true&lines=true` with
the same `profile`, `from`, `to` and optional `team`. It returns a complete
[UsageStatementLines](../schemas/runtime-v1.json) response or rejects the
selection. A report larger than the limit returns 422. There are no
per-request selectors, cursors, task links, worker identities or rates.

## Compare a provider statement offline

Use the [statement comparison tool](usage_statements.py) on
an authorized workstation. Run a separate comparison for each provider,
billing scope and date range. Keep both inputs and the result in a private
directory outside the checkout or installation bundle. The tool makes
no network calls. Use Python 3.11 or later.

1. Collect the single-request responses above into one JSON array. Use
   one scope: the company or a single team. Include every page, keeping
   each attempt just once. Do not include unused reservations. A team
   owner's model grant alone does not grant access to [gateway
   charges](gateway.md#administration-api) or historical rates.
2. From the corresponding approved statement, prepare a second JSON
   array with one row per attempt in the form below. This is a normalized
   format, not a vendor API. Use an independent request mapping from
   your provider or accounting records. For an OpenEmployee gateway
   request, an administrator can look up the internal call ID using the
   service and its client UUID. Do not infer a match from the time, price
   or prompt. Set `call_id` to null if you cannot establish the mapping.
3. From the private directory, run
   `python3 -I -B /path/to/bundle/usage_statements.py details.json statement.json`.
   In a source checkout the tool is beside this guide in `deploy/`.
   The result gives subtotals in nanodollars and one-based positions of
   exceptions in each array. It omits request identifiers and text. Keep
   these financial results within the same access scope as the inputs.

```json
[
  {
    "call_id": "ae7fbf4d-3f21-4a12-aa7f-bf683120afb1",
    "profile_id": "bd903f72-2a39-468f-8147-7f39e43cd835",
    "started_at": "2026-12-15T23:59:58Z",
    "input_tokens": 8000, "cached_tokens": 3000, "output_tokens": 1000,
    "reasoning_tokens": 200,
    "cost_nanos": "16500002", "overhead_nanos": "3", "rounding_nanos": "-1"
  }
]
```

Use the profile ID corresponding to the billed endpoint and a dispatch
time with a UTC offset. Input includes cached tokens. Output includes
reasoning. In this example the provider billed 1,000 output tokens, 200
of which were reasoning. Do not add the 200 again. If the statement
does not separate reasoning, omit `reasoning_tokens` to compare only
the inclusive output count. If it lists the field but the count is
unknown, use null. The comparison flags missing or different breakdowns
for review and rejects a subset larger than the output total.

Set other unknown counts to null. Use exact decimal integer strings
in billionths of a US dollar. The billed total above is 16,500,000 for
the call plus 3 overhead minus 1 for rounding. Only supply optional
adjustments where the provider documents them. Leave account-level
credits, taxes and unattributed charges separate for finance review.

Exit 0 means the supplied rows match, 1 requires review, and 2 means
unusable input, including duplicate mappings or mixed local scopes.
Missing rates on an estimate, missing token counts, pending calls and
unknown prices require review even when the known subtotals agree.
A match does not establish statement completeness, authenticate the
mapping or turn an estimate into a provider-reported charge.
