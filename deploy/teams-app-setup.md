# Set up the OpenEmployee app for Microsoft Teams

Use the Work Desk or the Community CLI to prepare a personal app. You can
[register the bot application](#register-a-new-entra-application) with
Microsoft Graph or start with an existing single-tenant Entra application.
The package and Azure template commands work offline. The optional publish
command submits a new app to **one organization's catalog** through global
Microsoft Graph. It cannot grant consent or update an existing catalog entry.
After approval, [install for one employee](#install-for-one-employee) in a
separate operation. Neither step authorizes work.

## Register a new Entra application

Skip this step if the bot already has a Microsoft application (client)
ID. The optional CLI creates **one application object** in the selected
company directory. It requests the single-tenant audience `AzureADMyOrg`
and no API permissions. It does not issue credentials, create a service
principal, configure Azure resources or install the app.

Use global Microsoft Graph with a delegated work or school token for
the named current member. The CLI checks the [organization](https://learn.microsoft.com/en-us/graph/api/organization-list?view=graph-rest-1.0)
and [signed-in member](https://learn.microsoft.com/en-us/graph/api/user-get?view=graph-rest-1.0)
(`User.Read`, including visible `userType` and `accountEnabled`) and
[reads application registrations](https://learn.microsoft.com/en-us/graph/api/application-list?view=graph-rest-1.0)
(`Application.Read.All`). Confirm that the tenant permits these reads.
Only creation also needs [permission to register applications](https://learn.microsoft.com/en-us/graph/api/application-post-applications?view=graph-rest-1.0)
(`AppRegistration.Create` where available) and the corresponding directory
rights. These operator permissions are not assigned to the bot. If policy
blocks the required reads, register the bot with the tenant administrator.

Choose a fresh stable Teams manifest UUID and a distinct registration name.
Keep one durable private journal directory (absolute path, mode 0700)
across operators and retries. Use a separate private token file (mode
0600 or 0400). Replace the three example IDs:

```sh
openemployee chat-setup teams register-bot \
  --tenant-id 11111111-1111-4111-a111-111111111111 \
  --operator-id 33333333-3333-4333-a333-333333333333 \
  --app-id 22222222-2222-4222-a222-222222222222 \
  --display-name 'Operations Desk' --journal-dir /private/teams \
  --token-file /private/graph
```

1. The first run makes only GET requests. Check `review_required`, the
   directory, operator, manifest ID and exact request. The description
   identifies the Teams package. An unrelated existing registration
   cannot be adopted through this command.
2. With the same operator, repeat with `--confirm-create-sha256` and the
   reviewed `create_sha256`. The command rechecks the directory, writes
   an attempt record, then makes one POST. It never updates existing apps.
3. For `created_verified`, use the returned **`bot_id`** as the bot app ID.
   Keep **`app_id`** for the Teams package. **`object_id`** identifies
   the directory record. Check [the Azure Bot identity requirements](https://learn.microsoft.com/en-us/azure/bot-service/provision-and-publish-a-bot?view=azure-bot-service-4.0)
   separately before provisioning.

If the response is lost, retain the journal and repeat **without**
confirmation. Graph's [description index](https://learn.microsoft.com/en-us/graph/aad-advanced-queries)
can lag. Both the name and description must resolve to the same unique
object, and [a direct read](https://learn.microsoft.com/en-us/graph/api/application-get?view=graph-rest-1.0)
must confirm the expected identity, audience and initial settings.
`observed_after_unconfirmed_post` and `observed_existing` establish
observed state only. Verify ownership in Entra before using an identity
without an acknowledged receipt. A conflicting or absent record blocks
another POST. A later change such as adding credentials can also stop
this initial-state check. Do not switch journals or generate a new ID
to retry. Graph does not enforce unique display names or descriptions;
coordinate other registration tools outside this directory.

## Connect a bot and download its ZIP

As a company administrator, open **Administration > Chat apps** over HTTPS.
Choose **Set up apps** if shown, then open **Microsoft Teams**.
Start with an existing single-tenant Entra app. Keep
the directory (tenant) ID and application (client) ID handy. If the Teams
connection already exists, skip directly to **Personal Teams app**.

1. Under **Add a Teams connection**, give the receiver a name and choose
   the OpenEmployee team allowed to use it. Paste the tenant ID and use
   the Entra client ID for **Bot app ID**.
2. Verify the exact Bot Framework `serviceUrl` with the bot administrator.
   This guided flow accepts a commercial cloud regional URL such as
   `https://smba.trafficmanager.net/amer/`. Match the actual incoming
   activity, including capitalization and trailing slash. Do not guess a
   region or use the [global proactive messaging URL](https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/send-proactive-messages)
   as a substitute. The public messaging endpoint on your own site is a
   different URL.
3. Choose **Review Teams connection**. Check the IDs, team, service URL
   and Microsoft signing keys. **Save Teams connection** registers the
   local receiver only. It has no Graph credential, worker grants,
   requester links or private result delivery. For a connection that also
   needs a Graph sender, start with the [Teams preset](connectors.md#teams-intake)
   and its [separate delivery authorization](connectors.md#teams-requester-results).
4. Under **Personal Teams app**, confirm the selected tenant and connection.
   Enter the public API origin, version and publisher details. Use **Generate
   app ID** for a new app. Keep this manifest ID for future versions.
5. Select **Prepare Teams package**. Inspect the bot, endpoint, checksum
   and full manifest before choosing **Download Teams ZIP**. Changing an
   input clears the review. The same inputs produce the same bytes as the
   CLI. Use your downloaded filename in place of `company.zip` below.

Use the [Azure Bot instructions](#prepare-the-azure-bot-and-teams-channel)
to enable messaging, then submit and install the app. Registration and ZIP
generation make no calls to Microsoft. An existing active tenant and bot
pair cannot be claimed by a second guided setup. **Local receiver saved**
confirms only the local record. A package, catalog publication, tenant
consent and personal installation are separate steps.

If the reply to **Save Teams connection** is lost, keep the original
review open. Choose **Check Teams connection** to read back that receiver
without submitting another registration. The Work Desk compares the
connection ID and all reviewed settings, including the bot, tenant, team,
regional service URL and signing keys. A match opens package preparation.
If the settings differ, ask a company administrator to check the receiver.
If no active receiver is found, check with the administrator first, then
choose **Review original settings**. Keeping those settings unchanged
preserves the original ID. Saving again requires explicit confirmation.

If the app is already installed, choose the saved **Teams connection**
and **Link a personal Teams chat**. This selects the same receiver in
[Connect a conversation](chat-apps.md#connect-a-conversation). Confirm
catalog approval and personal installation with the Teams admin first;
the shortcut cannot check Microsoft. Link the employee's Entra object
ID and bot conversation ID only after the worker owner allows requests.
Private results require a separate Graph sender and chat binding. Card
approvals are a separate administrator decision.

For API clients, the administrator base is `/api/v1/chat-setup/teams`.
POST a new `id`, `label`, optional `team_id`, `tenant_id`, `bot_id` and
`service_url` to `/preview`. Review the response, then POST `plan` from
`review.plan` and the returned `digest` to the base. After an interruption,
GET `/{id}` using the original plan ID. Compare **both** `connection` and
`digest` with that review. This read checks only active, intake-only
receivers and cannot confirm Microsoft-side state. A 404 can also mean
the connection was disabled or changed; do not assume the save failed.
An identical retry returns the same `connection` UUID. POST that UUID as `connection` to
`/package` with `origin`, `app_id`, `app_version`, `developer_name`,
`website_url`, `privacy_url` and `terms_url`. Decode the standard base64
`zip_base64` and compare its SHA-256 with `sha256`. Verify the returned
`manifest`, `tenant_id`, `bot_id` and `messaging_endpoint` before use.

## Prepare the personal bot

1. Use the new or existing single-tenant Microsoft Entra registration for
   the bot. Record its Microsoft app (client) ID and tenant ID. You can
   [register the Azure Bot manually](https://learn.microsoft.com/en-us/azure/bot-service/bot-service-quickstart-registration?view=azure-bot-service-4.0)
   or use the [Azure template](#prepare-the-azure-bot-and-teams-channel)
   after reviewing the package. Choose a stable UUID for the
   Teams app manifest. The manifest ID identifies the package; the bot ID
   identifies the principal that handles messages.
2. Register the Teams connection in OpenEmployee. Record its connection
   UUID. Use the publicly reachable HTTPS origin serving the OpenEmployee
   API, without a path. The publisher must supply real contact and legal
   pages. Use HTTPS domains without credentials, query strings or fragments.
3. In a private directory, replace the examples and build the ZIP:

```sh
openemployee chat-setup teams package \
  --origin https://desk.example.org \
  --connection 11111111-1111-4111-a111-111111111111 \
  --app-id 22222222-2222-4222-a222-222222222222 \
  --bot-id 33333333-3333-4333-a333-333333333333 \
  --developer-name 'Example Operations' \
  --website-url https://example.org \
  --privacy-url https://example.org/privacy \
  --terms-url https://example.org/terms \
  --app-version 1.0.0 --output company.zip
```

For manual setup, enable the Microsoft Teams channel and set **Messaging
endpoint** on the Azure Bot's configuration to the returned
`messaging_endpoint`. For these inputs it is
`https://desk.example.org/api/v1/ingress/teams/11111111-1111-4111-a111-111111111111`.
The endpoint is registered with Azure separately; it is not a manifest field.
The regional Bot Framework `service_url` used for validating activities is
a different URL. Do not substitute the messaging endpoint for it.

Inspect the package before installing it manually or allowing an upload:

```sh
unzip -l company.zip
unzip -p company.zip manifest.json
sha256sum company.zip
```

The [package](https://learn.microsoft.com/en-us/microsoftteams/platform/concepts/build-and-test/apps-package)
has exactly three root files: the [v1.31 manifest](https://developer.microsoft.com/json-schemas/teams/v1.31/MicrosoftTeams.schema.json)
and two [icons](https://learn.microsoft.com/en-us/microsoftteams/platform/concepts/design/design-teams-app-icon-store-appbar),
`color.png` (192 by 192) and `outline.png` (32 by 32, transparent background).
Both the personal bot and its message extension must use the registered
bot ID. The CLI enables no channel or group bot scope and requests no file
support. The four [action commands](https://learn.microsoft.com/en-us/microsoftteams/platform/messaging-extensions/how-to/action-commands/define-action-command)
use the compose surface and `fetchTask`:

| Command | Required OpenEmployee configuration |
| --- | --- |
| `openemployee_connection` | Use **Show connection IDs** from the personal bot conversation to find your Entra object ID and conversation ID. No account link yet required. |
| `openemployee_inbox` | [Private collaboration cards](connectors.md#private-collaboration-cards), with approvals disabled unless separately authorized. |
| `openemployee_rounds` | Cards, a matching routed conversation and [round review rights](team-rounds.md#ask-from-slack-or-teams). |
| `openemployee_verify` | A mapped employee. Enter the short-lived code only in that employee's OpenEmployee work desk. |

## Prepare the Azure Bot and Teams channel

This optional path creates **a file only**. Use it for a new global
[Azure Bot](https://learn.microsoft.com/en-us/azure/templates/microsoft.botservice/2022-09-15/botservices)
and its [Teams channel](https://learn.microsoft.com/en-us/azure/templates/microsoft.botservice/2022-09-15/botservices/channels)
in an existing resource group. It uses the stable 2022-09-15 API. The bot
ID must match the app registration in the reviewed ZIP. Use the same
OpenEmployee origin and connection as the package command: those two values
are intentionally outside the ZIP. Compare both printed messaging endpoints.

```sh
openemployee chat-setup teams azure-template \
  --package company.zip --approve-sha256 REVIEWED_SHA256 \
  --bot-id 33333333-3333-4333-a333-333333333333 \
  --tenant-id 44444444-4444-4444-a444-444444444444 \
  --subscription-id 55555555-5555-4555-a555-555555555555 \
  --resource-group OpenEmployee-Test --bot-name northstar-oe-ops \
  --origin https://desk.example.org \
  --connection 11111111-1111-4111-a111-111111111111 \
  --sku f0 --output bot-template.json
sha256sum bot-template.json
```

Choose a [globally unique bot name](https://learn.microsoft.com/en-us/azure/azure-resource-manager/management/resource-name-rules#microsoftbotservice).
The generator accepts the ASCII subset of resource group names. The default
SKU is F0; `--sku s1` selects the paid tier. Confirm availability, data
residency and charges with the subscription owner. The template supplies no
secret. It declares one single-tenant bot and one enabled `MsTeamsChannel`
with calling disabled. Verify the returned resource IDs, bot ID, endpoint
and both SHA-256 values against your reviewed inputs.

### Preview and deployment by the customer

An authorized Azure operator must verify the subscription, tenant, existing
resource group, registration ownership and write permissions before proceeding.
Azure resource deployment and Teams catalog access use separate permissions.
The template has no default for acceptance of [Microsoft's channel terms](https://learn.microsoft.com/en-us/azure/bot-service/channel-connect-teams?view=azure-bot-service-4.0).
Pass the parameter below only after the responsible person has read and
accepted them. The following Azure CLI commands contact Azure.

```sh
az account show --subscription SUBSCRIPTION_UUID --query '{subscription:id,tenant:tenantId}'
az deployment group what-if --subscription SUBSCRIPTION_UUID \
  --resource-group OpenEmployee-Test --mode Incremental \
  --template-file bot-template.json --parameters teamsTermsAccepted=true
```

Review the [what-if output](https://learn.microsoft.com/en-us/azure/azure-resource-manager/templates/deploy-what-if?tabs=azure-cli).
Expect only the intended bot and channel. Stop if the bot exists, a change
would replace settings or an unexpected target appears. Never use complete
mode: it can delete resources outside this template. Review the template
digest again and obtain the company's deployment authorization before running:

```sh
az deployment group create --subscription SUBSCRIPTION_UUID \
  --resource-group OpenEmployee-Test --mode Incremental \
  --template-file bot-template.json --parameters teamsTermsAccepted=true \
  --query '{state:properties.provisioningState,matched:properties.outputs.targetMatches.value}'
```

Both resources have a [scope condition](https://learn.microsoft.com/en-us/azure/azure-resource-manager/templates/conditional-resource-deployment).
A different tenant, subscription or group can produce a successful deployment
that created nothing. Require `state` equal to `Succeeded` **and** `matched`
equal to true. If a response is missing, inspect the deployment and both
resource IDs before considering a retry.

### Read back Azure settings

Use the returned `bot_resource_id` and `channel_resource_id` with
[az resource show](https://learn.microsoft.com/en-us/cli/azure/resource?view=azure-cli-latest#az-resource-show):

```sh
az resource show --ids BOT_RESOURCE_ID --api-version 2022-09-15 \
  --query '{id:id,sku:sku.name,type:properties.msaAppType,tenant:properties.msaAppTenantId,app:properties.msaAppId,endpoint:properties.endpoint}'
az resource show --ids CHANNEL_RESOURCE_ID --api-version 2022-09-15 \
  --query '{id:id,name:properties.channelName,enabled:properties.properties.isEnabled,calling:properties.properties.enableCalling}'
```

Match the IDs, SKU, `SingleTenant`, tenant, client ID and exact HTTPS
endpoint. Require `MsTeamsChannel` enabled and calling disabled. Resolve
missing or conflicting values with the Azure operator before publishing.
These reads do not prove that Teams can deliver a signed activity.

## Optional organization catalog submission

Use a delegated Graph access token for a **work or school user**. Obtain
it through the organization's approved OAuth flow. Microsoft documents
[the catalog operation and permissions](https://learn.microsoft.com/en-us/graph/api/teamsapp-publish?view=graph-rest-1.0).
The publishing API does not support application-only tokens or consumer
accounts. Have the tenant grant the required consent first.

- **Request review (default):** delegated `AppCatalog.Submit`. An administrator
  still decides whether to approve the submission.
- **Direct publication:** add `--publish-now` only for an authorized tenant
  administrator with delegated `AppCatalog.ReadWrite.All`. This explicitly
  requests immediate publication by setting `requiresReview=false`.
- **Both paths:** the same delegated token needs `User.Read` and a permitted
  identity to [read the current organization ID](https://learn.microsoft.com/en-us/graph/api/organization-list?view=graph-rest-1.0).
  The CLI compares it with `--tenant-id` and checks the [visible catalog](https://learn.microsoft.com/en-us/graph/api/appcatalogs-list-teamsapps?view=graph-rest-1.0)
  for the manifest's `externalId`. A mismatched organization, existing app,
  incomplete listing, or failed check stops the upload. A user-visible
  catalog lookup cannot rule out every pending admin submission.

Keep the token alone in a private regular file (mode 0600 or 0400, at most
32 KiB); one trailing line ending is allowed. Do not use the bot secret
or a connector's result-delivery credential. Supply the **independently
reviewed** full lowercase SHA-256, not an automatically calculated value
in the same upload command:

```sh
openemployee chat-setup teams publish \
  --package company.zip --approve-sha256 REVIEWED_SHA256 \
  --tenant-id 44444444-4444-4444-a444-444444444444 \
  --token-file /private/teams-catalog-token
```

Use the same build that generated the ZIP. The CLI validates the digest
and reproduces the package to reject extra capabilities or files before
it opens the token. It sends the exact reviewed bytes once to
`https://graph.microsoft.com/v1.0/appCatalogs/teamsApps` with the requested
review mode. No environment proxy, redirects, automatic retries or provider
response text. The returned catalog ID is assigned by Graph and differs
from the manifest ID. Check the review queue or availability in Teams admin
center and install the approved app according to tenant policy.

### If the result is unclear

Check which step failed:

- **Organization or Teams catalog lookup:** no upload was attempted on
  this run. For HTTP 401 or 403, check the account and its Graph permissions.
  For HTTP 429, wait before trying again. The CLI shows the minimum wait
  when Graph sends one positive delay in seconds. Running the command again
  repeats both lookups before any upload. A response containing an error
  does not confirm an empty catalog, even if its HTTP status is 200.
- **Upload:** even an HTTP 429 or a response containing both a catalog ID
  and an error leaves the outcome unconfirmed. Keep the attempt file and
  check the tenant catalog and review queue. A retry delay on an upload
  is not permission to post the ZIP again.

A private `teams-TENANT_UUID-APP_UUID.attempt.json` beside the ZIP records the
intent before the POST. It contains IDs, version, digest and requested review
mode, never the token. Keep it even after success. It blocks another local
attempt for that tenant and app in the same directory. It cannot coordinate
multiple directories or hosts, and is not a delivery receipt.

If the process stops, times out or reports an unconfirmed outcome, check
the admin review queue and the tenant catalog by **manifest ID**. Do not
resubmit based solely on a missing reply. If an administrator establishes
that no submission took effect, archive the attempt record, correct the
cause, review the ZIP again and explicitly authorize any new submission.
Use Microsoft's separate app update process for an existing entry.

## Install for one employee

Use the approved ZIP, its reviewed digest, the tenant ID, the catalog ID
from Graph and the exact employee's Entra **object ID**. The catalog ID,
manifest ID, bot ID, user ID and installation receipt are different values.
This command supports one personal installation at a time on global Graph.
It never grants permissions, upgrades an app or binds an OpenEmployee account.

### Prepare the operator grant

Use a private token file as above. The same authorized Graph credential must
be able to [read the tenant](https://learn.microsoft.com/en-us/graph/api/organization-list?view=graph-rest-1.0),
[read the target](https://learn.microsoft.com/en-us/graph/api/user-get?view=graph-rest-1.0)
including `accountEnabled` and `userType`, inspect the
[organization catalog](https://learn.microsoft.com/en-us/graph/api/appcatalogs-list-teamsapps?view=graph-rest-1.0)
and [list personal installations](https://learn.microsoft.com/en-us/graph/api/userteamwork-list-installedapps?view=graph-rest-1.0).

| Target | Graph permissions to review with the tenant administrator |
| --- | --- |
| Signed-in employee | Delegated work or school access to the organization and own profile (`User.Read`), catalog (`AppCatalog.Read.All`) and `TeamsAppInstallation.ReadWriteForUser` for installation. |
| Operator-selected employee | Application access to `Organization.Read.All`, `User.Read.All`, `AppCatalog.Read.All` and `TeamsAppInstallation.ReadWriteSelectedForUser.All` where authorized for the selected app, or `TeamsAppInstallation.ReadWriteForUser.All`. |

Restrict a review-only token to read access, including the corresponding
`TeamsAppInstallation.ReadForUser` or `TeamsAppInstallation.ReadForUser.All`.
Check the [current permission descriptions](https://learn.microsoft.com/en-us/graph/permissions-reference)
and actual tenant policy. The delegated grant is for the signed-in user.
Do not rely on a self-install grant: this package does not declare
`webApplicationInfo`. If a required property is hidden, the CLI stops.

### Review and confirm

The first command makes **read-only Graph calls**. It also verifies the
local ZIP before loading the token. Use a single private working directory
for both review and installation.

```sh
openemployee chat-setup teams install-user \
  --package company.zip --approve-sha256 REVIEWED_ZIP_SHA256 \
  --tenant-id 44444444-4444-4444-a444-444444444444 \
  --catalog-id 55555555-5555-4555-a555-555555555555 \
  --user-id 66666666-6666-4666-a666-666666666666 \
  --token-file /private/teams-install-token
```

For `review_required`, confirm the user ID independently with the directory.
Review the printed plan, including the tenant, app IDs, version, ZIP digest,
[published definition](https://learn.microsoft.com/en-us/graph/api/resources/teamsappdefinition?view=graph-rest-1.0),
target URL and request body. Repeat the same command with
`--confirm-install-sha256 REVIEWED_INSTALL_SHA256`, using the full
`install_sha256` from that review. This digest covers the compact, recursively
key-sorted JSON plan. It is separate from the ZIP digest.

The CLI repeats preflight. It requires the expected enabled member,
one matching organization app with exactly one published definition,
the expected bot and an explicitly empty resource-specific permission list.
Ambiguous definitions, pagination, guests and conflicting installs block
the operation. Catalog visibility can lag approval. Wait for the correct
entry instead of submitting the app again.

Graph's [install request](https://learn.microsoft.com/en-us/graph/api/userteamwork-post-installedapps?view=graph-rest-1.0)
binds the catalog ID, **not** a version or ZIP digest. The catalog reads
compare metadata; they cannot attest to the server's ZIP bytes. Keep
catalog updates separate from this operation. A version change in flight
can only be detected after the write.

### Interpret results and recover

- `already_installed`: the exact installation was found. No POST was sent.
- `installed_verified`: Graph returned 201 and a separate user installation
  read matched the catalog entry, published definition and version.
- `observed_after_unconfirmed_post`: the read found the exact installation
  without a successful acknowledgment. It cannot establish who installed it.
- Unconfirmed or conflicting result: keep the attempt file and rerun the
  read-only command without the installation digest. If necessary, reconcile
  through Teams admin center. Do not assume a delayed or failed read means
  the write failed.

The CLI creates and syncs a private
`teams-TENANT_UUID-APP_UUID-USER_UUID.install.attempt.json` beside the ZIP
before the POST. Retain it after success. It prevents a repeat from that
directory after an interruption, concurrent confirmation or later removal.
It cannot coordinate other directories or machines. Only after an authorized
operator resolves the outcome and decides to allow a new install should
they archive that marker and review the current target again.

## Activate and verify

Configure [Teams intake](connectors.md#teams-intake) using the same client
and tenant IDs. Use [Connect a conversation](chat-apps.md#connect-a-conversation)
to bind each permitted Entra object ID to its internal employee and map
the exact Bot Framework conversation to a seat. Installation alone does not
authorize a requester. Test signed ingress with a permitted and an unmapped
employee. Confirm each private dialog and review the audience before enabling
[requester results](connectors.md#teams-requester-results) with their own
Graph authorization.

The package and CLI tests use synthetic values and a loopback Graph
receiver. ARM schema checks do not evaluate Azure expressions, register
a bot or exercise a deployment. Schema validation does not establish catalog approval, installation,
client rendering, delivery or live tenant behavior. Verify those with an
authorized test tenant before rollout.
