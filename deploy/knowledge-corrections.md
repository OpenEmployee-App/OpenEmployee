# Correct a local procedure or reference

Use **Knowledge** to propose a precise change supported by a worker's
approved operating handbook. For example, a dispatch desk has moved to Oak
Street. The current company directory says "Oak Street", but a procedure
still says "Send to Cedar Street today." Change only the street name.

A correction creates a revision of text published in OpenEmployee. It
never sends an update to an external source, changes the seat's role, or
grants the worker a publisher credential. Company controls can block
`knowledge.revise` entirely or require human review.

For an upstream plain-text handbook, use the separately approved
[MediaWiki work action](job-actions.md#mediawiki-text-amendment).
A local correction never triggers that action. Publishing upstream does
not change a local document or force a knowledge index refresh.

Use the governing passage as evidence when the collection owner has
[resolved a conflict](governing-passages.md). A superseded passage cannot
support a correction. Updating either half of a pair requires manual
review because publishing a revision retires the existing decision.

## Who can do what

- A human team owner or company administrator can propose a correction for
  a supervised or autonomous seat they manage. The seat must be enabled,
  unpaused and released. Both principals need independent read access to
  the collection. A visible profile, requester access or an administrator
  title alone is insufficient.
- To publish a suggestion, a manager also needs the collection's current
  **Can publish** permission. The default **Any authorized publisher**
  permits a manager with both rights to review their own suggestion. The
  author or an authorized publisher can dismiss it.
- A collection owner who also manages the worker can [name a second
  reviewer](#ask-one-other-publisher-to-review). Only that person can
  publish this suggestion. Either participant can dismiss it.
  A publisher API key cannot propose, review, authorize or decide a correction.
- Only an administrator who also owns the collection can authorize a
  [one-time reference refresh](#one-time-reference-refresh) or an explicit
  [recurring refresh](#recurring-reference-refresh). Both start
  disabled and require an autonomous worker. Any administrator can revoke
  a known rule by ID, including when the worker is paused.

## Suggest and review a change

1. In the local collection, publish the independent source as a **Record**.
   Give the worker read access using its principal ID from **Operating
   handbook**. Grant the proposed reviewer access separately. Finish changes
   to collection membership before approving the handbook.
2. Review the evidence and approve an [operating handbook](onboarding.md)
   entry, including the supporting citation. An entry can come from a
   reviewed study suggestion. The current handbook must match the current
   role, cite at least one current passage and use this collection alone.
   Its approver must still manage the worker. The target document cannot
   itself be a source for the handbook.
3. In **Knowledge**, find the outdated text, choose **Check source**, then
   **Suggest correction**. Choose the worker, the approved handbook entry
   and a different document as evidence. Eligible sections are procedures,
   terms, contacts, systems, exceptions and methods. Decisions, unverified
   gaps and responsibilities cannot be turned into documentation this way.
4. Select one unique phrase from the current passage. Enter its exact
   replacement from both the approved guidance and the supporting passage.
   In the example, use "Cedar Street" and "Oak Street". The form can
   prefill wording common to the two sources. **Save suggestion** does not
   publish.
5. Select the same collection and choose **Tools > Review corrections**. The
   appropriate worker's queue shows recently submitted changes in the
   current access scope. Open a pending item to see the complete affected
   record before and after, source version, handbook edition, supporting
   excerpt and author. Confirm the change still makes sense in context:
   a matching quotation alone does not prove the procedure is correct.
6. Choose **Publish this exact change** or **Dismiss suggestion**. Publishing
   waits for a safe worker checkpoint. Search again to check the new
   revision. The previous citation no longer resolves. The publication
   retains the document ID, title, section names, authority, dates and
   every unrelated record. The new source version is `oe-correction:<id>`.

The target must be text authored locally as a **Procedure** or **Reference**
without an external URL. File extraction, media projections, connector
indexes, publisher feeds and live-only sources are not editable here.
The selected record is limited to 32 KiB. The old phrase may be up to
4,096 bytes and its replacement up to 3,200 bytes. Repeated section names
are safe: the server checks the passage ordinal within the original document.
Search passages can overlap. New local text publications preserve the
exact editable record structure for the current revision. Older authored
documents qualify only if the original publication history and full digest
prove that recovery is lossless. Republish the original text through the
ordinary publication form if the old projection cannot prove this.

Ordinary suggestions expire after seven days. A moved or replaced source, a newer
handbook, a changed seat policy or collection generation, or revoked rights
can invalidate a pending edit. Refresh the queue and prepare a new suggestion
with current evidence. Pausing prevents use of the seat. A restore expires
pending suggestions and retires outstanding term rules. Publishing is
transactional: the application verifies the full document digest and reads
back every new passage before recording the receipt. A repeated confirmation
from the same authorized session with the same digest returns the recorded
publication without applying it twice. If the confirmation is interrupted,
use **Check saved status** before deciding whether to retry.

## Ask one other publisher to review

Use this option when a document needs another person's judgment. It is a
choice for one edit, not a standing permission or a collection-wide rule.

1. As the collection owner, choose **Only a reviewer I select** in
   **Who can publish this change?**. Pick an existing publisher who also
   manages this worker. The picker shows only visible people, excludes
   yourself and distinguishes matching names by a short ID. For larger
   lists, narrow the results by name. This does not give anyone new access.
2. Choose a deadline in the displayed local time zone. The default is one
   hour, shortened if needed. The maximum is the earliest of seven days,
   the author's session expiry and either participant's grant expiry.
   Choose **Save suggestion**. The named reviewer finds it under
   **Tools > Review corrections** for the collection and worker. This
   creates a local review request; it does not send a message.
3. The reviewer opens the item marked **For your review**, checks the
   highlighted phrase in both complete records and compares the handbook
   guidance with the independent source. **Publish this exact change**
   writes a new local revision. **Dismiss suggestion** closes the request.

Both participants must use an administrator sign-in, their own passkey
or a company OIDC/SAML sign-in. A temporary employee sign-in alone
cannot create or approve a named review. The author's original sign-in
must stay valid through publication. A revoked sign-in, changed appointment,
replaced source grant or changed company policy invalidates the request.
Restoring a previous team role does not revive it. Use a new suggestion
for a new reviewer, deadline or changed wording.

Upgrading to schema 165 preserves earlier suggestions and receipts, but
does not infer earlier team appointments. For a pending edit marked
**resubmit**, choose **Start a new suggestion**. Compare the current text
with the handbook, select the evidence and choose the reviewer again.
An owner leaving and returning cannot revive an old suggestion. A changed
company policy also requires a new suggestion. Outstanding term refreshes
are revoked on upgrade; review the current values before authorizing again.

OpenEmployee checks publication rights and handbook evidence again after
recording the change, before saving the transaction. If the worker's
source access expires during that step, the document stays at its previous
revision. A recurring refresh also leaves the prior handbook and remaining
count intact. For a one-time refresh, an otherwise valid local handbook
edit can still succeed without publishing the reference.

## One-time reference refresh

For a routine single-value field, an authorized administrator can explicitly
preapprove the exact replacement before the next handbook approval. For
example, one local **Reference** contains only "Cedar Street", and a separate
**Record** contains only "Oak Street". Both have the same section name,
"Dispatch desk". Names and values are limited to 128 bytes of letters,
numbers, spaces, periods, hyphens and underscores. The target must be a
single exact record. The source must be a single passage without a URL.
An entire procedure, a list, a rule, or an arbitrary model response cannot
be refreshed under this mechanism.

1. On the reference's **Suggest correction** screen, select the autonomous
   worker and open **Set up a term refresh**. Leave **Publication limit**
   at **Once**. Find the separate
   record, set the UTC expiration (at most seven days), and choose
   **Preview this value**. Copy the supporting citation ID for the handbook.
2. Review both values, the field name, worker and deadline, then choose
   **Authorize one term refresh**. No document changes at this point. There
   can be one outstanding rule per seat. Use **Review corrections** to
   inspect the status or revoke it before use.
3. A human seat owner reviews and approves the next handbook edit or
   accepts a study proposal. It must introduce a new **Term** with the exact
   section name as its heading and the exact source value as its guidance.
   The only handbook citation must be the selected independent record.
   Duplicate term headings are not accepted for a refresh.
4. Check **Review corrections** for **applied**, **skipped**, **revoked**,
   **expired** or **restored**. An applied refresh records the approving
   human and the authorizing publisher separately. A mismatch, an unrelated
   handbook edit, restore or clear, changed source, changed grant, expiry,
   or a new mandatory review requirement consumes the opportunity without
   publishing. The local handbook edit can still succeed. A different change
   requires a fresh authorization.

## Recurring reference refresh

Use this for a single field that alternates between two known values, such
as a dispatch desk that moves between Cedar Street and Oak Street. The
worker needs an empty handbook to start. Use a one-time refresh instead
when the handbook already contains other instructions or sources.

1. In **Set up a term refresh**, choose a limit of two to five publications
   **including the first one**. Select the source record and preview the
   change. Check both values, the field name, source and target revisions,
   count and expiry. Choose **Authorize up to ... changes**.
2. Under **Review corrections**, choose **Check next term change**. Review
   the specific change and choose **Approve term and publish**. This
   creates a dedicated handbook term and publishes the reference in one
   transaction. Only the authorizing owner in the original session can
   approve each change. A normal handbook edit ends a recurring rule.
3. To switch the value back, publish the next revision of the same source
   record with the other approved value. Return to **Review corrections**
   and check and approve that specific change. Each approval needs a
   fresh source citation. The handbook and reference cannot be updated
   from a skipped source revision, a third value or a competing change
   to the reference, even if that edit kept the same text.
4. If a confirmation is interrupted, refresh the suggestions and check
   the published count and reference revision. Reusing a comparison
   cannot publish twice. **Revoke term refresh** ends further changes
   and keeps previous receipts. A blocked rule may still show its
   remaining count until revoked or expired. A changed assignment,
   sign-in, company policy, source permission or seat policy requires
   fresh review. Maximum lifetime is seven days.

## Authenticated API

Use a normal human bearer token. All paths below are relative to
`/api/v1/knowledge/collections/{collection}/corrections`.

- `GET` lists eligible workers. `GET /{seat}` returns the current handbook
  options, recent items and term rule status. Add `?target=<citation>` to
  prepare a suggestion. Use `?before=<next_before>` for another page of
  up to 50 items. Only the current worker and collection scope are accepted.
- `POST /{seat}` creates a suggestion with a fresh UUID `id`, `target`
  citation UUID, `handbook_revision`, zero-based `entry` index from the
  options, `evidence` citation UUID, `before` and `after`. Repeat exactly
  the same request on an ambiguous response. Changed inputs need a new ID.
- For a collection owner, `can_assign_reviewer:true` in the target view
  enables `GET /{seat}/independent?query=<name>`. The optional name filter
  returns up to 25 eligible publishers with `id`, `name`, `selection` and
  `until`. If `more` is true, narrow the search. POST to the same path
  without the query string with `proposal` (the ordinary suggestion body),
  `reviewer` (the selected ID), its exact `selection` and an RFC 3339
  `expires_at` no later than `until` or seven days. A repeat must use the
  same session, ID, reviewer, deadline and proposal. A request ID cannot
  switch between ordinary and named review.
- `GET /{seat}/drafts/{id}` returns the verified comparison and its digest.
  `POST` to that path with `{"digest":"<review digest>","publish":true}`
  publishes; use `false` to dismiss. The server accepts no replacement
  document or substituted author in this decision. Use the digest from
  the deciding session's own comparison. The response's `review.change`
  includes `before`, `after` and the zero-based Unicode code point offset
  `start` within `review.previous`. The optional `independent` object names
  the author and reviewer and indicates `assigned_to_me`.
- `POST /{seat}/term-preview` takes a UUID `id`, `target`, `evidence`,
  RFC 3339 `expires_at` and optional `max_publications` (1 to 5; default 1).
  Submit the returned `rule` and `digest` as the
  only two fields of `POST /{seat}/term-rules` to authorize. Use
  `DELETE /{seat}/term-rules/{id}` to revoke. A preview has no authority.
- For a recurring rule, `GET /{seat}/term-rules/{id}` checks current access
  and returns one specific comparison. POST only its `digest` to the same
  path to approve the handbook term and publish the reference. Check the
  returned `handbook_revision`, `target_revision` and `continuing`. Refresh
  the desk for `term_rule.published` and `term_rule.max_publications`.
