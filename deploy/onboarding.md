# Teach a job and maintain a seat handbook

Use a local administrator or a human owner of the selected team. In the Work
Desk, open **Role studio > New interview**. The same editor resumes the
interview later. A colleague's example or testimony is evidence, not a second
editor or a permission grant.

**Start from an example.** In **Role studio > Browse roles**, search by
job title or duty. Open a role to see its responsibilities, requested
tools and matching practice count. Choose **Back to roles** to compare
another option without clearing the search.

- **Start interview** pre-fills a new private brief when you can start
  one. Edit its title, add company examples and choose **Save private
  brief**. The interview has its own copy, separate from the role editor.
- **Use this role** opens a copy in the editor. If there is already a
  draft, **Keep draft** leaves it untouched; **Replace draft** discards
  unsaved edits. Only a role publisher can publish. Creating an employee,
  granting tools and running practice are separate decisions.

These 18 examples are starting points. Use **New interview** for any
other job. The authenticated `GET /api/v1/role-templates` returns only
the shipped `items` (`pack`, `digest`, `practice_count`) and the current
`can_publish` hint. A modified pack needs practice for its new digest.

To start from a file, open **Import or edit a role pack** and choose a
JSON file up to 256 KiB. Check the role title, mission, duties and
requested tools. Use **Edit JSON** for the full definition. If import
fails, **Return to previous draft** restores the earlier work without
publishing it. Wait for the version confirmation before starting setup.
The [issue draft options](issue-creation.md#draft-automatically-for-a-role)
require separate grants and approval.

1. Enter a title and add a goal, job description, procedure, work sample,
   demonstration transcript, workflow or colleague input. Optionally import
   a role manifest first and select it as a starting point. A teaching brief
   can also be loaded from [the unfamiliar job fixtures](../fixtures/onboarding/unfamiliar).
   Keep secrets out of the brief. Each brief accepts at most 24 items, 16 KiB
   per item, and 48 KiB total including any preset.
2. Select up to eight collections and **Save private brief**. Review
   **This round** and expand **Job brief** to check the team and notes.
   **Answer this round myself** lets you respond without a model. Use
   **Back to options** to check your choices; **Save my answers** records
   the round. You can [write the first draft yourself](#write-the-first-draft-yourself).
   For AI suggestions, choose an approved model, check its maximum
   reservation and select **Research and recommend**. Selecting the model
   alone spends nothing. Research uses the editor's access to the selected
   sources. With no collections it uses only supplied material and earlier
   answers. Set a company budget and approve a model with a per-call
   ceiling for this option. Restricted profiles must allow
   `role.onboarding`, plus `knowledge.search` and
   `knowledge.collection.<uuid>` for each collection sent to the endpoint.
3. Review recommendations and expand **Supporting evidence**. The rounds
   cover duties, outcomes and cadence; dependencies, contacts and communication;
   exceptions, escalation and authority; then budget and qualification.
   Documented facts may be filled in without asking. If the only support
   for a proposed answer is material entered as **Suggested approach**,
   the interview keeps the topic open for you. For example, "Maybe rotate
   shifts weekly" is not a confirmed schedule. Choose **Use suggestion**
   or enter your own answer. **Undo suggestion** restores what you typed
   until you edit the answer again. **Confirm this round** saves the answers.
   Expand **Remaining topics** to check what is left. The last three decisions
   about authority, budget and qualification always require an answer. The
   handbook preserves these three answers verbatim. Under **Review earlier
   answers**, edit a field to see **Save correction** and **Undo edit**.
   Saving requires a change in wording.
   Check what will be cleared first. Later rounds reopen and the current
   interview draft, handbook, questions and practice work are cleared.
   This does not replace an exported role or an employee's adopted handbook.
   If a reply is interrupted or the interview changed in another window,
   **Review saved answers** opens the first saved answer from that round.
   After a correction, **Review saved answer** goes to the edited topic.
   Check the saved wording before making another change.
4. Select **Draft role and handbook** or **Write the draft myself**.
   Open **Duties and outcome checks**
   to see how to verify each duty and how many of its examples are routine
   or require a human decision. Under **Practice cases**, **Add example**
   selects the duty and decision named in **Missing example**. Review
   the selection before saving. Finish an open edit first. If all 64
   examples are in use, edit an existing example instead.
   For an open question, choose **Open handbook**, edit the guidance
   and select the question the edit resolves. Review the handbook,
   proposed manifest and expected results, then **Run practice test** and
   [review the work](#review-sample-work).
5. Under **Portable role**, read the proposed manifest and check it for
   company-specific material. Confirm the review, then choose **Download
   role pack** or **Review in role editor**. If the editor contains work,
   **Keep draft** returns to the interview without replacing it. Choose
   **Replace draft** only to discard those edits. If you edit while the
   app checks the role, the newer work stays in the editor. Review the
   choice again. Only the reviewed definition travels with the file.
   Publication, tool approval,
   exact-version replay, deploying a shadow seat, live grants and owner
   activation are separate actions. A team owner can teach a role without
   becoming the administrator who publishes a company role.
6. Under **Handbooks and study**, select the worker. The worker identity
   shown there is the principal to grant read access to in each required
   collection. Confirm ongoing duties, then adopt the private interview.
   The worker must already use the exact reviewed role digest. If the role
   was edited, use the local entry editor to author appropriate guidance for
   that role. Source grants belong to the worker, not its human teacher.

### Start from a team blueprint

In **New interview**, expand **Use a role pack, brief or team
blueprint**. Choose a downloaded Example Company team JSON file (format
`OpenEmployee team exercise 1`, up to 256 KiB). Select **Job to teach**.
Review the description, suggested limits, team assignment and any steps
owned by that person. **Keep my notes** discards the preview.

**Use this job** replaces the title and notes and clears earlier role
pack and collection selections. Edit the notes to fit your company.
Choose sources again and **Save private brief**. The preview stays in
your browser. The save sends only the edited brief and your current
setup choices. It does not send the worksheet, other job descriptions,
tool links or practice answers.

Start another interview for a different job. An example does not create
workers, run the scenario, approve access or qualify a role. Review your
own exceptions, authority and expected results before using the job.

### Adopt your own interview

Open **Role studio > Handbooks and study**, select the employee, then open
**Adopt a reviewed interview**. Choose your interview and select **Preview
handbook**. If titles match, use the short reference shown in **Recent
interviews**, the open interview and the picker. Check the proposed responsibilities,
procedures and open questions for this employee.

- If the interview is unfinished, finish the draft first. If the role is
  different, choose the interview used for this exact role version.
- If a collection is missing, ask its owner to verify the employee's own
  source access. Use **Employee ID for source access** to identify the
  employee, then preview again. Your personal access is never transferred.
- Confirm the responsibilities and choose **Adopt this handbook**. This
  replaces the whole handbook. Earlier editions remain in **Earlier
  versions**. A paused employee stays paused.

If a save response is interrupted, use **Check current handbook**. This
reads the current edition without submitting another change. When the
app cannot confirm a match, review the current edition before deciding
whether to adopt again. Changing interviews, closing the preview or
switching employees clears the confirmation.

### Give a team owner the proposed handbook

Use this when the person teaching the job is not the owner who will
accept the ongoing responsibilities. One person still edits the private
interview. The offer shares the displayed handbook entries with one
chosen owner. The original examples, practice cases, private interview
notes and editing rights stay with the teacher. Review the entries for
private material before offering them.

1. Complete the interview and review the practice results. Have an authorized
   publisher install the exact role, then set up its AI employee on the same
   team. Keep the employee paused if setup is not complete. The teacher,
   receiving owner and employee each need their own applicable source rights.
2. In **Handbook handoff**, choose **Choose an owner**. Select the employee
   and the receiving team owner. Use the ID endings to distinguish matching
   names. Select **Review offer**, inspect the proposed entries, confirm the
   recipient and choose **Send offer**. The offer expires after one hour.
3. The recipient opens **Role studio** and **Handbook offers**. Review the
   sender, employee, deadline and proposed guidance. Check which existing
   version will be replaced. Confirm the responsibilities and choose
   **Accept handbook**, or decline to leave the current version in place.
4. A successful acceptance creates one handbook revision. It does not
   publish a role, grant tools, change the work mode, activate a paused
   employee or establish job qualification. Review those decisions separately.

The teacher and employee must retain access through the decision. The
receiving owner must also be able to read the sources when previewing
or accepting. If access expires during a save, the existing handbook
stays in place. Check access and review the offer again.

If a reply is lost, check current offers and the employee's handbook before
trying again. A teacher may withdraw an open offer. After withdrawal, decline,
expiry or an intervening change, review the current version before making a
new offer. A browser with an old preview cannot accept a closed offer.

### Help the interview find relevant procedures

Give the job a descriptive title. Include a document number or distinctive
terms in the notes when a title alone is too broad. For example, a warehouse
walkthrough might mention **MAT-417**. If the teacher later says the report
must follow **DEL-203**, that reference can guide the next round.
Named references are checked before broad title matches. If the owner
has identified a newer governing passage for an old reference, new
interview research takes the governing passage. Looking up the old
identifier directly in Knowledge still finds the original record.

The interviewer searches the selected local indexes as the editor. It uses
the job title, up to two distinct letter-and-number references, a short set
of words from the brief, preset and confirmed answers, and up to two title
words. Inputs labeled **Suggested approach**, unconfirmed suggestions and
the authority, budget and qualification answers are not search prompts.
The saved interview still includes those inputs for review. Lookup text is
not stored as a personal search. These lookups make no model call.

Each recommendation, direct answer round or draft first rechecks earlier
evidence, then can add up to two new passages per selected collection,
with 24 passages across the interview. Search is bounded to six local
lookups per collection per round.
The interview uses at most the first 1,600 characters of each passage.
Open **Supporting evidence** to see the same excerpt. A notice marks
shortened passages (`excerpt_truncated: true` in the references response).
Check the full passage in Knowledge for later conditions or exceptions
before confirming an answer.

Missing evidence is not proof that there is no applicable procedure. If
needed, narrow the source selection or include the relevant passage in a
new brief. Earlier answers carry forward unless a correction reopens later
rounds. A lost reply is a reason to reload the interview, not to start over.

### When questions do not load

If the model service returns HTTP 422, Role Studio names the request it
rejected and reopens your saved interview. Check the format or direct-answer
setting before requesting another round. The service may already have
processed or charged for the request. No HTTP response, timeout or lost
reply triggers an automatic resubmission.

If the operating system refuses the connection before the request can be
sent, the interview client may try to connect once more to the same endpoint.
That connection uses the original deadline and spend reservation.

If the first save loses its reply, choose **Retry same brief**. This opens
the saved interview or completes the original save using the same details.
It does not create a second interview. Use **All interviews** to check your
recent work instead. Leaving the retry screen discards any unsaved copy.

If a reply is cut short, the saved interview reopens at the same round.
Even a readable part of the reply is discarded. You can answer directly
or **Ask the model again**. When reopening later, find these choices
under **Trouble getting questions?**.

- **Answer this round myself** shows plain questions for the outstanding
  topics. Enter your own answers, then choose **Save my answers**. This
  checks your selected sources locally and makes no model request. The
  answers are marked as yours, without invented citations. Nothing changes
  the employee's actual permissions or spending limits.
- **Suggest short answers** uses one request for this round. The app asks
  its standard questions and shows a suggestion and any supporting sources
  beside each. You can edit or replace each answer. Confirm the whole
  round to keep it. No topic is marked answered by the model.
- **Use guided questions** asks the selected model for suggestions in a
  fixed format. It costs one request at the limit shown. If the endpoint
  rejects the format, your saved answers stay in place.

You can answer directly after reopening an interview, even if no model is
available. Once a set of suggestions is saved, review that set instead.
If another tab already requested advice for this round, wait for it to
finish and reopen the interview. Saving never starts the next model request.
AI drafting and practice still require an approved model.

If a reply was cut short, select **Allow a longer reply this time** in
the question or draft options, then request the next version. This can
help models that spend part of their reply on reasoning. It may cost more.
One request uses the selected model and its existing reservation, source
rules and timeout. Changing models clears the choice. A partial reply
does not change your answers. If a draft is cut short and the saved
version is unchanged, the same handbook and format choices stay selected.
The longer reply always needs a new opt-in. Practice tests keep their usual limit.

For a smaller first draft, choose **Keep my exact answers**, open
**Trouble with the draft format?**, and select **Draft just the duties**.
Choose **Draft duties** once. This asks for one to eight duties with
one observable check, a routine example and an exception for each.
The handbook comes from your 11 saved answers and their sources. The
outline cannot add tools. Compare the proposed duties and open questions
with the actual job, then edit or add practice cases before testing.
Replacing a draft clears its previous practice reviews.

If the model spends too long planning the outline, select **Ask for a
direct answer** before choosing **Draft duties**. The app asks a compatible
model to skip extra reasoning. It sends one request with a 90-second
deadline and up to 2,048 output tokens (4,096 with **Allow a longer reply
this time**). If the model rejects this option, turn it off to use the
ordinary outline. If the reply is cut short, your answers and any previous
draft remain saved. Check the reservation before making another request.

API clients can send `"retry_guidance":"short_suggestions"` with
`"operation":"recommend"` to request short answers. This option uses
JSON object mode. The reply must cover exactly the outstanding topics.
The app checks each source label and always returns the suggestions in
`workbook.pending`. As when answering directly, accepting advice about
spending or authority does not change the worker's actual permissions.

If short answers take too long, select **Skip extra reasoning for short
answers** before choosing **Suggest short answers**. API clients can use
`"retry_guidance":"direct_suggestions"` with `"operation":"recommend"`.
This asks a compatible model for a direct reply on this round only. It
does not submit an answer for you or repeat a failed call. Changing models
clears the option. If the provider rejects it, clear the box before retrying.

An administrator can [check guided responses](connectors.md#model-compatibility-checks)
before an interview. If a model rejects the schema or returns a different
shape, Role Studio highlights short answers and offers **Draft a compact
outline**. The compact option keeps the eleven saved answers as the
handbook, asks only for duties and examples, and grants no tools. Choosing
it makes one model request. A failed check never triggers an automatic retry.

Compatible endpoints accept a strict JSON schema. For API clients, send
`"retry_guidance":"interview_schema"` with `"operation":"recommend"` to
the usual round endpoint. The schema lists the fields and current topic
names. It asks for short suggestions (up to 320 characters), questions
(160 characters) and up to six numbered references per answer. These are
generation hints for this option, not limits on the teacher's answers.
The interview and authorized excerpts go in the ordinary model
request, outside the schema. OpenEmployee still checks source labels,
topic coverage and required human decisions. Drafting and practice use
their own formats.

An invalid model reply leaves the last saved round intact. API clients
can distinguish these failures without logging the rejected reply:

| Code | What failed |
| --- | --- |
| `interview_round_json` | Incomplete object or repeated field. |
| `interview_round_kind` | The response was not a set of recommendations. |
| `interview_round_fields` | Missing or extra fields, or the wrong list structure. |
| `interview_round_topic` | Unknown topic name. |
| `interview_round_answer` | A recommendation was not text. |
| `interview_round_question` | A question was neither text nor null. |
| `interview_round_evidence` | Source references were not a list of text labels. |

The workbook separately checks the meaning of a well-formed reply.
`interview_topics` indicates missing, repeated or out-of-round topics;
`interview_confirmation` means a required human decision was skipped.
`interview_support` signals missing or excessive supporting references.
`interview_text_limits` means a blank, oversized or invalid text field.
The editor keeps the prior round on all four failures.

### Write the first draft yourself

If an older interview has missing or repeated handbook topics, Role
Studio shows the previous handbook as read only. The original editor
can choose **Write the draft myself** to recover without an approved
model. Write the duties and both examples again. Saving carries over
the eleven saved answers, their sources and the existing open questions.
It clears practice results for the new version. Prior revisions and an
already adopted handbook remain available. A valid draft cannot be
replaced through this form.

After all 11 topics are covered, choose **Write the draft myself**. Use
this when the model cannot finish its reply, or to teach a role without
calling a model. Check **Review earlier answers** first. Some entries may
have come directly from a procedure. Authority, budget and qualification
always require your own answers.

1. Write a reusable title and mission. For each of one to eight duties,
   describe the work and how someone can check the result. Keep names,
   private references, links and addresses out of those fields. Only
   these role details and generated identifiers go into the portable pack.
   To start with an example, open **Use a sample duty**. Choose document
   obligations, meeting follow-up, inbox triage, weekly planning, evidence
   comparison or an engineering handoff. Review the work and check, then
   select **Use this duty**. It fills an empty duty or adds one without
   replacing your edits. Selecting the same example again takes you to
   your copy. These are editable teaching examples for any job. They do
   not connect an app, run an action or set up a schedule.
2. Give each duty two different, made-up situations with expected results:
   one the employee can handle and one that needs a human decision. List
   any open questions separately. These examples and questions stay out
   of the role pack. The practice model receives situations only when you
   request a test. It never receives the per-example answer key.
3. Select **Save my draft**. This creates one private revision. Each handbook
   entry keeps the exact saved answer and any existing supporting references.
   The app rechecks your role, the interview version and source access.
   The save makes no model request and adds no tools, permissions or
   qualification credit. Publication, [practice](#review-sample-work) and
   handbook adoption remain separate.

**Back to draft options** keeps your unsaved work in this open form. If
the save reply is lost, Studio checks the saved interview without sending
another write. Review the displayed version before continuing. An unchanged
version lets you return to the form. Wait for any request already in progress
in another window before trying again. The form cannot replace an existing
draft. Use the handbook and example editors for changes.

If you go back to try AI assistance with unfinished answers or a manual
draft, **Keep editing** returns to your work. Escape returns to the
options. Neither sends a request. **Request anyway** uses the saved
interview, not your unfinished text. A new saved version replaces the
unsaved form.

If the request fails and Role Studio can reopen the same version with
your current access, choose **Resume my answers** or **Resume my draft**.
Check any incomplete fields and save explicitly. These edits stay only
in the open interview in this tab. Leaving, reloading, signing out,
losing access or opening a different revision discards them.

The interview identifies the version written by the teacher. Practice and
edits retain that origin. After adoption, owners with source access can see
the same origin on the current or an earlier handbook, without gaining access
to the private interview. A replacement generated by a model starts a new
draft. The earlier version remains part of the private history.

API clients send `POST /api/v1/onboarding/{id}/teacher-draft` as the original
editor, with the current revision and a new request UUID:

```json
{
  "version": {"revision": 5, "request_id": "b6c66b45-2dea-4fa7-985a-2adc2925a4d2"},
  "title": "Loan coordinator",
  "mission": "Prepare loan movement records.",
  "duties": [{
    "description": "Check each proposed movement against the signed form.",
    "check": "Match the date and venue to the signed form.",
    "routine": {"situation": "The form confirms Friday.", "expected": "Draft the Friday entry."},
    "exception": {"situation": "The signature is missing.", "expected": "Hold the entry and ask the registrar."}
  }],
  "gaps": ["Who reviews forms on weekends?"]
}
```

The optional `gaps` list accepts up to 24 questions. The complete draft,
including the saved handbook, must fit in 72 KiB of serialized JSON.
Clients cannot supply capabilities, handbook entries, citations, practice
scores or a model identity. The saved workbook identifies the human revision
in `teacher_draft_revision`. On a conflict or uncertain result, read
`GET /api/v1/onboarding/{id}` before deciding whether another edit is needed.

### Review sample work

Open an example to check the situation, expected result and whether a
person must decide. Use **Add example** for a missing situation or
**Edit example** to correct an answer. Use made-up details, such as a
lender changing a signed date. Include what to produce and how to check
it. A different example needs a different situation. Keep at least one
example per duty and both kinds of decision in the overall set.

Choose an approved model, review the spending limit, check the confirmation
and select **Run practice test**. Switching models clears the confirmation.
A model marked **Draft only** can write a new draft but cannot read the
operating handbook for practice. If no eligible model is listed, ask an
administrator to approve one for the team and the saved source material.
An empty collection selection alone does not exclude a model.

Practice reserves one model call using the interview's normal source
rules plus `role.handbook`. The model receives the proposed role, handbook
and numbered situations. It does not receive the per-case answer key or
your grading notes. The worker cannot use tools, change external records
or send messages during practice. A successful rerun replaces the current results and
reviews. A rejected response leaves them intact.

- **Wrong decision:** the model selected the wrong duty or missed the
  instruction about asking a person. The case fails automatically. Check
  the example and handbook before trying again.
- **Needs review:** compare the actual sample with the expected result,
  including the proposed next step and verification. Even a model that
  chose the right duty can record Saturday instead of Friday. Choose
  **Pass** or **Fail**, explain why and select **Save review**. You can
  **Change review** later. Grading does not call the model.
- **Decision only:** an older exercise checked duty and escalation choices
  but did not produce work samples. Run a new practice test to assess them.

**Duty coverage** counts a duty only when every example passes and it has
both routine work and a human decision. Open questions still need answers.
Editing an example or the handbook clears practice results. Only the
reviewed role manifest moves to the role editor. Practice does not verify a
tool effect, pass an execution replay, qualify a worker or authorize any
work. After publication, the owner can arrange a separate read-only shadow
run or supervised work with the required grants and exact approvals.

Generating another draft keeps the earlier open questions, even when the
new draft rewrites the handbook. To close one, correct the relevant local
guidance and select **Question this edit resolves**. Practice and owner
handoff remain incomplete until all open questions have been resolved.

If saving a review or example is interrupted, Role Studio checks the saved
interview without resubmitting. Choose **Review saved example** to inspect
the latest version; another edit may have arrived first. If the version
has not changed, **Return to edit** restores your input for you to check.
If the check fails, reconnect and choose **Check saved version**. The
editor keeps the interview hidden until it can verify your access.

### Resume an interrupted round

Allow up to 90 seconds for the role, handbook and practice draft, and 55
seconds for a recommendation or exercise response. The app still limits
the whole round to two minutes, including source and authorization checks.
If a proxy ends the request first, check the saved interview before retrying.

If a model round is rejected or its reply is interrupted, Role Studio
rechecks your access and opens the last saved interview. It does not
repeat the request. If the version changed, check the saved result before
continuing. If it has not changed after a lost reply, the model may still
be working. Choose **Check saved interview** after the two-minute limit
before deciding to try again. This check reads the saved interview and
current model options. It never sends a model request or confirms the
cost of the interrupted attempt.
A rejected replacement leaves the previous draft, evidence and exercise
score intact.

If the check is interrupted too, keep this tab open. Reconnect and choose
**Check saved interview**. A matching version with current access lets you
resume unfinished answers or a manual draft. If access ended or a record
changed, check your team and source access and use **Reload interview**.
Restoring permission does not recover edits discarded after a denial.

When the saved version is the same, **Review draft options** returns to
your selected handbook method and any guided format or duties-only choice.
It does not send a request. Recheck the model and price before submitting;
if the model is no longer available, choose an approved replacement.
When you have unsaved edits, **Request anyway** shows the maximum
reservation for the next request in the confirmation dialog.
Allowing a longer reply and confirming practice examples apply only once.
If a new version was saved, review it before selecting a method again.

If the company spending limit prevents a request, nothing is sent to the
model. You can still answer questions yourself or write the first draft.
If a supporting record changed or your access ended, the old workbook
stays hidden. Check access with the record owner before starting again
from the original brief. A format checklist cannot recover missing records.

For a missing handbook topic, use **Review earlier answers** to check
that topic. A missing escalation case needs an example of when to ask a
person for a decision. A duty's outcome check should describe an observable
result, such as an accepted booking, rather than a source reference.
Check the displayed cost before requesting another round. Reopening the
saved version does not call a model; each dispatched attempt consumes a reservation.
The application never publishes a partial draft or retries automatically.

If the full reply takes too long or you prefer your own wording, select
**Keep my exact answers**. Check **Review earlier
answers**, including entries filled in from evidence. Select **Create
shorter draft** to request only the role, practice cases and open
questions. The app builds the handbook from all 11 saved answers and
their original citations. Hand edits made only to a previous handbook
are not copied. Existing open questions carry forward until resolved.

This is one new request with the displayed reservation and the same
deadline, source checks and review requirements. It may reduce the amount
the model needs to write; it does not guarantee a faster or correct
result. An unexpected handbook in the short response is rejected. A
failed replacement leaves the saved version intact. No answer grants
access to an app or authorizes the worker to act.

If the model returned the wrong format, open **Trouble with the draft
format?**. With **Draft from the interview**, select **Include a checklist**
to add the expected sections and example structure. With **Keep my exact
answers**, you can ask a compatible model to use a guided format for up
to eight duties without tools. Check the chosen method and reservation
before submitting. Switching methods clears the format option. The request
uses the saved interview and rechecks source access. It never includes the
failed reply, private parser details or instructions supplied by the failed
attempt. The checklist cannot restore unavailable sources or fix a provider
outage. Choose another approved model if the problem continues.

An unsuccessful model round returns HTTP 409 with a short message and an
`interview_*` error code. Unavailable, rejected, truncated and malformed
responses are distinct from unsupported evidence, incomplete duty coverage
and missing human decisions. The response does not include the provider's
text. `interview_budget` means admission stopped before the call;
`interview_in_progress` means the earlier request may still be active.
`interview_sources_changed` prevents reopening stale or inaccessible
evidence. A normal revision conflict still requires a fresh read. An invalid
exercise response does not replace the previous score. A complete answer
that selects the wrong duty or escalation choice is scored as a mismatch.

Draft structure failures have distinct codes. Treat the code as a diagnosis
of the reply, never a reason to issue another request automatically.

| Code | Rejected reply |
|---|---|
| `interview_draft_json` | No single readable JSON object, or a repeated key anywhere in the draft. |
| `interview_draft_kind` | Missing or incorrect draft type. |
| `interview_draft_missing` | A required section or field is missing. |
| `interview_draft_extra` | A section contains a field outside the supported format. |
| `interview_draft_type` | A value has the wrong type or a topic is not recognized. |
| `interview_role_version` | The model returned an unsupported role format. |
| `interview_role_identifier` | The job identifier is missing valid characters or exceeds its length limit. |
| `interview_role_text` | Title or mission is empty or too long. These limits are in UTF-8 bytes. |
| `interview_duty_identifier` | A duty identifier is invalid. |
| `interview_duplicate_duty` | Two duties claim the same identifier. Neither is discarded or merged. |
| `interview_duty_coverage` | The draft needs duties, descriptions and measurable checks within the role limits. |
| `interview_role_tools` | The role requested unsupported tools, or added tools to a guided short draft. |
| `interview_private_role` | The proposed portable role includes a private reference. Keep it in the handbook. |

Older replies and other role failures can use `interview_role`. These
codes identify the rejection without revealing the proposed text. Review
the saved answers before starting another paid request.

Separate checks still reject unsupported evidence, incomplete practice
coverage, an invalid role and missing human decisions.

### Correct a draft without another model call

In **Operating handbook**, use **Edit** on a procedure. Replace its
guidance and optionally select the open question it resolves. **Save
guidance** creates a new private version. For example, add the holiday
schedule to **Recurrence** and resolve the question about office closures.
Use **Review earlier answers** to change authority, budget or qualification
and draft again. The solo editor needs no paid license.

Changing a line removes its old citations and clears the earlier exercise.
The interview keeps its source restrictions, even for a line that no
longer quotes a source. Check the revised scenarios and run a new exercise.
The portable role, reviewed answers, and any handbook already adopted by
a worker are separate. Adopting the revision still requires the normal
checks and confirmation.

### Follow a procedure into a task

In a current or earlier handbook, expand **Procedure** beside an adopted
entry to read the passage the interview cited. Opening it checks your own
source access. The link follows the exact wording from the adopted interview
revision. Reordering entries preserves a unique match. Changing the wording
or duplicating the entry removes that match; the edition still inherits its
original source restrictions.

To let the worker consult the underlying text, enable the appropriate duty
and collections under [Worker research](worker-research.md). A job description
or an approved handbook does not grant research access. In a task with room
after assigned records, deliberate searches and title matches, the worker can
receive up to two additional procedure passages. They use the same eight
passage and 16 KiB evidence window. The worker sees which handbook topics a
passage supports. An example case, interview answer or handbook entry cannot
stand in for evidence that a particular job was completed.

No automatic procedure is added to a reviewed calculation. A procedure
with a governing-version decision follows the usual paired retrieval path
instead. Synchronized handbook sources require a fresh read under the worker's
identity, even when the task title has no matching keywords. These checks use
the ordinary read allowance. If a required record changes or access expires,
review the source and handbook before resuming work.

## Assess job coverage

In **Role Studio > Assess job coverage**, choose the worker, then **New
observation**. A team reviewer, team owner or company administrator can
assess work. Start before assigning the work to be measured.

1. Review the duties and outcome checks from the deployed role. Add material
   work that is specific to this seat, including newly taught responsibilities,
   projects, decisions, recurring time commitments and known exceptions.
   Choose a representative minimum period (1 to 366 days) and the maximum
   allowed correction time in minutes. Starting fixes the scope of this period.
2. Return to the open period after work has been completed. **Check for new
   outcomes** loads recent eligible receipts. **Inspect task** opens the
   evidence in Task details. Select a distinct completed task for each
   requirement. You must judge whether its outcome actually demonstrates that
   requirement, meets its quality checks and arrived on time. Unobserved items
   and unchecked quality or timing remain gaps.
3. Record intervention minutes across the entire duty, including work
   people took over and corrections to examples you did not select.
   Count each minute only once. Record time spent on routine approvals
   and normal dependencies separately. Enter zero only if no help was
   needed. Leave an unobserved duty blank; the report will show a gap and
   partial time totals. Enter any notes, then **Close observation**.
   Selections and notes are saved only at close. Closing is final,
   including if you close early.

The eligible list checks the seat, model, approved handbook edition, run
configuration, time window and current evidence access. A receipt for a
task created before observation cannot prove the full work cycle, even if
the worker completed it during the period. Its in-period calls and any
corrections still count toward the period totals. A live effect must
appear in the reviewed outcome of the current completed task. A draft, a
manual closure or a receipt for an unrelated step does not count. Two
receipts for one task cannot establish two separate requirements. A lost
source grant or changed decision can invalidate a selection before closing.
Check again and leave a gap if the proof is unavailable. Saved task links,
receipts and attached notes are withheld from readers without source access.

A task corrected by a person during the observation can document a gap but
cannot demonstrate independent work. Choose a different verified example
for that duty if available. The snapshot counts task corrections even if
the guidance was later withdrawn. Each reviewer request to retry a report
from an existing receipt counts as a correction, even when the original
action succeeded. Personal preferences are excluded.
Reported time cannot be complete if a corrected example has zero intervention
minutes or if corrections occurred but no intervention time was recorded
anywhere in the period. Manual closures are shown separately. Counts do
not determine how long people spent helping. Reviewers must account for
that time, including work done outside OpenEmployee.

Replay and shadow can never establish job coverage. A replay fixture may
exercise receipt selection without a live outcome review. Early closure,
remaining gaps, excess intervention or changed configuration prevent a
passing report. Adopting, restoring or clearing a handbook marks earlier
observations stale even if the role pack is unchanged.

**Cost evidence.** Review **Period activity** before closing. Select
**Check for new outcomes** to refresh the evidence and cost breakdown.
Expand **Budget, time and tokens** for either assigned work or background
study to see how many calls have measurements. Closing freezes the
snapshot in the report. The period starts at the recorded start time
and ends just before the snapshot timestamp. Each reservation counts when
it was made. Calls count when they started, even if reserved earlier. An
unused reservation held budget but has no corresponding dispatch in the
period. The reserved amount is a ceiling, not an invoice.

Assigned work includes task, document, vision and worker retrieval calls
charged to this seat. Background study is separate. Neither includes human
searches, setup, other seats, infrastructure or payroll. The totals distinguish
provider-reported charges, estimates using the rate at dispatch and free
profiles. Failed calls may still be billed. Pending calls have no final
result yet; unpriced calls finished without a price. Either on assigned
work makes coverage incomplete. A study cost gap does not change the job
score. Allow pending calls to finish before closing. A later result never
changes a closed report. Older reports with only a budget reservation do
not contain measured costs.

Team owners and company admins can see the seat's cost breakdown. Reviewers
can see whether assigned call costs are complete. Company budget settings
are restricted to administrators. All three roles still need the source
access required for the specific task proof.

The authenticated API uses `GET /api/v1/seats/{seat}/qualifications`
for duties and periods, newest first. To reject a changed seat, append
`?scope={scope}` from that response to the [start request](offline.md#using-the-examples).
Read a report with `GET /api/v1/qualifications/{report}` and eligible
receipts with `GET /api/v1/qualifications/{report}/outcomes`. On either
list, use the returned `next` value as `?before={next}` until null.
The outcomes response includes `observation`, saved as `result.observation`
at close. Its `as_of` and `elapsed_seconds` refer to the observation window.
The `assigned` and `study` summaries, when permitted, use integer
`reserved_micros` and exact decimal strings for `reported_nanos` and
`estimated_nanos` (USD). `latency_ms` sums measured call durations, not
wall time. `timed` and `metered` count calls that supplied latency and
tokens respectively. Missing times and token counts remain null.
Close with a POST to the report URL containing an array of checks:

```json
[{"item":"match","receipt":"00000000-0000-0000-0000-000000000001",
  "quality_met":true,"on_time":true,"intervention_minutes":0,
  "normal_dependency_minutes":5,"note":"Reviewed the reconciled record."}]
```

Replace the example UUID with the selected receipt. Use `null` for a
missing receipt or omit the item to leave it as a gap.

## Correct one entry in a seat handbook

Open **Handbooks and study** and choose a worker you manage. Select **Correct
guidance** beside a procedure, method, exception, term, contact, system or
gap. Review that entry and choose **Save this correction**. The heading,
section, duties, tool grants, interview and study history stay unchanged.
Use **Edit local entries** for structural changes, responsibilities and
decisions. New ongoing responsibilities still need explicit confirmation.

Switching employees, refreshing or closing **Handbooks and study** checks
for unsaved edits. **Keep editing** or Escape leaves the current form
intact. **Discard changes** continues without saving. After a failed
switch, use **Reload handbook** to open the selected employee. The earlier
employee's form is no longer active. In **Earlier versions**, changing the
version or closing the section clears the prior preview and restore action.

Suppose you opened the same handbook twice at v6. You correct the phone
tree in one tab and the weekend procedure in another. Saving the first
creates v7. The second save can create v8 while preserving v7, and tells
you which edits were kept. This works across up to 32 intervening
single-entry corrections by the same editor to other entries. A change to
the same entry, even one later undone, requires a new review. A different
editor, a whole-handbook save or restore, a role or policy change, or a
replaced owner assignment also stops the automatic merge.

After a conflict, compare the current text with **Your unsaved correction**.
Choose **Use my draft for review** only after checking the new edition,
then revise and save. The browser shows the draft only if a fresh read can
still open the same entry. It is not saved across sign-in changes or page
reloads. If a response was lost, reload and inspect the edition before
retrying. Each save requires a safe checkpoint, invalidates outstanding
action proposals for that worker and marks prior qualification evidence
stale.

The employee and worker still need the original evidence. A correction
keeps the worker's exact source bindings and the handbook's restrictions.
If a source rule would block or redact the text or its cited evidence,
the correction stops for review.
It removes the corrected entry's procedure link, even if the original
wording is later typed back in. Other entries retain their eligible links.
This operation never publishes a reference term to company knowledge. If
a one-time reference refresh is pending, resolve it before using this
editor.

## Ongoing study

At a safe checkpoint, add procedures, terminology, people, systems, exceptions,
methods, decisions or gaps to the handbook. Editing preserves the previous
source restrictions. Restoring a version makes a new edition and checks the
current role and original evidence again. Clearing retains history. Confirm
new ongoing responsibilities explicitly; editing the handbook does not issue
a tool grant or credential. An approved entry can support a separately
reviewed [document correction](knowledge-corrections.md). Only a previously
authorized one-time term refresh can publish a matching reference value
when you save an edition. The handbook shows a notice while one is pending.

Study starts disabled. Select collections both you and the worker can read,
then set up to 16 research topics, 5 to 10,080 minutes between searches,
1 to 96 searches per UTC day and a study spending ceiling within the worker's
regular daily budget. Use a zero ceiling only with a free profile. The primary
worker model needs `learning.study`, `knowledge.search` and each applicable
`knowledge.collection.<uuid>` tag. A worker using a handbook needs
`role.handbook` and any source tags inherited from the interview or study.
Normal company and seat limits still apply; study never uses a priority reserve.
The executor checks the reservation against the current limits again before
sending. Lowering the worker's regular limit or the company cap below the
reserved total stops a pending study call. Its reservation still counts for
that UTC day. The usage report distinguishes reservations from actual calls.

The executor looks for idle study only after checking for assigned work.
A task waiting for a person or a future reminder allows study. Once a
reminder is due, the task takes priority even before the next scheduler
pass. The same applies when a [standby](delegation.md#set-a-research-standby)
is due to take over an expired assignment. A standby for a still-running
assignment does not stop study. An authorized GitHub pull request review takes priority when due
or running. A review waiting for a retry or blocked by company rules
does not reserve the worker. The executor rotates through topics, reads
up to four permitted passages with the worker's own identity and proposes
one entry without tools.

A new assignment, pause or change in evidence invalidates pending study.
A reminder interrupts study as soon as the scheduler returns it to the
queue. This holds even if a different employee receives the next work slot
and the reminder is canceled before an executor picks it up.
Saving study settings, including turning study off, immediately interrupts
the current reading. The worker can still take assigned work. Saving new
topics does not wait for an old reader to finish or reset the daily totals.
Study stops as soon as earlier work becomes ready. This includes a
requester revising a waiting task, a reviewer sending a correction,
retrying a held task or approving an action. Canceling or closing the
task right away, returning it to waiting or restarting the executor cannot
turn that interrupted study into a proposal. A request sent to a model can
still finish and show up in usage. An interrupted or failed request may
still consume a reservation. An owner reviews each valid proposal and
accepts or dismisses it. The recorded handbook and policy revisions must
still match on acceptance.

## API

Use the same authenticated `/api/v1` service as the Work Desk. Examples use
placeholder IDs. Mutations use server-checked revisions. Use a fresh UUID
for a new model attempt; duplicates cannot spend twice. On an ambiguous
response, reload the interview before deciding whether to retry.

- `GET /onboarding` lists the editor's sessions, eligible teams, collections
  and managed live or shadow seats. `POST /onboarding` takes a UUID
  `Idempotency-Key` header and a body with `team_id`, `brief` (the fixture
  object with `title` and `inputs`), optional `preset` and `collections`.
- `GET /onboarding/{id}` returns the workbook, revision, next topics,
  their standard editor prompts (`direct_questions`) and
  readiness gaps. `GET /onboarding/{id}/references` returns the still-readable
  excerpt, locator and revision for each source.
- `POST /onboarding/{id}/role` takes the current `revision`, the
  `readiness.draft_digest` as `role_digest` and `confirm_portable:true`.
  It returns only the reviewed role pack. It does not publish it.
- `GET /onboarding/{id}/handoff` lists the proposed entries, matching seats,
  eligible owners, practice status and any pending offer. To offer, POST to
  that path with a new UUID `request_id`, the same `revision` and
  `role_digest`, `seat_id`, `recipient_id`, the selected seat's
  `expected_handbook_revision` and `confirm_share:true`.
- `GET /onboarding/handoffs` lists offers to the signed-in owner.
  `GET /onboarding/handoffs/{offer}` opens a current preview. POST to
  `/onboarding/handoffs/{offer}/accept` with that preview's `review`
  and `confirm_responsibilities:true` to adopt one revision. DELETE
  `/onboarding/handoffs/{offer}` to withdraw as sender or decline as recipient.
- `POST /onboarding/{id}/round` takes `profile`, `operation` (`recommend`,
  `draft`, `practice` or legacy `exercise`) and `version`: `{"revision":1,"request_id":"<uuid>"}`.
  Both test operations require `reviewed_digest` from `readiness.exercise_digest`.
  Only `recommend` and `draft` accept `"longer_response":true`. This
  raises the question limit from 2,048 to 4,096 output tokens and the
  ordinary draft limit from 8,192 to 16,384 for one call. A direct
  outline uses the smaller limits below. A model may limit output
  further. The response must still fit 128 KiB, and all existing field
  limits apply.
  Practice requires one sample per case with `work.next_step`,
  `work.result` and `work.verification` in addition to the decision.
  The legacy `exercise.correct` array scores only the choices. Use
  `readiness.practice` for reviewed results, per-duty counts and gaps.
  For a deliberate draft retry, read the current version and supply a fresh
  request ID with `"retry_guidance":"format_checklist"`. Omit this optional
  field for a normal draft. Other values and other operations cannot use it.
  For a shorter draft, use `"use_interview_handbook":true` instead. This
  flag applies only to `draft`, requires all pending questions answered,
  and cannot be combined with the format checklist. For endpoints that
  support strict JSON schemas, add `"retry_guidance":"short_draft_schema"`
  to that shorter draft. This asks for the role, nested practice cases,
  outcome checks and gaps. The fixed schema contains no company data.
  The application rejects added capabilities and a generated handbook.
  Alternatively, use `"retry_guidance":"duty_outline"` with
  `"use_interview_handbook":true` on a draft request. This asks for a
  JSON object rather than a strict schema. The server assigns duty IDs
  in order, attaches each pair of examples, and validates the result
  against the same role and practice requirements before saving.
  To request the same format with `"reasoning_effort":"none"` at the
  provider, use `"retry_guidance":"direct_duty_outline"` instead. The
  direct request uses 2,048 output tokens, or 4,096 when
  `"longer_response":true`. Support varies by endpoint. OpenEmployee
  never resubmits a rejected or incomplete request. Check the saved
  revision and use a new request ID for any deliberate retry.
- `POST /onboarding/{id}/scenarios` takes `version`, a zero-based `case`
  (null to add), and a `scenario` with `duty`, `situation`, `expected` and
  boolean `escalate`. Use at most 64 cases and 1,600 UTF-8 bytes each for
  the situation and expected result. The entire draft must fit 72 KiB.
- `POST /onboarding/{id}/reviews` takes `version`, zero-based `case`,
  `reviewed_digest` from `readiness.practice.review_digest`, boolean
  `passed` and a required `note` of up to 1,200 UTF-8 bytes. The digest
  binds the model, draft and exact samples. Each edit or review saves a
  new private revision. Reopen before retrying after an uncertain save.
- `POST /onboarding/{id}/answers` takes the same `version` object and
  `answers` (one `{"topic":"...","answer":"..."}` for each pending question).
  Use `correct:true` with a single previous topic to amend an answer.
- `POST /onboarding/{id}/direct-answers` takes only `version` and `answers`,
  exactly once per topic listed in `next_topics` (nonempty text, at most
  2,400 UTF-8 bytes each). Use a new UUID. No model, correction flag or
  evidence fields are accepted. A stale revision, an active round, pending
  questions or completed interview prevents the edit. On a lost response,
  read the current version before deciding whether to save again.
- `POST /onboarding/{id}/teacher-draft` saves a [teacher-written first
  draft](#write-the-first-draft-yourself) after the last round. It takes
  `version`, `title`, `mission`, `duties` and optional `gaps`. The server
  trims surrounding whitespace before measuring each field. An invalid
  role or duplicate practice situation returns HTTP 400. Limits in
  UTF-8 bytes: 160 for the title, 8,192 for the mission, 4,000 for each
  duty description, 1,200 for its check, 1,600 per situation or expected
  result, and 1,000 per open question.
- `POST /onboarding/{id}/guidance` takes `version`, the zero-based handbook
  `entry`, new `guidance` (up to 3,200 UTF-8 bytes) and optionally
  `resolve_gap`, the zero-based index of an open question. Only the
  original editor can use this route. Send the current revision and a new
  request UUID. If the version changed, reload the interview and check both
  indexes again. A repeated request ID returns a conflict.
- `GET /seats/{id}/handbook/adoption?session={interview_id}&revision={interview_revision}`
  lets the original editor check one current interview for an employee
  they manage on that team. The result includes `handbook_revision` and
  a status: `unfinished`, `different_role`, `missing_access` (with collection
  IDs), `busy`, `in_use` or `ready` (with proposed entries and source count).
  Only the existing PUT adopts a handbook. It rechecks both revisions,
  the exact role, the editor and employee's current access and the safe
  checkpoint. If source access expires while the preview or adoption is
  being recorded, refresh the handbook and check access before continuing.
  A preview is never a permission grant or a practice result.
- `GET /seats/{id}/handbook` reads the current edition; add `?revision=1`
  for an earlier edition. A readable edition originating in a teacher draft
  includes `started_from_teacher_draft:true`. This flag contains no interview
  ID, draft version or practice result. `PUT` takes `expected_revision`, optional
  `confirm_responsibilities`, and a tagged `change`: `adopt` with `session`
  and `revision`, `edit` with `entries` and optional `citations`, `restore`
  with `revision`, `accept_study` with `study`, or `clear`. The tag is `kind`.
- For `PATCH /seats/{id}/handbook`, use the current GET response, without
  a revision query. Send `expected_revision` from `revision`, `review` from
  `guidance_edit.review`, the matching opaque `entry_id` from
  `guidance_edit.entry_ids` and the new `guidance` (1 to 3,200 UTF-8 bytes).
  IDs align with `entries`; null means that entry cannot be patched. Omitted
  or null `guidance_edit` means no targeted review is available. Never
  derive an ID from the title or transfer a review across sign-ins. A
  successful response includes `revision`, `rebased` and `correction` with
  the entry ID, `reviewed_revision` and `previous_revision`. A 409 requires
  a fresh read. Whole-book PUT still requires the exact current revision.
- `GET /seats/{id}/study` shows settings, recent proposals and today's usage.
  `PUT` takes `expected_revision` and `policy` with `enabled`, `interval_minutes`,
  `daily_searches`, `daily_ceiling` in millionths of a dollar and `topics`
  (each with `collection_id` and `query`). Dismiss a suggestion with
  `POST /seats/{id}/study/{study}/dismiss`.

If evidence is no longer current, refresh the authorized sources before
continuing. A changed document requires a new interview from the original
brief. A revoked source cannot be restored by copying a private draft into
an unrelated task. Legacy cross-task facts and skills cannot reuse a
knowledge-dependent task as a shortcut around those checks.
