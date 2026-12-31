# Governing passages

A Community collection owner can resolve a conflict between two passages
in a local published collection. For example, a print workshop might keep
both a new drying procedure and a superseded set of instructions. Someone
searching the old wording can still find the current procedure.

1. In **Knowledge**, search a collection you own. Use **Compare passages**
   on either record. Search again in the same view and choose a second
   passage from the same collection.
2. Check the exact text, source revision and location of both. Use **Swap
   order** if necessary, then **Confirm source order**. The first passage
   governs. Nothing changes until confirmation.
3. Readers can use **View source decision** to inspect the pair. Selecting
   the collection and opening **Source decisions** displays the owner's
   history. Use **Review decision** and **Withdraw decision** to end an
   active choice. To replace a choice, withdraw it and confirm a new pair.

## Limits and changes

The decision applies only to these exact passages. It is suitable when one
statement supersedes the other throughout the collection. Do not pair
statements that apply to different locations, times or contracts. A passage
can belong to only one active pair. A publisher, an administrator without
ownership, a credential used for ingestion, and a worker cannot confirm a
decision. Synchronized and live sources remain under upstream control.

Search puts the governing passage first within the pair, including after
hybrid reranking. A short result list gives independent matches space
before adding the pair's other side. For example, if a new south pier
procedure replaces an older one, a two-result search can show the new
south rule and a separate north rule. Open the pair to compare versions.
An exact external ID keeps the named item's ranked sections in place.
The reader uses the same PostgreSQL case comparison for IDs throughout
keyword search, hybrid candidate selection and final ordering. This does
not make similar spellings or missing accents into aliases.
For example, a correction at the end of a manual does not replace a
different section in a two-result ID lookup. Choose **View source decision**
to see the correction, even at a one-result limit.
Opening a comparison checks both passages under the reader's current
permissions. A title, a date or a claim of approval in the document text
cannot establish precedence.

When a source answers a related question but omits the requested fact,
the answer model and optional quote reviewer are instructed to withhold
the claim. For example, a scheduled inspection date cannot establish
when the inspection actually took place. An explicit negative statement
can support a negative answer; silence cannot. A model review can still
miss a qualification. Check the cited text before relying on it.

For a question such as **What is the shipment requirement in VTR-804?**,
search also checks for a document named `VTR-804`. It can find the source
even if only a separate note mentions the ID. The matching section or its
owner-reviewed amendment comes first. An ID on its own still opens the
original. This shortcut applies to one distinct ID with letters, numbers
and a hyphen or underscore, or a full UUID. Spaces or quotation marks can
separate the ID from a question, as in **「VTR-804」の出荷条件は？**.
To ask about one section, quote its exact heading: **Does VTR-804 require
this step for “Shipment”?** That section takes priority over another
section quoting the same wording. When two headings are quoted, search
uses the normal text ranking within the manual.
With no exact heading, search first counts distinct matching terms in
each section of the named manual. A single heading word cannot outweigh
several different terms in another section. Weighted relevance breaks ties.
If the ID matches multiple visible documents, narrow the collection or
check the matching sources.

You can also quote a procedure title, optionally followed by a quoted
section. For example, **In "Freight schedule", what gate does "Overnight"
require?** finds that section or its current owner-reviewed amendment,
even if another notice repeats the entire question. A source ID takes
priority. A missing section or an incomplete quotation leaves the usual
ranking in place.

If two manuals share a title, quote both the title and the section. For
example, **Where does “Uniform exchange” send “Repairs”?** can find the
owner's choice between the two repair instructions. Both passages must
still be readable, and the decision must cover exactly those two matches.
It does not apply to “Returns”. A third manual with the same title or
another matching passage makes the choice ambiguous again. Search again
if either passage changes or the owner withdraws the decision.

If a message and a procedure share a name, put the source type just before
the quoted title: **Under the procedure “Gallery loans”, where do “Returns”
go?** Search can then distinguish the procedure from the message, including
when the message repeats the question. If several procedures still match
and no decision resolves the ambiguity, narrow the collection or use the
source ID. A label in the message itself has no effect.

For synchronized Jira Cloud, Jira Data Center, Linear and YouTrack issues,
the issue key (for example, `OPS-105`) also identifies the provider's
record. The connector keeps the permanent item ID for access checks and
tracks the current key as the citation location. A key in someone else's
summary is only a text match. A reader still needs upstream access to
the issue. Matching a key never grants an issue approval or makes it a
governing procedure. After an upgrade, the next sync records this location
as a new revision; recheck older evidence before relying on it.

An amendment to one section does not mark the rest of that manual
superseded. For example, a bulletin may replace the first two sections of
a returns manual. A search by topic can show both bulletin rules alongside
the manual's unchanged rules for school and outreach loans. An exact
lookup of the manual's ID still shows its own sections first.

A future or expired rule is outside the current search window.
If several notices point to sections of one handbook, the search results
show up to two passages from that handbook. A separate procedure can then
appear alongside them. This limit applies to the list, not to the evidence
behind the decisions. Look up the original notice by ID to inspect a
specific pair. A short list cannot establish that no other rules apply.
If two current instructions disagree and neither has been assigned
precedence, keep both available for review. Ask the responsible owner to
resolve the conflict before acting. Rank alone cannot settle it.

The disagreement notice in Knowledge means a proposed answer quoted only
one side of a specific difference. For example, two versions of the same
routing procedure might say `Deliver to: Maple` and `Deliver to: Cedar`.
Check each source and confirm the correct destination with the collection
owner. Neither appears as an answer or as a suggested assignment. An answer
that quotes both instructions for comparison can still be shown.

This check uses only procedures supplied to that answer. It requires two
different documents in the same collection with the same title, location,
effective dates and surrounding text. A quote must uniquely cover the
whole value of the differing labeled line. The check skips split records
and superseded passages. An owner decision settles only its exact pair;
a third current procedure can still disagree. The comparison is literal
and cannot resolve differences in general prose.

For this hold, the answer API returns `conflicting_citations` (the cited
procedure and the other current procedure), `insufficient: true`, empty
`claims` and `support_checked: false`. It skips the optional second model
call. Checking either source reopens the entire evidence set. If a source
changes or access ends, search again.

In a [research brief](research-briefs.md), a labeled value disputed by
another intact procedure in the same scope stays unresolved, even if
the worker cites only one of them. The reviewer can examine both inputs.
A third procedure can still disagree with the governing member of a pair.
This check requires matching titles, locations, effective dates and
surrounding text. It does not interpret general prose or treat a
procedure as proof that an event took place.

The comparison also handles flat forms with the same unique fields
in a different order. For example, a
departure time can be disputed even if the depot moves from the first row
to the last. A different depot or a different period is separate context.
The check neither chooses a winner nor interprets a missing field as a
contradiction.

When you ask about a specific field such as **Gate**, two copies of the
same procedure can fill a short results list. If an independent procedure
in the same scope differs only in that field, search can put it in the
second copy's slot. Both versions remain available; the order does not
settle the disagreement. The comparison uses the same bounded lookahead
as draft editions. A different campus, a different period, or a search
for a specific gate or source does not justify that swap.

When a ranked list contains two different answers to the requested field
without a duplicate or draft taking a slot, search can also show the
conflicting answer beside the first result. It keeps the first result
in place and never moves the alternative ahead of an owner decision.
Review both sources before acting.

If a rule expires or an owner resolves a disagreement while you are
choosing sources, search again and review the current set. OpenEmployee
will not silently drop one side of an earlier comparison.

Employee answers and worker research can use both passages with their
paired labels. The model still has to interpret the evidence. The choice
does not verify any generated claim or grant operating authority. If the
required pair does not fit the worker's evidence window, narrow the brief.

Employee answers and private assistant replies must quote the supplied
excerpt exactly. A fragment of another word, identifier or quantity can
change the meaning. For example, an answer cannot cite "eligible" from
"ineligible" or omit the minus sign from "-12%". Keep identifiers, dates,
times and grouped amounts intact. For example, cite "18 750,25" in full,
including the exact space in the source. Keep an accounting debit such
as `-$85` or a field containing `( $ 85 )` intact too. Quoting
just `$85` or `85` could reverse the sign. A later complete occurrence
in that excerpt is valid. A match in a different passage cannot repair
the citation. A malformed quotation is a failed
answer, not a finding that the requested information is absent. It does
not start a second review call. A valid quotation still needs to support
the actual claim.

Keep a record key such as `INV-459` in the quotation for the **same**
claim. For example, "INV-459 was paid" can cite "INV-459 settled".
A quote about `INV-495` is not a match, even if another claim cites
`INV-459` correctly. Use separate claims when comparing records.
When a comparison names several records of the same kind, each quoted row
must contain one of those named IDs; a claim from a third row is withheld.
Comparisons with an incomplete key set or a non-uniform register remain
ambiguous and require review.
This check runs before optional quote review. A mismatched key is an
invalid draft and does not count as a decision that evidence is missing.
The private assistant checks its answer against the quotes in that reply.

The automatic key check covers standalone references that start with
an uppercase ASCII letter, have a prefix of at least two uppercase letters
or digits, then a hyphen and a number. It keeps suffixes and leading
zeroes (for example, `TX-0145.3`). Han, kana or Hangul text immediately
beside a key does not change its spelling. This check does not infer that a different
spelling means the same record, decide what a key refers to or check
every identifier convention. Confirm the meaning in the cited record.

For a regular record such as a monthly clearance register, a quote from
another period can also be withheld. **Status in 2023?** should not use
the value from the 2022 row. A bare four-digit number counts as a year
only with an explicit year column. Dates, months and quarters may have a
matching column heading or no header. The check needs a unique quote,
matching row structure and one differing value. It does not infer a
period from an order number, a comparison or a redacted row.

If an employee answer quotes a superseded passage without a separate
claim quoting its governing partner, the entire draft is withheld. Use
**Check source** to inspect the current passage. A comparison can cite
both, labeled **Governing source** and **Superseded source**. These labels
come from the owner's decision. They do not verify the model's interpretation.
If paired procedures differ on one labeled line, quoting that older value
requires quoting the current value too. For example, an unchanged hall name
does not explain why the destination changed. A quote about the old hall
alone does not invalidate the current destination.
This check runs even with quote review off. A withheld draft skips quote
review, so no second model call is charged.

In the answer API a withheld draft returns `insufficient: true`, empty
`claims`, `support_checked: false` and a `governing_citation` to reopen.
A claim from a decided pair has a server-assigned `source_status`.

The same citation rule applies to a private assistant answer and a
worker's read-only research finding. A draft that omits the governing
partner is rejected before it can be saved. Reviewers can open each
source in a research brief to see the owner's current label.

Revising or removing either document, its effective period ending, or
disabling the owner ends the choice. Reissue it after reviewing new text.
Confirming or withdrawing a decision advances the collection's evidence
generation. An effective date can end a decision even without a database
write. Earlier answers, calculations and affected work can require fresh review.
A superseded passage is not deleted, and withdrawal never reverses a
business action.

For example, if an invoice refers to a disputed remittance, the worker
also receives the record the owner chose to govern it. Both records stay
attached to the proposed update. The work page and chat recheck both the
reviewer's access and the worker's source versions before saving approval.
If only the reviewer's access expired, another authorized reviewer can
still approve the same action. If the worker lost access or the owner
withdrew the decision, review the sources and start a new request with
current evidence. Approval does not override a later loss of access at dispatch.

## Finding a procedure when a draft also matches

An ordinary search for "Ferry boarding" can put a procedure ahead of its
proposed edit even if the edit repeats the search phrase more often. This
applies within the same collection, source binding, title, section and
effective period when one copy labels itself as provisional or retired.
Examples include **[Draft] Ferry boarding**, **Ferry boarding — superseded**
and a first line of **Status: Withdrawn. See the new notice.** A reference
to a draft in ordinary prose is not a label.
Search also recognizes explicit opening notices such as **This procedure
is no longer in force.**, **Este procedimiento ya no está en vigor.** and
**本规程已失效。** These are specific self-descriptions in the ten supported
languages, not a translation or a general interpretation of the document.
A comment about another procedure, a quotation or a conditional restriction
does not count.

In a search for **Pilot exchange P47**, a passage about launch P47 can
move ahead of one about P470 in the same procedure section. Both must
already be visible candidates with the same title, source scope and
effective dates. Naming more than one code, asking for an earlier version,
or specifying details unique to the first match preserves the usual order.
The match changes relevance only. It never records a source decision.

On a form, an explicit **Document status: Draft** or **Publication status:
Withdrawn** can appear after other fields. A search naming the changed
field can favor the other edition when every remaining field matches.
For example, a search for the crate in a gallery transport form can prefer
the non-draft instructions for the same site. A different site, two
conflicting status fields, or **Order status: Draft** does not trigger
that preference. Calling a document approved gives it no priority.

Unrelated matches keep their positions. For example, if a bicycle rule
appears between a draft and the procedure for foot passengers, the two
foot-passenger results can trade places without moving the bicycle rule.
A short keyword search with a provisional result can check up to 24 more
authorized candidates before applying the requested limit.

Search keeps the two citations separate. An explicit owner decision still
controls the pair. Searching by ID, asking for a draft or previous version,
or matching a detail found only in the draft preserves the original match.
The absence of a label is not evidence of approval. Confirm the source
order before relying on incompatible instructions.

## API

Use the authenticated employee API under
`/api/v1/knowledge/collections/{collection}/precedence`. Get the current
`generation`, `citation_id`, integer `revision` and content `digest` from
each current search hit. Submit a new decision UUID with `POST`:

```json
{
  "id": "d23e7a70-fdef-4702-91b4-d4e5160617c9",
  "generation": 3,
  "governing": {
    "citation_id": "5ae40203-8085-456c-9b03-92dd451aec47",
    "revision": 2,
    "digest": "replace with the exact governing document digest"
  },
  "alternative": {
    "citation_id": "d59002a5-3140-4efb-9b88-074c8eaba159",
    "revision": 1,
    "digest": "replace with the exact alternative document digest"
  }
}
```

A successful response contains the decision `id` and collection
`generation`. Retrying the same active pair with the same ID is safe.
`GET` lists up to 25 decisions, newest first. Pass `?before={last_id}`
for the next page. `DELETE /{decision_id}?revision={generation}` withdraws
the exact active decision under the current collection generation.

Search and citation responses contain optional `precedence` metadata:
`decision_id`, `status` (`governing` or `superseded`), the `peer` citation,
`confirmed_at` and optional `valid_until`. Reopen both citations before use;
an earlier result is not a permanent grant.
