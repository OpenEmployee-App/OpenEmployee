# Cited, read-only work

Use a research brief when the desired deliverable is a private finding for
a reviewer. Configure [the worker's research duty](worker-research.md)
first. In the Work Desk, choose the worker under **New task**, give the
task a title and select **Read-only research**. Enter a question and the
fields you want reported, such as `owner, due date`. Choose a **Research
goal**. The default **Prepare a draft** covers facts, estimates and plans.
Choose **Assess a small case file** when you need the employee to distinguish
a plan, a decision that needs a person, and an outcome supported by records.
Choose **Reconcile a completed event** to require a particular completion
record instead. All three produce private findings, not approvals.

Spaces in field names become underscores. In **Field types and instructions**,
you can choose a format and explain exactly which fact to return. Leave **Any format**
selected for an ordinary scalar. Select **Request research** to assign
the task.

The worker uses both the title and your question to look for evidence.
You can title a task "Review delivery" and ask "Which dock received
SHIP-785?" without repeating the shipment ID in the title. For a required
record, attach its citation. A text match is only a suggestion.

To start with a particular source, open **Knowledge**, search for the
record, select **Check source** and then **Prepare research brief**.
Check the attached title. **Remove source** clears the reference without
assigning anything. A worker still needs its own access.

For the API, use a title such as "Renewal deadline" and this task input:

```json
{
  "research_brief": {
    "question": "Which team owns renewal and what is the next deadline?",
    "purpose": {"kind": "draft"},
    "fields": ["owner", "due_date"],
    "field_specs": {
      "owner": {"kind": "text", "description": "Team responsible for renewal"},
      "due_date": {
        "kind": "date",
        "description": "Contractual deadline, not the proposed meeting date",
        "support": "verbatim"
      }
    }
  }
}
```

The optional `field_specs` object can describe any subset of the requested
fields. Use `text`, `record_id`, `date`, `time`, `integer`, `number` or `boolean`.
Descriptions are optional and limited to 512 UTF-8 bytes per field. Dates
must be valid calendar dates in YYYY-MM-DD form. Numbers and booleans must
use JSON numbers and booleans. An unresolved value may be null only on an
escalation.

Use **Time (HH:MM)** for a clock reading such as `08:15`. The field
accepts a single minute on a 24-hour clock, without an identifier,
date, seconds or time zone. It does not convert between zones. Request
a separate date or location when that distinction matters. To require
the printed time rather than just its format, choose **Exact source text**.
For example, `{"kind":"time","support":"verbatim","source_label":"Pickup"}`
accepts `Pickup: 08:15` but not a time under a different label.

Use `record_id` for a literal business identifier such as `TX-145.3`. A
complete identifier must appear in the filtered text of a passage cited
by the worker in the same model call. A different source, an ISO date, a
passage label, or a substring is insufficient. This check validates the
format and the quoted identifier's presence, not its business meaning.
An invalid draft leaves the task waiting for review.

A text summary can paraphrase the record, even without a declared field
type. A literal business key such as `INV-459` must appear in the text of
a passage the worker actually cites. A visible but uncited result is
insufficient.
With **Exact source text**, the specific supporting passage must contain
each complete key. See [which key formats are checked](governing-passages.md).
Use `record_id` when the result itself must be a single identifier.

When you reopen an older draft, the desk checks these keys against the
original filtered passages. If a key cannot be verified, that field
appears unresolved and the draft requires review. Independently supported
fields remain available. The check does not change the archive or use
another model call.

## Copy fields from one record

For a flat form, ask **Copy the requested fields from record CN-30.**
Enter fields such as `depot, paid, open`. You can also ask **Copy depot,
paid and open from CN-30.** Use the complete field list. The source should
be a business record with one field per line, for example:

```text
Record ID: CN-30
Depot: Cove
Paid: 0
Open: No
```

The check recognizes **Copy** or **Transcribe** with a single identifier
such as `CN-30`. The form needs one matching `ID`, `Record ID` or `Record`
line. Letter case in English labels and the difference between a space,
hyphen and underscore do not matter. Values retain their exact spelling;
yes/no and true/false can be returned as booleans. A number must be the
whole quantity, without rounding, with consistent currency or percent
marks across sources.

For a plain register, put `ID`, `Record ID` or `Record` in the first
column and name each other column once. Separate cells with tabs or
vertical bars throughout. For example, **Copy depot and open from
CN-30.** selects the second row here:

```text
Record ID | Depot      | Open
CN-301    | Cove North | Yes
CN-30     | Cove       | No
```

The identifier must match exactly. The check accepts up to 64 columns
and 128 data rows with unique identifiers and the same number of cells
on each row. A table with mixed delimiters, double quotes, repeated
headers or an incomplete row cannot establish a copied value.

A missing, repeated or disputed value goes to review. Other supported
fields remain visible, including a zero count or a negative answer.
Only a complete, unfiltered record cited by the worker can supply a value.
Another record shown on that call can dispute it. These checks do not
fill in a missing answer or authorize a business action.

This additional comparison applies only to standard fields without a
description. To interpret a value, convert units, compare records or
summarize prose, ask for that work explicitly. To require a different
source label, use the [field evidence settings](#require-evidence-for-a-field).

## Reconcile a completed event

Choose **Reconcile a completed event** only to compare what actually
happened with what was expected. Name the event and the evidence you need.
Under **Field types and instructions**, choose **Exact source text** for
the receipt ID, completion date or another field that identifies the
event. Then choose that field under **Evidence of completion**. Changing
the type or removing the field clears the selection.

```json
{
  "research_brief": {
    "question": "Did the warehouse receive the order by the agreed date?",
    "purpose": {"kind": "reconcile", "outcome_field": "receipt"},
    "fields": ["receipt", "due", "received"],
    "field_specs": {
      "receipt": {"kind": "record_id", "support": "verbatim", "description": "Signed warehouse receipt ID"},
      "due": {"kind": "date", "support": "verbatim"},
      "received": {"kind": "date", "support": "verbatim"}
    }
  }
}
```

The named field must use **Exact source text** with **Text**, **Record ID**,
**Date** or **Time (HH:MM)**. For a proposed reconciliation it must match a passage
classified as a business record (`record`). The server checks that exact
passage. A receipt number in a procedure, handbook, superseded record or
email cannot take its place. Check that the receipt relates to the right
order yourself. Matching a value does not prove performance.

If the question names one order, an exact quote from a different entry
cannot settle it. For example, if the dispatch register says
`PO-217: Waiting` and `PO-271: Delivered`, quoting “Delivered” for
PO-217 sends the brief to review. **Check Source** opens the cited
register. The same check runs when a reviewer opens an older draft;
it does not rewrite the saved proposal. Automatic row matching requires
a unique value in a consistent register with the ID first. For a tab-
or pipe-separated register, linked IDs can occupy distinct columns:
`PO-318 | SH-91 | Waiting` and `PO-381 | SH-97 | Delivered`. Neither
the order nor its shipment can use the other row's status. Every named
ID must identify the same row, each type of ID must stay in one column
and each ID must occur only once. A link in prose, a repeated ID or
value, a comparison, or a quote that is itself a linked ID needs a
human check. The absence of a warning is not proof of completion.

For a draft, ask about one delivery and use **Exact source text** without
field descriptions or source labels. In a register headed
`ID | Port | Arrival`, the employee might report the right port but
quote the time from another delivery. The port stays visible and the
time needs review. The check does not substitute a different time.
For **Evidence of completion**, a quote from the wrong row stays visible
for review but cannot establish the outcome.

A register can also start each row with one reporting period: a day
(`2026-08-15`), month (`2026-08`), quarter (`2026-Q3`) or a four-digit
year under a `Year` heading. For example,
if the rows are `2026-08 | Vale | Deferred` and `2026-09 | Vale | Reopened`,
“Reopened” cannot settle a request for August. The employee desk withholds
that answer before quote review, and a worker cannot reconcile on it.
This check requires an explicit request such as “Status for 2026-08?”,
one row per period and a unique quoted cell. The other cells must match.
It does not infer the intended period from comparisons, prose or ranges.

If a reference can be assigned before delivery, select **Require a status
on the same record**. For a register with the lines `Receipt: DEL-83` and
`Status: Received`, set the receipt's source label to `Receipt`, the
status label to `Status` and the required value to `Received`. In the API:

```json
{
  "question": "Has the warehouse received this shipment?",
  "fields": ["receipt"],
  "field_specs": {
    "receipt": {"kind": "record_id", "support": "verbatim", "source_label": "Receipt"}
  },
  "purpose": {
    "kind": "reconcile",
    "outcome_field": "receipt",
    "completion": {"label": "Status", "equals": "Received"}
  }
}
```

Put this object in `research_brief`. Both labels must be distinct and
occur once in the same complete record. Labels and the expected status
are case-sensitive and limited to 120 UTF-8 bytes each. The check ignores
horizontal spaces and tabs around the printed value. "Not Received",
"Received pending approval" and a matching status in a different record
do not pass. A conflicting status in otherwise matching records from
the same call also needs review, even if only one was cited. The worker
can still report the reference. Changing the selected field or switching
to a draft clears this extra requirement. Without it, no particular
status is assumed.

If the outcome is a labeled **Record ID**, a second changed value
cannot hide a disputed status. For example, two entries for loan
`KIT-41` in April may disagree on both **Status** and the requested
**Check-in** date. The desk keeps the loan ID, withholds the disputed
date and shows both issues. This check covers requested labeled dates
and quantities in otherwise matching records. Other text, such as
the item, depot or reporting period, must still match. Use a distinct
record ID and keep the scope separate from the values you want checked.

When an otherwise matching receipt does not meet the status requirement,
**What needs checking** shows the required entry and explains whether
the field was missing, blank, repeated, split across a line boundary or
different from the requested value. Choose **Check Source** to reopen the
cited receipt, then **Back to** the field to request a revision. Opening
the receipt checks current access again. A matching reference alone never
establishes delivery.

A worker's concern always goes to review. A draft stays provisional even
if the worker proposes reconciliation. A reconciliation request gets
**Needs a decision** if the worker only prepared a draft, the selected
source does not qualify or a calculation is unresolved. Checked facts stay
available. Neither goal can close a task or post a result.

The reviewer can see the requested goal and any change to the worker's
recommendation. In the response, `research_brief.review.purpose` is the
requester's choice and `review.proposed_decision` is the original proposal.
Use `research_brief.decision` for the resulting disposition. Older API
requests without a purpose keep the original three-way choice and omit
`review`. To request a draft explicitly use `"purpose":{"kind":"draft"}`.

## Require evidence for a field

Under **Field types and instructions**, choose the type first. **Standard
checks** keeps the usual type and citation checks. In the API, omit
`support` from that field or set it to `null`. Choose a stricter check
when the answer should be copied directly:

| Evidence check | Use for | What must match |
|---|---|---|
| **Exact source text** (`verbatim`) | Text, Record ID, Date or Time (HH:MM) | The complete value in one specific cited passage shown to the worker on this call. |
| **Number in a source** (`source_number`) | Whole number or Number | The value of one unambiguous quantity in a specific passage shown to the worker. |
| **Reviewed calculation** (`calculation`) | Text, Whole number, Number or Yes or no | The attached calculation's final decimal display, exact numeric result or JSON boolean. |

For the example above, the passage must contain the literal date
`2027-02-02` for the worker to return that date. A passage that says
"February 2, 2027" alone cannot satisfy the exact check. Leave the field
on standard checks if you want a normalized date or an interpretation.
Even an exact match can be a meeting date rather than a contractual deadline.
Check the record's meaning before relying on it.

An exact text match must start and end at intact word and number
boundaries in the cited passage. For example, `approved` alone cannot
be copied from `pre-approved`. When a reviewer reopens an older draft,
a clipped value loses its support and needs review. The original
submission and independently supported fields are preserved.

If a record contains several similar values, choose **Exact source text**
or **Number in a source** and enter the **Source label** without its
colon. For example, given:

```text
Proposed arrival: 2026-05-18
Approved arrival: 2026-05-22
```

enter `Approved arrival` to require `2026-05-22`. The corresponding
field specification is
`{"kind":"date","support":"verbatim","source_label":"Approved arrival"}`.
The label is optional for text, record IDs, dates, times and source quantities. Use the exact
capitalization, at most 120 UTF-8 bytes, no surrounding spaces, colon,
control characters or line breaks. Changing the field type or evidence
check clears the label. No additional model request is needed.

This check is for a single record formatted as one field per line.
OpenEmployee requires the entire value on the same line. It rejects a
missing or repeated label, a fragment, a filtered or clipped passage,
and a locator shared by multiple passages of that document revision.
Use a source with a distinct locator for each short record. This check
does not interpret prose or turn a proposal into a verified event. If no
matching line is available, the worker can refer the missing field for
a decision instead of guessing.

For **Exact source text**, two business records or two procedures in the worker's input may
give different values for the same label. If the worker selects one, the server
leaves the disputed field and any interval that needs it unresolved.
For example, two inspection logs may agree on **Opened** but disagree on
**Closed**. The opening date remains available. The reviewer sees both
source links and can check which log covers this site and period. A
duplicate log does not break the tie. The original recommendation remains
in `review.proposed_decision` when a goal was specified. A record the
worker saw but left out of its citations is marked **Other record**.
Opening it rechecks both source access and the current task.

For example, two current procedures for the same print studio may give
different **Send to** desks. The worker cannot resolve this by quoting
one of them. In a flat form with unique field names, changing the order
of the rows does not hide that disagreement. Other fields, including the
studio, must match. A collection owner's decision resolves only the selected
pair. A third applicable procedure can still disagree with the governing
one. A matching field in a procedure never confirms that the job was done.

When reopening a draft from an earlier version, the reviewer may see
**Unresolved** where the older build selected a closing date. The desk
rechecks the original records it can still compare. It withholds the
disputed date and any interval that used it, while preserving independent
facts. This read does not rewrite the original finding, add a citation
or run the model again. A new review or correction is still required
to resolve the discrepancy.

In the task drawer, the reviewer sees the checked label beside the
value. Select **Source 1** (or the indicated source) to compare the
record with the request. For example, a match under **Sample receipt**
in a procedure is still only an example. The task detail API includes
`research_labels` only for resolved, checked values in the current
private finding. A requester without review access receives neither
the finding nor this map.

For a quantity reported by one record, use
`{"kind":"number","support":"source_number"}`. For example, a credit
printed as `($1,250.50)` gives a JSON value of `-1250.5` and `5%` gives
`0.05`. Use `integer` for whole counts. Only one occurrence may match
in the chosen passage. A match in a different cited record is insufficient.
The reviewer sees the original notation and a link to the source. The
returned `offset` counts UTF-8 bytes in the text the worker saw after
filtering. Do not use it to index a different rendering or the original file.
The check uses the [calculation number format](calculations.md). Use exact
text for other conventions or precision beyond JSON number display.
For example, `12 500`, `12 %`, `- 12` and `-$ 12` cannot supply a standalone
`12`. A weight printed as `0,042 kg` cannot support `42 kg`. Check the
source's decimal convention before requesting a correction. Separate
spreadsheet cells and lines remain separate quantities.

For a [register with linked IDs](#reconcile-a-completed-event), an amount that
clearly belongs to another row stays unresolved. That field is omitted
from the separate review request; other eligible fields can still be
checked. A reviewer opening an older draft sees the same restriction if
the original, intact register is still available. This does not rewrite
the older finding or request another review.

Name the group and time period in each field description. For example,
"12 returns by courier in March" can answer "March courier returns".
It cannot establish the total across every delivery method, and the
overall March count cannot establish the courier count. Review each
directly supported number independently, even when a missing input
prevents a separate calculation.

For a particular line, such as `Approved discount: 5%`, use
`{"kind":"number","support":"source_number","source_label":"Approved discount"}`.
The result is `0.05`. Its source must show the entire amount alone after
the colon unless you also specify a printed unit. A repeated
amount in the same passage is still ambiguous. A value on the wrong line
is unresolved before the separate check for meaning and units. A match
still needs that review; it cannot establish that a payment occurred.

For a slip that says `Approved weight: 42.00 kg`, enter **Approved weight**
as the label and **kg** under **Printed unit**. Use the exact capitalization.
The reviewer sees both the numeric value and the original `42.00 kg`.
The corresponding field is
`{"kind":"number","support":"source_number","source_label":"Approved weight","source_unit":"kg"}`.

The unit must be one word made of letters (up to 32 UTF-8 bytes), separated
from the amount by a space or tab. A missing unit, `KG`, `lb`, a qualifying
note or a second equal amount leaves the field unresolved. OpenEmployee
does not convert units. For `Weight in kg: 42`, use the full label and
leave the printed unit blank. Leave it blank for currency signs and
percentages too. Two checked quantities with the same printed unit can
be added or subtracted. A unit must match exactly on both inputs.

The private task detail includes `research_units` only for accepted
quantities. It is subject to the same checks as `research_labels`.

Two business records may report different amounts for the same line.
For example, one invoice says **Credit: $12** and another says
**Credit: $15**. Even when the worker copied $12 correctly and the
separate review approved that line, the credit and the balance that uses
it stay unresolved. A discount calculated from an undisputed charge and
rate remains visible. The reviewer can open both records, including a
record the worker saw but did not cite. Reopening an older draft applies
the same check without changing history or paying for a new review.

The records must match in collection, title, location, effective period
and surrounding text. The check compares exact quantities:
`42 kg` and `42.00 kg` agree, while `5%` and `$0.05` do not. It uses
the requested printed unit and does not convert units or choose between
different items, periods or governing instructions.

The extra review checks the proposed values together against the question,
field descriptions, approved excerpts, locations and any permitted correction.
A labeled amount is eligible only if the worker saw its complete, unfiltered
record. A preview ending at `Weight: 42 kg` might omit "estimated, not
shipped" from the next passage. That field stays unresolved. Other fields
with independent support can still be checked. If nothing qualifies,
OpenEmployee does not reserve a separate quantity review. The original
model call still counts.

A matching number for the wrong item, unit or period can remain unresolved.
Only the reviewed number at that exact occurrence can support a saved field.
If the review response is missing, incomplete or stale, check the brief
before starting another run. A retry of the same original call recovers
its existing reservation or completed verdict. A fresh primary model call
starts separate work and can incur a new charge.

During an upgrade through migration 132, drain the old executors first.
Saved briefs remain readable under current access. When you reopen a
draft, a checked number must still match the exact text the worker saw,
including any redactions. For example, an older draft might have used
`42` from `42 . 50`. That field and a total that depends on it now show
as unresolved. Reopening keeps the original record and costs no model call.
Ask for a corrected record before relying on the amount.

An unfinished review
from an older build lacks the new question and policy checks and needs
fresh planning. The new journal keeps request and result fingerprints,
call references and verdict bits rather than another copy of source text.

For a [confirmed calculation](calculations.md#give-a-worker-a-reviewed-calculation),
choose **Use in research brief**. Set a decimal field to **Text** with
**Reviewed calculation**, for example
`{"kind":"text","support":"calculation"}`. If the final display is
`"120.50"`, neither `"120.5"` nor the number `120.50` will do for a text
field. Use `{"kind":"number","support":"calculation"}` for the number
`120.5`. It must equal both the exact arithmetic result and the displayed
amount. A display of `0.33` for one third can only be matched as text.
For a comparison
use `{"kind":"boolean","support":"calculation"}` and expect `true` or
`false`, without quotes. The task input must include `reviewed_calculation`
beside `research_brief`. The worker still has to cite every required source
for that calculation. Matching the arithmetic cannot establish that the
right period, units or inputs were chosen.

For a reviewed **percentage**, **percentage change** or **percentage-point
difference**, keep the default **Text** field
and **Reviewed calculation** check. A checked result must include the
percent sign and all displayed places: `"25.00%"`, not `25`, `"25.00"`,
`"25%"` or `0.25`. A difference of two percentage points uses `"2.00 pp"`,
not `"2.00%"`. The worker receives `percentage_display` alongside the
exact operands, steps and referenced passages. A declared ratio stays a
fraction. For a ratio rounded to `"0.17"` from 1/6 use Text to retain the
reviewed display. This rule applies to
fields with the calculation check. A field with standard checks alone
does not certify a result.

Before upgrading, drain older executors and update readers together.
Do not run a reader predating the percentage-change operator once a
percentage formula has been saved. Older private findings that matched
a unitless percentage are withheld, not rewritten. Reopen the original
proof while the source permissions are current and request a fresh
brief. An earlier assignment that requires a numeric percentage needs
a revised Text field before the worker can continue.

Changing a field type resets its evidence check. Removing an attached
source or calculation resets the checks but keeps the question and fields.
Review those choices before assigning the task.

## Calculate from checked fields

Use this when you know the rule but need the worker to locate the inputs.
For example, ask for the billed units and the agreed price. Set **Number
in a source** for both fields, then **Add calculation**. Name the result,
choose **Multiply**, select the two fields and choose two decimal places.
For dates, select **Exact source text** on two **Date** fields and choose
**Days between dates**. Changing an input so that it no longer meets the
rule clears its selection. Review the fields before submitting.

```json
{
  "research_brief": {
    "question": "Prepare the units and unit price for the accepted shipment.",
    "fields": ["units", "price"],
    "field_specs": {
      "units": {"kind": "integer", "support": "source_number"},
      "price": {"kind": "number", "support": "source_number"}
    },
    "derived": {
      "total": {"operator": "multiply", "left": "units", "right": "price", "places": 2}
    }
  }
}
```

Only the worker's **input** fields belong in `fields`. OpenEmployee checks
the inputs against the cited passages and calculates each output itself.
For 3 units at $0.335 the exact product is 1.005. At two places the draft
shows `"1.00"` because exact ties round to even. A computed result is text
with the requested precision. Follow its named operands in the draft to
check the original notation, source, units and period.

For example, to check net weight, choose **Number in a source** for
both `gross` and `tare`. Enter the label for each line and **kg** as
both printed units. Select **Subtract**, `gross` first and `tare` second.
With `Gross: 42.00 kg` and `Tare: 1.125 kg`, the result at two places is
`40.88 kg`. The API requires the same unit on the rule as on the inputs:

```json
{"operator":"subtract","left":"gross","right":"tare","places":2,"unit":"kg"}
```

Mixed units, a missing unit, different capitalization or an attempt to
multiply or divide a field with a printed unit are rejected. Changing a
unit clears an incompatible selection. The result keeps the unit in its
display and in the saved calculation rule. The worker still needs the
right records for each field; matching units alone do not prove that
the measurements refer to the same delivery.

The server also checks marks attached to the source numbers before
adding or subtracting. Both inputs must use the same notation: dollar
amounts, percentages (including the Arabic percent sign), or unmarked
numbers. For example, on a bill with a $100 charge and a 5% discount,
`charge × rate` gives `5.00`. Directly subtracting the rate from the
charge leaves the result unresolved; it must not produce `99.95`.
The inputs and other valid results remain available. The same check
withholds an incompatible total when opening an older draft, without
changing the saved record or calling a model. A matching symbol alone
does not establish a currency or convert between currencies.

- Use `add`, `subtract`, `multiply` or `divide` in left-to-right order,
  with 0 to 18 decimal places. No intermediate rounding.
- `days_between` counts calendar days from left to right. Set `places`
  to zero. Reversing the dates changes the sign.
- Use distinct checked input fields, no constants or chained results.
  Name up to eight calculations, with up to 24 inputs and outputs combined.
- An unknown operand, zero divisor or reuse of the same source number
  occurrence for both inputs leaves the result unresolved and requires
  a decision. Other checked facts remain visible.

The rule computes a draft value. It does not authorize a payment or
prove a business outcome. To have a person review a formula selected
from particular records first, use [Calculations](calculations.md).

## Choose the records

The same input works with `POST /api/v1/tasks`. To point at a specific source,
add `knowledge_citations` beside `research_brief`, using up to six distinct
citation IDs you can currently read. Citations convey no privileges. The
worker searches its own permitted sources and can perform further research
within its usual allowance. It cannot submit an external action for this
request, even when its normal job permits writes.

**Assess a small case file** requests a case file automatically. Enter up to
eight fields. You can set their types and describe each one. Leave evidence
checks on **Standard checks**. To require exact source text, a checked
quantity, a calculation or an attached source, use another research goal.
The desk keeps those requirements until you change them. API callers can
request the same assessment with `review_packet: true` and no `purpose`:

```json
{
  "research_brief": {
    "question": "Which finish is in force, and does the requested change need approval?",
    "fields": ["requested_finish", "current_finish"],
    "review_packet": true
  }
}
```

For a small case file, owners can bind a research duty to a single manually
published collection. Select **Read a small case file first** or set
`research_brief.review_packet` to `true` on a brief without attached
citations or a reviewed calculation. The option is off by default.
When there are up to eight currently readable passages and the initial
keyword results miss some of them, this spends one search to include the
other records before the first model call. This lets a worker see an
amendment even if the request mentions only
the original agreement. Only records that fit and pass the content rules
count toward the saved selection. If no extra record can be shown, the
search allowance stays intact. Retries recheck access to the saved selection.

When the complete permitted file is visible and no content filters apply,
the worker drafts from that view or requests human review without repeating
the lookup. An incomplete or filtered view does not get this shortcut. A
complete file can still lack a required fact or approval.

Selecting **Read a small case file first** on a draft or reconciliation
changes retrieval only. It preserves your selected goal.

The seat owner can separately enable **Check small case-file drafts a second
time** in [Worker research](worker-research.md). For eligible briefs, a second
call to the same model checks the proposed values against the same passages.
Both calls count toward spending limits. If access changes or the second call
fails, the first draft cannot be accepted. A second reading cannot override an
escalation or provide human authorization. The reviewer still needs to check
the source records, and only a verified receipt can establish an external
action.

When you open a twice-checked draft, **Check the citations** can flag
a mismatch in the second reading. For example, the reader might name
a rule for its recommendation but omit that rule from the final sources.
It can also point to the wrong record for an identifier, or list a citation
without explaining which value or recommendation it supports.

If the request names a single ID, check that each cited approval applies
to it. For example, a receipt for `PO-240` and an approval for `PO-2407`
can both be readable. The approval names a different order. The notice
asks you to check the connection; it does not discard either record.

Compare the cited records with the requested facts and the decision
separately. If necessary, request a revision and name the record to check.
The notice never adds a citation, changes a value or changes the decision.
Both readings can overlook the same amendment, so no notice does not mean
the draft is correct.

Assigned citations and reviewed calculations keep priority. A worker can
still ask for `review_set` as its first investigation when available. Neither
path can select another collection or enumerate a synchronized service.
Larger collections use normal search. Content rules and the context size
limit still apply. Missing material is never proof of absence.

The worker sees lookup instructions for the current step only. A record
set is offered only when there are additional records it can inspect.
Opening surrounding text needs a visible passage and an open allowance.
Searching needs a remaining search. A rejected lookup does not spend
another search or open a record, but the model call still counts.

Passage labels such as `P1` are local to one model call. The executor maps
them back to the displayed revisions and rejects unknown or duplicate labels.
The reviewer receives durable citations. Handbook guidance is separate from
the business records supporting a finding.

To compare results across searches, the worker can select up to three
passages from the current call with a request such as
`{"action":"search","query":"receiving record","keep":["P2"]}`.
The next result includes fresh labels in `retained`. The new match count
excludes carried passages unless they also match. An empty search does not
prove that a record is missing. To carry a specific passage through a new
search, select it again.

If a search adds no new record and the worker has not selected passages,
up to three previously displayed work passages stay available alongside
the matches. The application uses the immediately preceding successful
call for this step, not the worker's full history. This fallback excludes
handbook passages, briefs with assigned citations and reviewed calculations.
It still consumes the search, checks access again and assigns fresh labels.
A search that finds new records changes focus as usual.

Selections are private to the current task, seat, revision and research
policy. They use the same eight-passage window as assigned sources,
governing pairs and calculation evidence. They add no searches or access
rights. If a required passage can no longer be used, the task stops for
review. Changing workers does not transfer the previous worker's authority.

For a passage that appears to continue, the worker can ask to expand the
label it just saw. It can inspect that passage and its immediate neighbors
within the same section of the same revision. Each returned passage consumes
one open, including the original. The worker yields at a checkpoint and
rechecks its own access before using the additional evidence. This does not
read a different section, expand the search scope or grant a write.

## Review the finding

An answer has one of three dispositions: a provisional result (`prepare`),
a decision needed from a human (`escalate`), or a proposed reconciliation
of observed records (`reconciled`). An escalation can leave a field null.
The server requires the declared fields, scalar values and distinct citations
that the worker actually received for this task. The result is a proposed
interpretation of evidence. A source citation is not proof of an effect.

If a worker marks one requested value as unknown (`null`) but proposes
a draft or reconciliation, the desk sends the partial result to review.
The other values must still pass their normal checks. A missing field,
an unsupported claim or a proposal with no known values does not qualify
for this recovery. No extra model request is made.

Open the waiting task as a reviewer to see the finding and check its sources.
For **Exact match in Source 2**, select **Source 2** beside the field to
open that passage. Source numbers follow the order of the finding's
citations, not the worker's temporary passage labels. **Matches the
reviewed calculation** refers to the final result, not to a single passage.
An unresolved field has no evidence check result.

For a waiting brief, the task detail API can return `research_gaps` to
a reviewer who still has access. Each entry names a stage and reason.
`field` and `inputs` are requested names, never source text or rejected
values. For example, a price may appear in a budget estimate while the
approved price remains unknown. An insufficient support check leaves the
price and any total that needs it unset.

| Reason | What to check next |
| --- | --- |
| `source_access_changed` | The worker's saved access no longer matches. Check the current source and permissions before assigning a fresh brief. |
| `percentage_unit_missing` | An older checked percentage lacked its percent sign. Request a fresh brief from the confirmed proof with Text and Reviewed calculation. |
| `support_insufficient` | The quantity check did not establish that it answers this question. Check the item, period, units and approval status. |
| `value_unresolved` | Find reliable evidence for the named field. A blank alone does not identify why it is missing. |
| `values_differ` | Open the two numbered sources. Their labeled values differ. Check which record applies to this case and period before requesting a revision. |
| `missing_input` | Resolve the listed inputs before relying on the calculated result. |
| `same_source_number` | Find distinct source occurrences for both operands. |
| `incompatible_units` | Check the original notation of the two named inputs before adding or subtracting. |
| `zero_divisor` | Check the named denominator or revise the calculation. |
| `record_required` | Provide a current business record for the named event. An example receipt in a procedure cannot prove delivery. |
| `other_entry` | The quote belongs to a different record or row. Open the supporting source and check the requested item before using the value. The original quote stays visible as unconfirmed. |
| `completion_required` | Inspect the original outcome record for the required status. The reference alone is insufficient. |
| `completion_differs` | Compare the two status entries. A link marked **Other record** was available to the worker but was not cited. |
| `draft_only` | The worker prepared a draft when reconciliation was requested. Verify the event separately. |
| `model_not_started` | No model was available before this step could send a draft request. Check availability before retrying. |
| `model_unavailable` | Check availability and usage before retrying. A request may already have incurred a charge. |

For an unresolved field with an exact label, **What needs checking** can
show the requested label and unit beside **Check Source 1**. For example,
if you asked for `Cargo mass` in kg and the manifest lists pounds, open
the source to check the line. Use **Back to cargo weight** to return to
the field, then choose **Request a revision**. Nothing is sent until you
submit your note.

On `value_unresolved`, optional `line_check` identifies a `missing`,
`blank`, `repeated`, `malformed` or `different` line. The last means
the line did not meet the requested format. The label and optional unit
are requirements, not accepted values. This check requires exactly one
citation, still readable, complete and unchanged from what the worker saw.
It does not infer why the worker left a field blank, convert quantities or
make a new model request.

On `completion_required`, optional `status_issue` is one of `missing`,
`blank`, `repeated`, `malformed` or `different`. It describes the exact,
case-sensitive check, without copying the recorded status into the gap.
Only a complete current business record with the cited reference can
provide it. An example in a procedure, unavailable evidence or a dispute
between records cannot. A missing detail is not evidence of a match.

Changing the request clears the earlier explanation. A concern with no
specific cause leaves the reason unspecified. No gap list, complete
calculation or proposed reconciliation proves an event took place.

**Governing decision changed** means the reviewer can still open all
the original passages, but a decision about which source governs has
changed since the brief was prepared. Check the applicable record and
period in Knowledge, then request a fresh brief. The old draft cannot be
approved, corrected or retried. If even one original revision is unavailable,
the desk shows a general hold instead. Restoring access does not make
an outdated draft current.

For an unresolved labeled field, the desk can point out different values
in two business records or two procedures. When both
are cited, `values_differ` uses the finding's one-based citation order in
the `sources` pair. If only one is cited, `other_record_differs` identifies
that position in `sources.cited` and the other passage in `sources.other`.
The second passage does not count as a citation. Two uncited passages
alone cannot trigger this warning. Neither form includes the values.
This comparison requires current access and complete,
unfiltered records from the same call. The collection, title, location,
effective dates and text surrounding the value must match. Records for
different items or periods should identify that scope in their text.
The check skips handbook examples, split records, superseded passages,
references and messages. It never compares a procedure with an event
record. Neither source wins automatically. The comparison also covers
labeled quantities using the exact units described above. It cannot
interpret free-form contradictions, add citations, or establish that the
worker saw all applicable sources.

If the model says its answer was cut short, the desk shows a specific
waiting reason (`truncated_reply`). Even a readable partial response cannot
be used as a finding or an action. The call still counts toward usage.
Review the request and the model's output limit before retrying.

For a profile that omits the provider's response format, the worker asks
for one JSON object per step. It requests a lookup and waits for the
records before drafting. A reply surrounded by Markdown or commentary
is still unusable. Check the profile and the charge before retrying;
OpenEmployee does not extract a fragment or resend the request.

**No model was available** means the worker stopped while preparing
this step. For example, a model can be temporarily unavailable after an
earlier failure. The wait and processor gap both say `model_not_started`.
This step sent no draft request. Earlier calls can still appear in usage.
Once the model is available, choose **Retry draft** if no model was
selected yet. For a task that already has a model, choose **Review model
options**. A retry starts a new attempt and can incur a charge. The app
does not retry on its own when a cooldown ends.

If the desk only says **Model unavailable**, the stop does not establish
whether a request reached the provider. Older waits keep this general
description. Neither message means a business record was missing.

If the model takes too long to reply, the desk shows a timeout instead.
The wait remains `model_unavailable`, with `timed_out: true` only when
the request or response body reached the transport deadline. Check usage
before retrying. A provider can finish and charge after the worker has
stopped waiting. A price already received in the response headers is
retained. Missing usage or a missing paid price is unknown, not zero.
The task stays pinned until an authorized restart. A timeout never turns
a partial response into a draft or action.

The executor waits up to 55 seconds for the primary read-only research
reply, including its response body. Operators can set
`OPENEMPLOYEE_RESEARCH_TIMEOUT_SECONDS` or start the executor with
`--research-timeout-seconds` (1–70). Set this on each executor process.
The separate quantity check still waits at most 20 seconds and shares the
remaining step time. The executor stops waiting for replies by 75 seconds
from the start of the claim, leaving time for metering and permission checks
within the existing 90-second lease. Slow setup can shorten either wait.
This setting does not extend business writes, add retries or raise the
employee's token and spending limits.

In **Knowledge > Tools > Worker research**, an owner can change **Reply
limit per research call** for one employee. Standard allows 1,024 output
tokens. Long allows 4,096 and Extended allows 8,192. A longer reply
can help when a model runs out of room. It does not add searches, open
more records, change the separate quantity check or increase a spending
cap. Check the approved model's capacity and per-call reservation first.
Save the change at a checkpoint. Only the current role and settings revision
can be updated. Set `policy.brief_reply_tokens` to 1024, 4096 or 8192
in the research settings API. Existing `longer_brief_replies: true`
still means 4096. Use one setting at a time; omit both for Standard.
This is independent of the teacher's one-time interview option.

If a compatible model spends too long reasoning before it returns a
finding, the owner can select **Ask for direct answers on research briefs**
in the same settings. The worker asks the model to skip extra reasoning
when choosing a read-only lookup or preparing the finding. Test the
results against known examples first: a shorter wait can come at the
expense of accuracy. The option does not apply to the independent
quantity check, business actions or interviews. It does not extend the
deadline or grant a second attempt. If the endpoint rejects the option,
turn it off before requesting a fresh review.

If a submission fails validation, the worker does not publish a draft.
An authorized reviewer can open the waiting task to see which check
failed. Compare the requested names and formats with the available
records. An unknown value requires escalation. For insufficient proof,
check the exact citation or calculation inputs. For older guidance,
review the current governing passage before requesting another finding.

The task detail API reports `wait.kind` as `finding_rejected` and
`wait.issue` as `lookup`, `citations`, `fields`, `unresolved`, `value`, `support`,
`governing`, `decision`, `layout` or `format`. It does not contain rejected text or values.
The `lookup` reason means the worker asked for an unavailable lookup or
selected an invalid set of passage labels before preparing its draft.
The `format` reason also covers a malformed research response. The model
receives the requested field names in an answer template. The worker can
read one complete JSON object, on its own or in a single JSON code block.
Duplicate keys, additional prose and conflicting objects are not accepted.
The template does not authorize tools or relax the citation checks.
Operator holds on older tasks cannot be classified retroactively.

For a rejected finding, a reviewer can use **Retry draft** in the task
details. The worker gets a short explanation of the failed check, such as
an invalid citation, and must verify the current sources again. The app
does not feed the rejected text or its old passage labels back to the
model. A retry uses a new model call and the normal budget. It does not
publish a result. If the response is interrupted, refresh before deciding
whether another attempt is necessary.

For example, a private finding for the renewal request can look like this:

```json
{
  "decision": "prepare",
  "facts": {"owner": "Finance", "due_date": "2027-02-02"},
  "citations": ["b9bda35d-d563-438e-ae67-39b8af8aa02e", "6e229763-39cf-42f3-b6f1-aa7f1429174d"],
  "support": {
    "due_date": {"kind": "verbatim", "citation": "6e229763-39cf-42f3-b6f1-aa7f1429174d"}
  }
}
```

Only checked values have entries in the optional `support` map. A checked
calculation entry is `{"kind":"calculation"}`. There is no per-field claim
for `owner` above.

The corresponding task detail field is `research_brief`. It is omitted from
requester-only views and is withheld if the viewer loses access to any
contributing source. A finding does not create a receipt, share a result,
grant authority or mark the task complete. Review and follow up through
the normal work process.

When you open a source in a brief, the desk checks both the passage and
the current draft. A passage can still be readable after a collection
owner selects another record to resolve a conflict.

- **Retry source check** repeats a temporary failed lookup. It does not
  run the model, request a new draft or send a correction.
- **Check task again** appears when the source, draft or access has
  changed. The desk clears the old draft and local revision note. Check
  the current governing record or contact the source owner about access
  before relying on the result. A previously sent note cannot be recalled.

## Request a revision

If a fact is unresolved, **What needs checking** appears near the top of
the private review. After the employee uses a full search or source-opening
allowance, choose **Ask** beside the missing fact. When a field needs a
more detailed explanation, the button names that field. This opens an
editable note for that employee on this task. Name the record they should
check. No value, quotation or business decision is added to the note.
Cancel returns to the same fact. Only **Send for revision** requeues work.
A correction can guide the next check; it is not evidence of the answer.

On a private task read, `X-OpenEmployee-Brief-Limit` can report `searches`,
`opens` or `both` for a waiting draft with an unresolved or insufficiently
supported fact. This describes the research allowance for this revision,
not model spending or why a value is missing. The hint requires the accepted
call, current policy and employee, and access to all supporting records.
It is omitted on requester-only reads, after withdrawal, or if the original
context cannot be verified. A missing header does not establish remaining
capacity. An empty search does not establish that a record doesn't exist.

Open a waiting task as an authorized reviewer and check the draft against
its sources. Under **Research brief**, choose **Request a revision**.
Describe the change, for example: "Use the receiving code from the signed
dock entry, not the booking reference." Choose **Send for revision**.
The AI employee gets the note on this task only. The draft stays private.
The request does not change source records, grant access, change the role
or create a preference for future tasks.

The desk checks the latest draft and your access before sending. The
request uses the revision you reviewed. If another reviewer changes it
first, check the latest draft before deciding whether your note still
applies. The unsent note stays in the open drawer only. If reading the
draft fails, choose **Recheck access** to recover the note. Losing access
removes the draft and the editor.

After confirmation, the task returns to the queue. Refresh to see the next
draft. A saved request still counts if refreshing the screen fails. If
delivery is unconfirmed, check what happened before starting a new
request. **Discard note** clears only your local copy; it cannot undo a
request that reached the server.

The desk sends `POST /api/v1/tasks/{task_id}/correct` with the task
revision, `"scope":"task"` and a nonempty `note` of at most 4,096 UTF-8
bytes. The desk never automatically resubmits a note against a new revision.
