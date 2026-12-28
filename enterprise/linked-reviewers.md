# Keep access reviews independent

When requesting a [direct role review](access-reviews.md), choose someone
other than the employee who holds the grant. A second local sign-in or a
new passkey invitation does not make the same person independent.
For a [group request review](access-reviews.md#review-a-groups-request-access),
the reviewer must be independent of **every** employee in the group.

For example, Casey's original account holds the hiring role. After an
OIDC client change, a second employee account has a different passkey but
the same provider subject under the new registration. Neither account can
decide whether Casey should keep the role.

## What an owner sees

- Selecting an appointment excludes the holder and their linked accounts.
  Adding a conflicting role to a campaign clears the current choice.
  Remove that role or choose another reviewer.
- Selecting a group and AI employee excludes the group's members and
  their linked accounts, including members on independent direct grants.
  Employees with the same display name have their local IDs next to
  their names. Check the selected ID before sending the request.
- In a [group campaign](access-reviews.md#schedule-group-request-reviews)
  each route has its own reviewer. The confirmation shortens duplicate
  names' IDs; expand **Grant details** to verify each complete assignment.
  An ineligible reviewer prevents scheduling the whole campaign. After
  scheduling, a new conflict blocks only the affected offers.
- If a link is added later, refresh the list. The affected appointment
  becomes stale and disappears from the reviewer's inbox and reminders.
  An open card cannot keep, limit or suspend the role. Start a new
  request for the current appointment with an independent employee.
- An unrelated item in an existing campaign remains actionable. A new
  campaign containing a conflict is rejected as a whole. If a conflict
  arises before the next repeat, that cycle and its successors stop with
  the reviewer-change reason. Earlier decisions remain in history.
- A new role revision, reappointment, new invitation or disabled
  intermediate account does not remove an existing link. If the binding
  looks wrong, choose a different reviewer and ask the identity
  administrator to check the provider registration and employee mappings.

## What establishes a link

The service uses administrator-configured employee bindings. Matching is
case sensitive. Links only remove reviewer choices; they do not merge
accounts, change a login method or grant access.

| Binding | Review conflict | Sign-in |
| --- | --- | --- |
| [OIDC](src/oidc.rs) | Exact issuer and immutable subject, even across different client registrations. A retired client can still establish a conflict. | Requires the active issuer, client and subject. |
| [SAML](README.md#saml-20-sign-in) | The same persistent NameID under the exact identity provider (IdP) and service provider (SP) entity IDs. This includes a reassignment between accounts. | Requires the current qualified mapping, signed assertion and eligible employee. Removing a mapping still revokes its SAML access. |

For example, the IdP registered an employee's old profile with the
company's SAML application. An administrator removes that mapping and
later binds the same qualified identifier to a new employee profile.
The old account cannot review the new profile's appointment even if it
has since enrolled a local passkey. The SAML login itself cannot act as a
passkey for a decision.

A link can pass through another local profile, even a disabled one. An
OIDC mapping and a SAML mapping can connect only through an actual shared
local account. Identical text in different protocols, IdPs or SPs does
not connect accounts.

Names, email attributes, inferred relationships and invitation text do
not establish a link. The SAML profile rejects transient and email-format
identifiers and SP-provided aliases. Review matching also excludes SAML
values containing an at sign, whitespace or control characters. Supply
only the provider's immutable, opaque persistent identifier when binding
an employee. A mutable username entered as a persistent ID cannot be
identified reliably from its spelling.

Providers may issue different pairwise identifiers per application.
Without a connecting binding, the service cannot establish that those
profiles, independent local logins or SCIM records represent one person.
The owner still needs to choose an independent employee.

## Reassignment and upgrades

Only one local account can hold an active qualified SAML mapping. For
review independence, the [binding installer](src/saml/bindings.sql) keeps
the local employee ID and a SHA-256 fingerprint of the company ID, IdP,
SP and persistent NameID in a versioned encoding. The review table stores
neither the plain NameID nor assertion contents. Treat the fingerprint
as restricted identity data. It survives unbinding and configuration
changes so removing an old login cannot make someone independent.

The SAML and access review installers use the same schema. The first one
to upgrade the installation records existing qualified bindings. It
cannot reconstruct a mapping deleted before the upgrade. Check earlier
reassignments against the directory and choose a different reviewer
where the history is incomplete. Upgrade all API and scheduler replicas
before relying on the restriction.

## API and verification

The administrator inventory at `GET /api/v1/enterprise/access-reviews`
includes `excluded_reviewers` per grant, containing the additional local
IDs of active, enrolled reviewer candidates to omit. Exclude the grant's
own `subject_id` as well. The review API does not supply provider subjects
or registration settings. The server checks again when a request opens,
a repeat starts and a decision is made. A conflicting link discovered on
submission returns 409.

For each `group_grants` item, `excluded_reviewers` already includes
enrolled members and linked candidates. Reapply that exclusion on later
reviewer pages. The assigned reviewer receives the member count and route
details, not the roster or the list of excluded people. A later conflicting
binding removes the offer and prevents either a keep or removal decision.

Run the [database and loopback API tests](src/api/access_reviews/tests/campaigns/repeats/linked.rs)
with JDK 17 or newer, disposable PostgreSQL and `DATABASE_URL` as described in the
[verification guide](access-reviews.md#local-verification):

```sh
cargo test --offline --locked --manifest-path enterprise/Cargo.toml -- \
  --include-ignored api::access_reviews::tests::campaigns::repeats::linked:: saml::tests::
```

The standard access review browser exercise also uses the local OIDC
CLI to change registration and checks both reviewer pickers. It needs
no live directory. The [SAML cases](src/api/access_reviews/tests/campaigns/repeats/linked/saml.rs)
exercise binding reassignment and installation order separately.
