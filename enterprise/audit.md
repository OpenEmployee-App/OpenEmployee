# Reviewing Enterprise audit events

Start in **Enterprise** in the Work Desk. To inspect a delivered event,
match its event ID and stream epoch against the administrator's audit
export. A stable delivery key lets the receiver deduplicate retries. It cannot
prove that an employee completed a task or that a provider applied a write.

Use [audit delivery](README.md#audit-delivery) for receiver configuration.
The receiver gets the event name, event identity, time and applicable
actor and task IDs. Inspect sensitive evidence in the authorized local
view instead of adding it to a delivery payload.

## License administration

`license.imported` means a term was stored. A future term may still be
pending. `license.import_duplicate` means the same file was already
present. Check **Refresh license** before repeating an interrupted import.
Invalid, expired, conflicting and busy imports are different events.
The stream does not include the license file, seat count or signing key.

## Named access reviews

An administrator opens a review or campaign. The named reviewer uses
their own session to decide one grant. Look for `access_review.kept`,
`access_review.limited` or `access_review.suspended`. An inspection or
opened campaign is not a vote. For a lost response, use the original
reviewer's receipt check with the exact decision and evidence. See
[access reviews](access-reviews.md) for restrictions and receiver tests.

## Renewal after a proof gap

An expired observation does not renew itself. When a configured provider
supplies current positive evidence after a gap, its audit actor identifies
the reporting source, not the person or workspace being checked. Confirm
the current policy, source and subject in the local provider ledger.

## Blocked inbox messages

An administrator can keep mail blocked or offer a masked inspection.
`quarantine.mail_read_offered` and `quarantine.mail_read` distinguish
the offer from the named employee's one-time read. Neither releases the
message. Withdrawal is a company event; look up the case locally.

## Blocked document excerpts

`quarantine.file_read_offered` names the administrator's action.
`quarantine.file_read` records the authorized inspection. The audit
receiver gets neither the document nor the excerpt. Keep a blocked
document in [quarantine](quarantine.md) until the appropriate review.
