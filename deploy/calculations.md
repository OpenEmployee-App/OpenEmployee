# Calculations from company evidence

Community includes explicit calculations over readable source passages. Search
for the record in **Knowledge**, then choose **Calculate from source**.
This opens the current document, including approved FILE rows and their
locators. The source view is paged; add a second search result to combine
sources. Use the buttons to select values in the desired order. Subtraction
and division use selection order. For aggregates choose each source value
once. Check the units and period before approving a cross-document result.

## Ask about one table

Open **Ask about this table** and enter a question using the printed
measure, unit and period. **Find values** looks up the cells locally. It
does not contact a model or use the rows marked for model suggestions.

| Question | Selection |
| --- | --- |
| What was freight in kg for 2026? | The one freight amount in kg for 2026. |
| What was the total of freight from 2024 to 2026? | One amount for each of 2024, 2025 and 2026, added together. |
| Calculate average freight between 2024 and 2026. | The same three amounts divided by three after adding them. |
| What was the ratio of returns to deliveries in 2026? | Returns divided by deliveries, using the same reported unit. |
| What percentage of revenue was retail in FY2026? | Retail divided by revenue, multiplied by 100. |
| What was the signed change in freight from Q3 2026 to Q2 2026? | Q2 minus Q3, including when the periods run backward. |
| Compare returns to deliveries as a ratio in items for 2026? | Returns divided by deliveries in the same period. |
| Compare retail to revenue as a percentage in USD for FY2026? | Retail divided by revenue, multiplied by 100. |
| How did freight in kg change from 2025 to 2026? | The 2026 amount minus the 2025 amount, regardless of column order. |
| What was the percentage change in freight in kg from 2025 to 2026? | The difference divided by the 2025 amount, multiplied by 100. |
| How many percentage points did retention change from Q1 2026 to Q2 2026? | The later rate minus the earlier rate, expressed in percentage points. |

Use one readable table of at most 64 rows, including its first row. The
first column must be named Measure, Metric, Item, Account, Category,
Product or Service. Use a Unit, Units or Currency column. Supply either
period headings (for example 2026, FY2026, 2026-04 or Q2 2026), or a
Period, Year, Month or Quarter column with an Amount, Value or Quantity
column. Match the printed unit and period exactly, including case. Use
plain amounts, with an optional sign, accounting parentheses or thousands
grouping. Arabic-Indic amounts can use their own decimal and grouping marks.
No unit conversion or percent interpretation is inferred.

For an annual total or average, use plain four-digit years in the
question and the table. Include both endpoints and each year in between.
Use one amount per year for the named measure, with the same unit and
scale throughout. For example, 3, 6 and 9 in thousands of items give
18,000 total or 6,000 on average. The review shows one scale conversion.
Missing or duplicate years need review, even if two amounts are equal.
For a selected model, include the header and all the rows so you can
check the same cells before approving. A repeated cell or a value from
the wrong row cannot fill a gap.

Check the decimal convention in the source. For example, a January unit
cost of `0,125` and a February cost of `0.275` cannot establish a change.
The leading zero makes the comma unsuitable as a thousands separator.
If the original January value is one eighth, correct it to `0.125` and
publish the revised table. The change is then `0.150` at three places.
Ordinary grouped amounts such as `1,125.50` remain valid.

If a table reports amounts at different scales, add a single **Scale**
column. For example:

| Account | Year | Currency | Scale | Amount |
| --- | --- | --- | --- | ---: |
| Rebates | FY2025 | USD | thousands | 2.125 |
| Rebates | FY2026 | USD | millions | (0.00375) |

Ask "How did rebates in USD change from FY2025 to FY2026?" The review
shows each multiplication in full dollars, then subtracts 2,125 from
-3,750 for a change of -5,875 USD. Review the printed scale in each
source row. The service uses exact values between steps, even when the
display is rounded.

The local lookup accepts one, hundred, thousand, million and billion,
their plurals, or the corresponding ungrouped integers (1, 100, 1000,
1000000, 1000000000). Use a single alphabetic unit label such as USD
or kg alongside the scale. Leave abbreviations such as M, missing
scales, grouped multipliers and compound units for manual review.
Two matching observations are ambiguous even if they convert to the
same result. This lookup does not infer a scale from surrounding notes.
If the title says "Amounts in thousands" or names another supported
multiplier, **Find values** leaves the calculation for manual review.
Check footnotes and abbreviations yourself. A title cannot tell the
service which rows to scale. Use a plain title and include the factors
in the Scale column when preparing a table for automatic lookup.

A duplicate match, incomplete row, extraction warning, or unresolved
choice between source versions requires manual review. Check the exact
source positions and units before confirming a result.

### Compare two measures

Use **Compare** with the numerator first, followed by **to**, the
denominator and **as a ratio** or **as a percentage**. Both measures
must be distinct, with a single observation each in the requested unit
and period. Use the amount units listed below and a positive denominator.
The lookup applies each row's printed scale before division. For example,
1 thousand USD divided by 0.003 million USD gives exactly one third, or
33.33% displayed at two places. A ratio does not establish that one
measure is part of the other. Check both source rows before signing.

When asking a model for a direct ratio or percentage from one table
with a Unit or Currency column, select the complete table, including
headings. The server checks the proposed numerator, denominator,
reporting period and output unit against the original rows before
showing a draft. It can reject an incomplete selection even if both
numbers are visible: another row may duplicate a measure. The check
does not send unselected rows to the model. Equivalent conversions on
either side of the division are allowed. A bare quotient cannot stand
in for a requested percentage.

### Percentage change

Ask explicitly for **percentage change** to compare an ending amount
with a positive starting amount. For example, a change from 3 thousand
USD to 0.004 million USD is 33.33% at two decimal places. Reversing the
periods gives -25.00%. The calculation uses unrounded amounts throughout.
**How did ... change?** still returns the signed difference in the
original units.

This lookup accepts the exact printed units USD, EUR, GBP, CAD, AUD, NZD,
JPY, CNY, INR, AED, CHF, kg, lb, items, units, orders, hours, MB, GB, TB,
MiB and GiB. Relative growth from a zero or negative starting amount, or
from printed rates, needs manual review.

### Percentage points

For a rate, ask **How many percentage points did retention change from
Q1 2026 to Q2 2026?** A move from 10% to 12% is a gain of two percentage
points. Asking for points never substitutes the relative growth of 20%.

Use exactly one row or cell for the measure in each period. A Unit or
Units column must say `percent`, `percentage`, `%`, `٪` or `fraction`.
For example, `88.125` in a percent row and `0.89625` in a fraction row
give a change of +1.50 points. A printed percent sign already supplies
the division by 100. The review shows the source cells and each remaining
conversion. A zero starting rate is valid. A fraction marked with a
percent sign, a currency, a non-unit scale or duplicate values for one
period require manual review.

## Review and confirm

**Review formula** shows the proposed result and each step before you decide.
For an intact table, compare the cell, the first column of its row and the
text in the same column of row 1. If B2 and D2 both say 125, a matching
first row can show that B1 says **2025 USD** and D1 says **2026 USD**.
This is source text, not a guess that the first row is a header. If no
first row was supplied, check the original table before confirming.
For accounting amounts, rates and Arabic-Indic numerals, **Uses** shows
the exact numeric input:
`(15)` means -15 and `12%` means 0.12.

Choose the unit the question asks for. For example, when 3 out of 18
registrations came late, **Ratio** gives 0.17 and **First as a percent
of second** gives 16.67%. Both use the exact fraction 1/6. A rate moving
from 8% to 10% has a **Percent change** of 25.00% and a **Percentage
points** difference of 2.00 pp. Select the new rate first, then the
starting rate. A percentage point is a difference between rates, not a
relative change. For a signed change from 14% to 9%, choose 9% first:
the result is -5.00 pp. For the size of the decrease, choose 14% first:
the result is 5.00 pp.

For **Percentage points**, select the source scale for each rate that
has no percent sign. Under a **Percent** heading, a printed `8` means
8%. Under a **Fraction** heading, `0.08` means 8%. The magnitude alone
does not tell you the scale. One input can come from a percent column
and the other from a note written in fractions. If the source is unclear,
check it with its owner before confirming. Changing the scale clears
the old preview.

Check the result label before confirming. The desk shows the conversion
to percent or points as a separate step. For these conversions it shows
exact intermediate rates, including fractions such as 1/6 when the decimal
repeats. Only the final displayed percentage is rounded. Ordinary division stays unscaled,
even when a question mentions percent. Reject a proposal with the wrong
unit and choose the right calculation manually.

The desk opens the source when a selected amount repeats in the loaded
passage or matches another operand. Check the highlighted occurrences,
then select **I checked** before confirming. Changing the selection or
formula clears the check. A matching final number cannot establish that
the intended period, unit or measure was used.
Under each step, check the amount alongside its cell and the supplied
first-row text. For example, **C2 Delivered 13.25** and **B2 Plan 13.25**
give the same number but answer different questions. Choose the source
to jump to the highlighted occurrence. Without a matching first row the
link shows just the cell and amount. For text it shows a numbered value.
If a final division uses a subtotal, check **Numerator** and **Denominator**
separately. Each lists the exact source values behind that side, even if the
same value appears in both. A percentage change with intermediate steps
shows the **New amount** and **Starting amount** inputs. Check the steps
for any conversions or fixed factors.
The same links work in a confirmed result. Expand **Source version** for
the full file fingerprint. Display rounding never changes intermediate
values. A preview is not a confirmed result and does not appear in history.
Press **Confirm calculation** only
after checking them. A review is valid for 15 minutes. Confirmation is
idempotent for that exact review digest; changed operands or operations
require another review. A result is a calculation, not a business approval
or authorization to change an upstream record.

For an optional model proposal, choose **Answer with**, enter a question,
and explicitly include the source rows. By default **Ask model for formula**
sends only those rows and the question to the approved model. This counts
toward the normal company processing budget.

For a complete reviewed CSV or TSV with labeled measures, units and periods,
choose **Exact table only** under **Formula source** before requesting a
suggestion. The button changes to **Calculate locally**. Reopening the panel
in the same desk retains that choice. This is also available with
`local_table_only: true` on the
suggestion API. Include every row, including the heading. If the question omits a
unit, each requested observation must be unique and both units must agree.
A missing period, duplicate observation or nonpositive denominator prevents
the comparison. The selected profile and team still need access. This
path never falls back to the model or spends the processing budget. For
mixed records or narrative questions, select the model explicitly.

When a table lists a plan or forecast alongside a reported annual series
in a note, check which source the question asks for. For example, if a row
is labeled **Planned workload** and the note says "Workload was 11 hours
and 14 hours in 2027 and 2028, respectively," the signed change in workload
from 2027 to 2028 is 14 minus 11. For an exact match like this, both sources
remain visible to the model, but only the note's two reported positions in
the requested order can support a suggestion. A question about the plan,
an ambiguous label or a different comparison uses ordinary formula review.

For a total, difference, average or lookup in a financial note, finish the
question with **in thousands**, **in millions** or **in billions**. When
each selected dollar amount states its scale, the review can show the exact
display conversion. For example, $7.25 million plus $2.50 million is 9.75
million. In thousands, the review also shows 9.75 times 1,000 = 9,750.
Check the currency and source positions before confirming. The app does
not assume that a bare amount uses a neighboring amount's scale. Convert
mixed scales before adding them; a final multiplier cannot fix a sum of
millions and thousands. If all selected values are explicitly scaled
dollar amounts, a ratio, percentage or product of the amounts cannot
answer a request for a monetary total.

For a table, name the output currency and scale. For example, select
the heading and row below and ask "Add payout and deductions in
thousands of USD."

| Branch | Payout (USD millions) | Deductions (USD in millions) |
| --- | ---: | ---: |
| Central | 1.875 | (0.25) |

Check that the review uses B2 and C2. The parentheses mean a deduction:
1.875 minus 0.25 gives 1.625 million USD, or 1,625 thousand USD. Check
that the scale changes once. This is not a currency exchange. For an
annual statement, name the year and confirm both source positions even
when the same amount appears in another year. Resolve conflicting units
and repeated account rows in the source before approving a total.

When used, the model may select annotated
values and operations; it cannot supply evidence values or approve its own
proposal. If the suggestion is incomplete or wrong, use the manual controls.
For a signed change in an amount, ask "What was the signed change in
orders from 2025 to 2026?" The final step must subtract the starting
amount from the ending amount. A fall from 40 to 30 orders is -10 orders.
Ask for a percentage change separately if you want -25%. A rejected
suggestion cannot create a review or a receipt.

For an annual table such as `Account | 2034 | 2032` with a row
`Repairs | 24 | 32`, select the heading and the row. Ask "What was the
percentage decrease in repairs from 2032 to 2034?" The decrease is 25%.
The **percentage change** is -25%. Both use 32 as the starting amount,
even though it appears on the right. With a unique matching row and
plain year headings, the model selects the two source positions. The
server checks the order and the direction before preparing the arithmetic.
A duplicate measure, a nonpositive starting amount or a stated increase
when the amount fell cannot support this comparison. Check the selected
periods, units and source before you approve the result.

If your file puts years down the first column, select the whole CSV or
TSV, including its headings. For example, with `Year | Repairs | Rent`
and rows `2034 | 24 | 24` and `2032 | 32 | 32`, ask for the percentage
change in repairs from 2032 to 2034. The suggestion must use the repairs
column, even though rent has identical values. The two years must appear
once each and use the same units. For a partial table, conflicting years
or a separate unit or scale column, review the original records and
select the inputs manually.

For a reported series in a note, give each amount its own year, such
as "Repairs were $32 million in 2032 and $24 million in 2034." You
can also pair an ordered list of amounts with years using "respectively".
The suggestion can use a single, explicitly named series when the units
match. A forecast row for the same measure is not an alternative source
for reported amounts. If the note is unclear, inspect the original
passage before selecting values manually.

Include headings as well as the rows you want to compare. Only rows
explicitly included in a suggestion can supply first-row context to its
review; OpenEmployee does not send other rows automatically. For intact CSV
or TSV rows, suggestions can select the original spreadsheet cells directly.
When selected columns have distinct period labels in row one, the model
can also see a per-row map from each period to the corresponding cell.
The map is omitted if the headings are ambiguous, a cell requires separate
value tags or the extra context would crowd out the original rows. It is
a reading aid; confirm the row, period and unit before accepting a formula.
In a table such as `Account | 2026 | 2025`, the first row names
distinct periods. Those labels stay visible as context but a suggested
formula cannot substitute them for amounts in the rows below, even when a
sale happens to total 2,025. This does not establish the currency or scale.
For example, ask "What were returns as a percentage of orders in 2026?"
with both named rows and the period headings selected. In a table with
one column per period, a proposal must use the 2026 returns divided by the
2026 orders. A reference to 2025 returns is wrong even if the count is
identical. Ask for a ratio instead to get a fraction.
Each selection still resolves to a byte position in the exact source revision.
Ambiguous row coordinates fall back to individual labeled values. When
there is exactly one complete quantity in a cell, its reference still
works if the source includes a currency symbol or unit. A cell with more
than one quantity needs a specific value reference. A formula suggestion
cannot take an isolated part of a time, ratio, grouped number or separated
sign or percent. For example, `12%` is usable as 0.12. A single regular,
nonbreaking or narrow nonbreaking space before a final percent mark
also works: `12 %` is the exact fraction 0.12 and retains the whole
printed span for review. The mark must end the cell or statement.
An expression such as `12 % 5` does not provide a rate. A split amount
such as `12 . 75` or `12, 500` supplies neither side as a separate value.
`-$ 12` and `- USD $ 12` remain visible without offering a
positive 12 to the model or as a manual selection. A dollar amount marked
as a percentage (`$12%`) also needs correction. Keep a negative sign with
the amount: use `-12` in a table with a separate currency column.
In a field containing just an accounting debit, `( $ 85 )` supplies
negative 85. The review includes both parentheses and the dollar mark.
Use at most one space, nonbreaking space or narrow nonbreaking space
at each gap. Spaced parentheses without a currency mark, or inside
explanatory prose, do not supply an amount.
The same whole-quantity rule applies to new manual previews, approvals
and worker handoffs. For separated signs, ambiguous grouping or unsupported
notation, check and correct the source representation first. A historical
receipt can still be read under current permissions even when the equivalent
new calculation would be rejected.
Changing the question, model or selection dismisses a pending suggestion.

For tables with an explicit measure, unit and period, the suggestion
service pairs each amount with those labels before offering it to a
model. The period, unit and measure cells remain visible as source text
but are not themselves selectable amounts. This requires a matching first
row in the submitted evidence and an intact layout, for example
`Measure | Unit | 2025 | 2026` or `Metric | Period | Currency | Amount`.
An unknown layout keeps the ordinary cell and passage controls. The
labels help distinguish otherwise identical amounts; they do not certify
that a suggested formula answers the question.

For tables the model can suggest a short expression such as
`(C2-B2)/B2`. A formula can label both roles to make the direction clear:
`CHANGE(start:B2,end:C2)` is the relative percentage change, while
`DELTA(start:B2,end:C2)` is the signed difference in the original units.
`POINTS` uses the same labels for two rates. For a percentage or ratio,
`PERCENT(part:B3,base:B2)` and `RATIO(part:B3,base:B2)` name the numerator
and denominator. Roles can appear in either order. A bracketed list such
as `SUM([B3,C3])` must contain distinct, selectable source references.

The server converts references, arithmetic, comparisons and
the supported aggregates into the ordinary review steps. A spreadsheet
range, literal amount, unknown reference or unsupported function is refused.
An expression never runs in a spreadsheet or shell. Confirm the exact
source positions, units, periods and arithmetic even for a valid expression.

When the owner has [resolved a conflict](governing-passages.md), the
calculator marks the exact rows as **Governing** or **Superseded**. To
compare an old amount with the current one, choose **Show governing
passage**. This opens just the paired passage. Check each row you want to
include. Opening the passage does not select it or send it to a model.
The server refuses to send a superseded row by itself. You can still choose
historical values manually. Confirm the periods and source status of every
operand: a model can select the wrong value even when both were supplied.

Open **Calculation history** to recheck a recent proof. Downloading a proof
checks current access again and includes the source excerpts used as
operands. Treat an exported proof like the underlying data. OpenEmployee
cannot withdraw an already downloaded copy.

## Give a worker a reviewed calculation

From a confirmed result or a reopened proof, choose **Use in research
brief**. Select the worker, enter a title, ask the question and name the
fields to report. Check the worker before pressing **Request research**.
**Remove calculation** detaches the proof before submission. No source
access is granted by this action.

The worker must have an active research duty and its own access to every
source. Include at most six distinct passages, counting all context shown
to a formula-suggesting model, even unused rows. A larger set is rejected
in full. Synchronized sources require current reader proof for both people
and workers; refresh an expired personal read before assigning work.

The worker sees the formula, exact steps, values and labeled passages, and
must cite every dependency in a private finding. The calculation proves
only the arithmetic. It cannot authorize an action, settle a commitment or
close the task. If source access or a version changes, recheck the sources
and create a fresh proof. To change workers, the original requester must
remove the calculation before transfer and explicitly attach a suitable
proof for the new worker.

For a percentage change, **Use in research brief** starts a Text field
with the **Reviewed calculation** check. Keep both to require the full
percentage, including its sign and displayed decimal places. A change
from 4,000 USD to 5,000 USD yields `25.00%` at two places. See
[checked brief fields](research-briefs.md) for earlier assignments and
upgrade handling.

To submit via the API, send a normal authenticated `POST /api/v1/tasks`
with an `Idempotency-Key`. Use the same seat ID in both places and use the
confirmed **receipt digest**, not the preview digest. Only the proof owner
can attach it. Do not combine this field with `knowledge_citations`.

```json
{
  "seat_id": "6a4d34ca-f29e-4a15-9bc4-d1a5e3fe8642",
  "title": "Check the service charges",
  "input": {
    "research_brief": {
      "question": "Which charges does the approved calculation cover?",
      "fields": ["total", "covered_services"]
    },
    "reviewed_calculation": {
      "id": "98d65012-a2da-4b7d-b970-86ab6f74ee69",
      "digest": "replace with the confirmed receipt digest",
      "seat_id": "6a4d34ca-f29e-4a15-9bc4-d1a5e3fe8642"
    }
  }
}
```

## API contract

All endpoints require the same authenticated employee session as search,
under `/api/v1/knowledge`. The service accepts no dollar amounts or other
free numeric operands in a proposal. Offsets are UTF-8 byte positions in
exact source passages, not character indexes.

`POST /calculations/table` takes a fresh UUID `request_id`, a single
`citation_id` anywhere in the table, a `question` as shown above and
`places` (0-18). No profile, positions, formula or supplied answer are
accepted. The service reads the table under the requester's current
binding and returns the ordinary review. An unsupported question or
ambiguous match returns 400 with no answer. Confirm or reopen a result
using the same endpoints as a manual proposal.

1. `GET /citations/{citation_id}/numbers` returns up to 64 authorized
   passages from the same object and revision. Each has numeric tokens with
   raw text, offset, exact numerator and denominator. Use `?after={next}`
   when `next` is present. For a single authorized passage, use
   `?exact=true` without an offset. The result has one row and no next page.
   On intact CSV and TSV rows, optional `cells` maps zero-based indexes in
   `numbers` to local cell addresses. In a review it indexes `evidence`
   instead. Several values may share one cell. A cell label is for display;
   never substitute it for the citation and byte offset in a request.
   `incomplete: true` indicates that the excerpt also contains partial
   numeric expressions that cannot serve as inputs.
2. `POST /calculations` with a fresh UUID `request_id` and a
   `specification` prepares a review. The review includes `preview_steps`
   computed by the server, not supplied by the client or model. Confirmation
   checks the digest, access and current evidence and recomputes the steps.
   The optional `specification.column_rows` contains distinct row-1 citation
   IDs, at most one per selected table. Work Desk includes a matching
   first row it already loaded. The server checks the same document, revision,
   reader grant, generation and intact column layout. It rejects an unrelated
   or duplicate row. A nonempty `columns` map indexes the selected operands;
   each value includes the context citation, digest, address, exact first-row
   text and UTF-8 byte offset. This context participates in the confirmation
   digest and in the worker's six-passage limit. It is not an extra operand.
   The following example assumes the
   two returned numeric offsets were 8 and 11. Always use the actual response.

```json
{
  "request_id": "98d65012-a2da-4b7d-b970-86ab6f74ee69",
  "specification": {
    "inputs": [
      {"citation_id":"52385402-cdbc-4531-8aed-066bce67b09d","offset":8},
      {"citation_id":"9db6dbbe-a253-47d5-86db-3681c74b3312","offset":11}
    ],
    "formula":{"steps":[{"operator":"divide","arguments":[{"input":0},{"input":1}]}],"places":4}
  }
}
```

3. Alternatively, `POST /calculations/suggest` with a fresh `request_id`,
   `profile`, optional `team`, `question`, `places` and an array of 1 to 64
   `citations` requests a model-selected plan. Keep the entire original
   context authorized even if the proposed plan omits some rows. An
   insufficient response produces no approvable calculation.
4. `POST /calculations/{id}/approve` with
   `{"digest":"the exact digest shown for the draft"}` returns the proof.
   `GET /calculations` lists the 25 most recent confirmed IDs and times.
   `GET /calculations/{id}` reopens the matching proof as its requester.
   Invalidated proofs cannot be reopened. Review again after a regrant.
   Proofs contain exact rational step results and display values. The
   integrity digest is not a portable signature or a sharing grant.

The API supports 1-128 unique source positions and 1-64 ordered steps.
Binary operations are `add`, `subtract`, `multiply`, `divide`, `greater`,
`equal` and `percentage_change`. Comparisons and percentage change must be
final. The latter takes the ending amount first, then the positive starting
amount. Both must be source values or prior steps. The numeric answer is
in percent units: the fraction 100/3 appears as `"display":"33.33"` at
two places and the desk adds the percent sign. This operator is available
in table lookups, suggestions and directly supplied formulas.

`specification.output_unit` is optional. Omitting it preserves old formulas
and approval digests. It describes the explicit arithmetic and never scales
a number on its own. The following model proposals compile to ordinary
steps in the review. A client supplying its own specification must include
the complete steps. For the conversion, multiply the preceding step by the
named constant `hundred`, in that order.

| Request | Table expression | Text operation | Reviewed steps | Output unit |
| --- | --- | --- | --- | --- |
| Fraction | `RATIO(part,total)` | `ratio` | Divide | `ratio` |
| Percentage | `PERCENT(part,total)` | `percent` | Divide, multiply by 100 | `percent` |
| Relative change | `CHANGE(end,start)` | `percentage_change` | Percentage change | Implicit in operator |
| Percentage points | `POINTS(end,start)` | `percentage_points` | Subtract, multiply by 100 | `percentage_points` |

Only the last operation can declare the unit. For example, `PERCENT(B2,B2+C2)`
uses the exact sum as the denominator. `PERCENT(B2,one)` converts an existing
rate marked with a percent sign to a percentage. For bare rate inputs,
the suggestion protocol uses `PCT(B2)` (`from_percent`) for a percent value
and `FRAC(B2)` (`from_fraction`) for a fraction. They lower to division
by `hundred` and `one` respectively. For example, `POINTS(FRAC(v7),PCT(B2))`
subtracts the rate printed in B2 from the fraction printed in the note.
The point calculation converts that exact difference to percentage points.
An undeclared bare source cannot supply a rate to a point difference or
a single-rate percentage conversion. A percent mark on the printed number
already identifies the rate; converting that input again is rejected.
This check does not determine whether the source description is true.
The caller must check that the source and formula
really represent the requested measure. Update all readers before saving a
new unit: older builds do not recognize the additional field.

Aggregations `sum`, `average`, `minimum`,
`maximum` and `count` take distinct source references. A binary operand may
also refer to a prior zero-based step (`{"step":0}`) or a named conversion
constant: one, two, three, four, hundred, thousand, million or billion.
The service rejects unused inputs and steps, unknown operations, forward
references, division by zero and oversized arithmetic. It never executes
model-supplied code.

The number reader recognizes decimal points, optional thousands commas,
percent suffixes and accounting parentheses. Arabic-Indic and
Extended Arabic-Indic digits use the Arabic decimal separator (U+066B) and
thousands separator (U+066C). Use one digit set per amount and groups of
three after the first group. For those digits, the Arabic percent sign
(U+066A) or `%` means a fraction: 4.25 percent becomes 0.0425.
The review keeps the original spelling and position. Mixed digits and
decimal commas such as `1,50` are unsupported. Review ambiguous text in
the original source. Results are calculated as reduced fractions; only
the display rounds, to 0-18 places with half-even tie-breaking.

Evaluate arithmetic on a reviewed formula separately from a model's ability
to choose the correct formula and source records on its own.

## Verify the local review flow

Use the disposable PostgreSQL fixture described in the evaluation guide,
Chrome and Python Playwright. The check imports an invented CSV, chooses two
different periods with the same amount and tests the original and reopened
review. It does not call a model. Use a new private output directory.

```sh
python3 -B evaluation/calculation_context.py --binary /absolute/path/to/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 --browser /absolute/path/to/chrome \
  --directory /private/scratch/quantity-review --screenshots
```

With `--previous /absolute/path/to/earlier/openemployee`, the check also
opens an older receipt and verifies that a pending proposal using only
part of a quantity cannot be confirmed after upgrading. The earlier binary
must predate the complete-quantity check and use a compatible schema.

Run the separate handoff check with a disposable database, Python
`jsonschema` and optionally Playwright. It uses a scripted loopback
responder and the compiled executor. It verifies the exact percentage,
source positions, review, restart and access withdrawal:

```sh
python3 -B evaluation/percentage_handoff.py --binary /absolute/path/to/openemployee \
  --postgres openemployee-dev-db-1 --port 15432 --browser /absolute/path/to/chrome \
  --directory /private/scratch/percentage-handoff
```

For the upgrade exercise only, add `--legacy PATH` for a compatible
reader without percentage support and `--previous PATH` for a compatible
reader that accepted unmarked percentage claims. The exercise stops
each version before starting its successor. Use a fresh private output
directory on every run.
