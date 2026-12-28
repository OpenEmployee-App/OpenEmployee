# People and relationships

In **Knowledge**, search a published collection you can edit. Select
**Describe a record** on the passage that supports it. Choose the type,
a stable identifier within that type and collection, and a display name.
Use **Add alias** for an abbreviation, historical name, translation or
alternative spelling. A translation needs its language code, for example
`ja`. Publish only what readers of this particular source may see.

Open **Knowledge > Tools > People & relationships** and use an exact name,
identifier or alias. Matching ignores case and repeated whitespace. Each
result explains the match. For example, searching for Sofia Ramos can find
both a current Sofia Ramos and a Sofia Chen whose former name was Sofia
Ramos. Compare the identifiers and sources, then use **Check source** to
read the evidence. **All aliases** shows other names and the recorded
language of a translation. Only published aliases are searched.

The warning about multiple matches includes other pages, but only records
you can read within the selected collection and record type. Even a single
result does not prove that two people or companies are the same. No match
automatically merges records or grants permission. Opening a record shows
all the relationships you can inspect, including connections to other
readable collections.

Select **Add relationship** and look up the other record by name, alias
or identifier. This picker searches all readable collections. Use **Type
of record** to narrow the matches. Use **Next** and **Previous** above
the matches to compare pages. Each page checks your access again.
Compare the match reason, identifier, verification status and collection.
Use **Check source**, then **Choose record**. If you picked a namesake,
**Change related record** discards the unsaved choice and evidence.

Choose a collection in which you can publish the relationship. Look up
the evidence supporting the link, select the passage and describe the
direction, for example "reports to". Links can span collections. To see one, a reader must
have current access to both endpoint records and the link's supporting
passage. When searching by keyword or as a worker, all three must also be
inside the query or duty scope. Search returns source passages, not a
permission or a business decision.

Keyword search follows a relationship only when the exact name, alias or
identifier matches one readable record in scope. If multiple records
match, you can still find their cited passages and ordinary text matches.
Search again with a unique identifier or open **View relationships** on
the intended record. A worker's search follows the same rule within its
allowed collections. Withdrawing one link removes its recommendation
unless another current, readable link independently supports it.

In a published collection, a hybrid search for the exact name, identifier
or translation of a verified **Document** keeps its cited passage or
owner-selected replacement ahead of a passing mention. A matching source
ID still takes priority. If another visible record shares the name or a
different document has that title, normal ranking applies. A document name
helps find a passage; it does not resolve conflicting instructions.

For a company glossary, describe the supporting passage as a **Term**
and have the collection owner verify it. Add translations and abbreviations
to the same record. For example, a question containing "plazo de cierre"
can find the English closing-window procedure even if the passage uses
only the English wording.

Keyword search recognizes a complete glossary name, key or alias of
two or more characters and up to five space-separated words inside
a longer question. It ignores case, repeated spaces and surrounding
quotation marks or sentence punctuation. A mention finds only the
term's cited passage. It does not follow relationships or translate
the rest of the question. Exact record lookups take precedence. A
worker also needs the glossary collection in its current duty scope.

Publishers can record inferences. Only the collection owner can verify
a claim, and a verified relationship requires two verified endpoints. An
owner can review and edit a claim or retire it. Changing an endpoint hides
the old relationship; check both new revisions and the linking evidence
before submitting the new relationship. Removing or replacing evidence,
or losing source access, removes dependent results without waiting for
a new index. Restoring access does not revive a superseded revision.
Retired identifiers are reserved. A record is not a directory membership
or a grant. None of these actions modifies upstream access.

## Review changed relationships

In **People & relationships**, choose **Review relationships**. The list
covers the relationship evidence collections you own. Selecting a collection
first narrows the list to decisions recorded there. **Record changed** means
the old relationship is hidden because one or both records changed.
**Inferred** means a publisher has suggested a link that is not verified.

Select **Review** and compare the current **From** and **To** identifiers,
even when the names match. Use **Check source** on each record and on the
relationship. For example, when a person moves teams, check the latest
roster and the assignment notice. Choose **Verify relationship** only if
the same two records still belong together. Both records must be verified.
For a different team, retire the old relationship and add the correct one.
Retiring a relationship keeps both records.

All three sources must still be readable. The list never displays names
from an older publication. If an endpoint was republished, reconnect
that record first. If the relationship evidence was replaced, create the
new relationship from current evidence. A concurrent edit or lost access
stops the decision and refreshes the list.
If the page changes before it opens, choose **Reload relationships**.
The desk discards the earlier names and checks the current page again.

## When a customer changes its name or merges

For a rename, keep the customer's identifier. Enter the current display
name and add a **Historical** alias only if the cited text supports it.
For a merger, keep the two identifiers separate. Record a **merged into**
relationship from the earlier company to its successor, citing the
decision. If the merger is reversed, retire that relationship. Neither
operation combines accounts, transfers work or copies access.

Publishing a new version of a document hides records based on its old
passages. The collection owner can reconnect a verified record:

1. Search for the current document, then select **More actions > Describe a
   record** on the passage supporting the customer.
2. Choose the original type and enter the exact stable identifier, including
   its case. Open **Has this document changed? > Check earlier record**.
3. Enter the supported name and aliases. Verify the current source and
   choose **Update verified record**. **Cancel update** leaves the earlier
   record hidden and lets you check another identifier.
4. Look up the identifier and former name in **People & relationships**.
   Check the current evidence. Review each relationship separately.

This lookup only applies to a newer publication of the same document in
the same collection. It does not search by name, restore retired records
or return text from a superseded version. If the source changes again,
start from its newest passage. A verified relationship needs fresh
approval against the new endpoint revisions.

## Authenticated API

Use the normal employee session under `/api/v1/knowledge`. Responses are
private and not cacheable. Request definitions are in
`schemas/organization-v1.json`.

- `POST /organization/resolve`: send `{"query":"Orchard","kind":"project"}`.
  Optional `collection_id` limits results. Each row includes `matched_by.field`
  (`identifier`, `name` or `alias`). For an alias, `matched_by.alias` carries
  its spelling, kind and optional language. The record's `verified` status
  remains independent of how it matched. `ambiguous` reports whether there
  is another readable match for the same search, before pagination.
  When the last row includes `next_before`, pass that value as `before`
  with the same search to read up to 50 more records. Each page checks
  the reader's current permissions.
- `GET /organization/entities/{id}`: returns the entity and up to 50
  relationships with their direction, evidence and opposite record.
  Continue with `?before={last_relationship_id}`.
- `GET /organization/reviews`: returns a `ReviewPage` of up to 25 inferred
  or outdated relationships owned by the signed-in human. Pass optional
  `collection_id` to select the evidence collection. Pass `next_before` as
  `before` for the next page. Each page rechecks all sources. Before
  displaying a delayed response or reopening a row, send `HEAD` on the
  same URL with the page's `ETag` as `If-Match`. Use the response only
  on 204. Discard it on 412 or any failed check.
- `POST /collections/{collection}/organization/relations/{id}/review`:
  send `RelationDecision` with `action` (`verify` or `retire`),
  `expected_revision`, `from_revision` and `to_revision` from the review.
  Verification binds the same relationship to those exact revisions.
  This route cannot substitute a different record, kind or citation.
- `POST /collections/{collection}/organization/replacement`: the collection
  owner sends `EntityReplacement` with `kind`, `external_key` and a current
  `citation_id`. The response is a `ReplacementTarget` containing just
  `id` and `revision`. This lookup writes nothing. Use these as `id` and
  `expected_revision` in a separately reviewed entity update.
- `PUT /collections/{collection}/organization/entities`: send an
  `EntityInput` with a new UUID, expected revision zero and a citation
  in this collection. Use the current revision for edits. The stable
  identifier, kind and collection are immutable.
- `PUT /collections/{collection}/organization/relations`: send a
  `RelationInput` with both endpoint IDs and current revisions,
  the relationship's own citation and its expected revision. To revalidate
  a hidden link, retain its ID and endpoint IDs; resubmit with current
  endpoint revisions and current evidence.
- `DELETE /collections/{collection}/organization/{entity|relation}/{id}?revision={revision}`:
  the owner can retire a claim; an author can retire their own inference.
  A stale edit fails rather than overwriting a concurrent revision.

A publisher ingestion key is not an employee session. It cannot attest
records. The current curation flow uses explicitly published evidence;
live-only source results cannot be made persistent by linking them here.
