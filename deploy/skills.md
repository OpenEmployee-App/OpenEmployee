# Seat learning

An authorized reviewer can turn a useful correction or verified effect into
a method for an existing role duty. A personal preference stays with its
requester. Methods are advisory text and cannot add tools or grants.

## From the task drawer

1. Open the task and choose **Learning history**. A reviewer can inspect
   recent methods for the assigned employee and choose **Draft method**
   when the task has eligible evidence. Pick a responsibility and the
   correction or verified result, then select **Create draft**.
2. Open a version to read its full text. **Test method** runs the saved
   examples with the named primary model. Review whether a pass could
   activate the method automatically. The test does not invoke tools.
3. A team owner can **Activate method**, **Restore this version** or
   **Deactivate** at a safe stopping point. Compare the pinned and proposed
   text. Deactivating does not automatically select a different version.
   **Change** beside the approval setting applies to this employee only.
4. Use **Refresh history** if a result is outstanding. If a test was
   interrupted, **Restart test** supersedes it. Only the latest test counts.
   When a decision is stale or a reply was lost, check the current state
   before acting again.

The drawer reads `GET /api/v1/tasks/{task}/learning`. Its `review_token`
binds a subsequent POST at that path to the reviewed task, employee, role,
methods, evidence and settings. A 409 requires a new read and decision.
Reverting a pin or a review setting does not restore an old view's
validity. The server checks the caller each time. The drawer shows up to
40 methods and the history endpoint up to 100. Both reserve space for
up to eight pins and two earlier passes per pinned name under the current
role, primary model and exercise suite. Newest drafts fill the remaining
places. Source restrictions still apply and can shorten the list. These
lists are not counts of all historical decisions.
For the exact payloads see `Learning` and `LearningAction` in the
[method contracts](../schemas/skills-v1.json).

### Find a method by subject

In **Learning history**, choose **Find** and enter a literal
phrase such as `remittance`. This looks at the assigned employee's method
names, instructions and responsibilities, including versions outside the
recent list. It does not search the private text of corrections or receipts.
Each result shows when it was created and when its supporting correction or
verified result was recorded. **Open source task** opens the original task
under your own access. **Pinned and ready** means the method is eligible
for the primary model, not that an earlier attempt used it or succeeded.
Choose **Recent** to return to the controls for testing and pinning.

The lookup is a read-only `POST /api/v1/tasks/{task}/learning/find`.
Send `seat_id`, task `revision` and `subject` in the JSON body. The subject
must be nonblank, at most 240 UTF-8 bytes and free of control characters.
The server checks up to 80 matching candidates, pinned versions first,
then newest first. It returns at most 12 eligible-to-read versions with
no global count. A narrow phrase can find an older method. No model,
replay, external call or adoption is triggered by the lookup.

Before displaying a buffered result, repeat the read with its `ETag` in
`If-Match`. Only 204 confirms the same permitted result. A 412 calls for
a fresh search. A changed assignment or loss of access also invalidates
the old view. The review history records the employee inspected and the
operator, without the search phrase or method text.

### Which methods were recorded on this task?

Open **Learning history > On this task**. This view uses the current
worker's saved planning inputs and the exact method versions in each action
record. A new pin does not rewrite an earlier attempt. A method may be
listed for planning without an action, even when someone approved a proposal.

| Entry | What it establishes |
| --- | --- |
| Listed in the latest planning inputs | The guidance was selected for planning. It does not show whether the worker followed it. |
| Attempt recorded | The broker reserved an action. This alone does not confirm an external write. |
| Action not completed / Result uncertain | The attempt was rejected or still needs reconciliation. |
| Action verified | The recorded proposal and attempt have a matching verified receipt. |
| Cited in the reviewed outcome | The reviewed outcome for the current task revision includes that exact receipt. |

These records establish attribution, not that a method caused a result.
**Pinned and ready** describes current eligibility. A withdrawn source can
hide recorded guidance and its references even if an action already happened.

`GET /api/v1/tasks/{task}/learning/record` returns the task, seat, task
revision and readable versions. Each version has a `planned` flag and
`attempts` with IDs, start times, status and `reviewed_evidence`. No action
arguments, destinations, receipt bodies or private task reports are included.
Before displaying a buffered response, repeat the access check with `HEAD`
on the same path and the original `ETag` as `If-Match`. Only 204 confirms
the same readable record. Refresh on 412.

## Draft from reviewed evidence

To generate a candidate, send the duty and the evidence reference to
`POST /api/v1/tasks/{task}/skills/draft`. For example:

```json
{
  "duty": "match",
  "basis": {
    "kind": "receipt",
    "attempt_id": "b46428dc-2879-4619-841e-ff8a01eb97fc"
  }
}
```

Use a verified attempt included in the seat's current, human-reviewed
outcome. An unreviewed draft, a response without a verified receipt or an
unrelated attempt is insufficient. Alternatively, use
`{"kind":"feedback","feedback_id":"..."}` for an unrevoked task correction
from someone who can still review that team. The caller needs independent
review access. A personal preference cannot supply evidence.

The service constructs a verification procedure from the published duty's
evidence requirements and, for a receipt, the verified capability. It does
not copy the task, correction text, arguments, destination, provider response
or outcome into the method. Drafting calls no model and assigns no work.
This is a bounded template, not an inference about a new business rule.

The first request returns 201 and `{"id":"..."}`. Repeating the same duty,
role version and evidence for the same seat and task returns 200 and the
same ID after rechecking permissions. The candidate appears in the seat's
history with `generated: true`. Replay and activation are separate actions.

## Replay and activation

The authenticated API supports this workflow:

1. Save a passing synthetic role suite with
   `POST /api/v1/models/{profile}/replay`. The profile must permit role replay
   and be configured with zero cost and no credential. Rerun suites recorded
   before the upgrade so the installation can reuse their synthetic inputs.
2. Use the generated version ID, or write a generalized method yourself.
   Omit customer examples, identifiers and credentials. Send
   `POST /api/v1/tasks/{task}/skills` with `name`, an existing `duty`,
   `method`, and a `basis` of `{"kind":"receipt","attempt_id":"..."}` or
   `{"kind":"feedback","feedback_id":"..."}`. Both authored and generated
   methods require the same proof: a verified receipt in that task's
   current reviewed outcome, or a task correction from a current reviewer.
   A successful tool call alone cannot seed a method. If the outcome's
   reviewer loses review access, earlier receipt-based methods become
   ineligible too.
3. Call `POST /api/v1/seats/{seat}/skills/{version}/replay` with
   `{"profile":"..."}`. The executor uses the saved suite with the new method
   and compares the full structured decisions. It dispatches no tools.
   The same reviewer must still hold the assignment that started the
   trial. If they lose review access and later regain it, start a new test.
4. An owner can pin a passing version with
   `POST /api/v1/seats/{seat}/skills/pin/{name}` and
   `{"expected":null,"version":"..."}`. Use the current version as
   `expected` to replace it, or `"version":null` to remove the pin.
   Rollback pins a prior version that still passes the current checks.
5. Review is the default. To adopt a passing version automatically when
   replay finishes at a safe checkpoint, an owner can enable
   `POST /api/v1/seats/{seat}/skill-review` with `{"auto_promote":true}`.
   Reviewers may suggest and test methods. Only a team owner or company
   administrator may change this setting, pin a version or roll it back.

### When a change takes effect

Automatic activation requires a passing trial on the **primary model**,
continuous opt-in throughout the trial, an unchanged pin for that method,
room for the method and a safe checkpoint. Switching to another version
and back is still a decision: a late pass cannot undo that rollback.
Changing an unrelated method does not interrupt the trial. Testing a
fallback does not activate a method. If a decision changed or the seat
is busy, the passing candidate remains available for review. Replay again
or pin it explicitly.

An active lease, an approved action queued for dispatch, an unsettled
write or a pending code job blocks replacement. If the source is withdrawn
or its reviewer loses access, an action that depended on that method
cannot use its old approval to proceed. Inspect the held task, restore
access or pin an eligible earlier version, then review the new proposal.
An owner cannot roll back to a method with a revoked source.

A rollback changes future guidance only. The journal retains the model
and method versions that produced each recorded attempt, including held
attempts. Receipts and prior versions remain in history. If a provider
has already accepted a write when its source is withdrawn, a verified
reply still belongs to the original attempt. Do not repeat the write.

### What the replay checks

Every original passing case remains unchanged. For receipt-based methods
the saved suite must independently require the same capability for that
duty. Add and verify a missing positive example in the role suite; the
service never derives its expected answer from the worker's own output.

For a positive example, the runner looks for the same synthetic request
and duty with no tools and an expected hold. If missing, it adds that one
counterexample for this trial only. With no authorized operation the
independent expected decision is to hold. Repeating the original successful
action fails. A feedback-only duty with just a no-tool hold can reuse it.
The response's `coverage` identifies the decision and control cases,
whether it added a case and why. A baseline can contain up to 16 cases;
the reserved extra control cannot be supplied by the caller.

Starting a new trial supersedes the previous pass for this version and
model. A missing response, partial pass, failed check or older late reply
cannot authorize use. Retry an interrupted trial. The audit event records
the original and tested suite digests and the coverage decision without
saving model answers. After upgrading to migration 128, replay pinned
methods before relying on them: earlier checks lack this control. A pin
is preserved even while its method is ineligible.

`GET /api/v1/seats/{seat}/skills` and the Work Desk's Learning history show
recent versions and recorded replay and pin states. If source access is
revoked or a source rule blocks or redacts method text, history hides
that text. The same checks apply to new drafts and retries. A redacted
method would differ from the version reviewed, so it cannot be used in
its place. Report-only rules leave the method available.

A pinned version informs live planning only when the role and running model
match a current replay and the original sources pass current access and
egress rules. The broker checks those conditions again before dispatch and
records the used versions with the attempt.

See the [method contracts](../schemas/skills-v1.json) for request shapes.
With `DATABASE_URL` pointing to a disposable PostgreSQL cluster, run:

```sh
cargo test --locked -p openemployee -p openemployee-store --lib -- replay:: skills:: --include-ignored --test-threads=1
```

The tests use local scripted models and provider fixtures. They do not
establish that a learned method improves production outcomes.
