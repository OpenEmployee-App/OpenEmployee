# Chat app setup: what an operator can automate

Use a company-owned app and an explicit connection for each provider tenant.
Map each approved conversation to a seat. If every seat needs a distinct
visible bot, budget for the provider's app limits, approvals and maintenance.
A shared app can route work but will identify itself to users as that app.
A seat's identity and permission to act never come from a bot name.

## OpenEmployee setup tools

Open **Administration > Chat apps**. For the first connection, search for
the app by name. If a connection already exists, choose **Set up apps**
first. Open an app to work on its setup alone. **All apps** returns to
the list. To connect a person to an existing app, choose **Link employees**.

| Platform | Available in Community | Customer step |
| --- | --- | --- |
| [Slack](slack-app-setup.md) | Preview and create a signed-events app with an App Configuration Token. Verify installation through OAuth v2. | Approve installation, verify callback reachability and map people and channels. |
| [Microsoft Teams](teams-app-setup.md) | [Register a single-tenant Entra application](teams-app-setup.md#register-a-new-entra-application) or supply an existing one. [Connect a bot and download its ZIP](teams-app-setup.md#connect-a-bot-and-download-its-zip) from the Work Desk. Use the CLI for an Azure Bot template, catalog submission and [reviewed personal installation](teams-app-setup.md#install-for-one-employee). | Verify the service URL, provision Azure resources and approve the app and installation under tenant policy. |
| [Google Chat](google-chat-setup.md) | Register a local direct-message receiver. Preview, inspect or stage a disabled Workspace add-on configuration in an empty project. | Provide the Cloud project and Chat domain ID, verify the endpoint, limit visibility, enable the app and bind the employee's private conversation. |
| [Cisco Webex](webex-setup.md) | Look up the bot, review and register a direct-message webhook, reconcile a lost receipt and accept verified plain-text requests. | Register a bot in My Webex Apps, verify the employee organization, and link the exact person and private room. |
| [Zoom Team Chat](#zoom-team-chat-registration) | Prepare a manifest or create and check a development app. [Receive signed private commands](zoom-chat-setup.md). | Provide the OAuth redirect, verify the bot callback, install through Zoom and link each employee. |
| [Mattermost](#mattermost-bot-registration) | Register a human-owned bot and [poll linked direct conversations](mattermost-intake.md). | Enable bot creation. Configure the bot token and memberships, then enable the poller. |
| [LINE WORKS](line-works-setup.md) | Register a tenant bot, enable it in one domain and [receive private requests](line-works-setup.md#receive-private-requests). | Approve each stage, select members, verify employee identity and renew directory access. |
| [Zoho Cliq](zoho-cliq-setup.md) | Receive signed `/openemployee` commands in one channel using a US webhook extension. Separately register and verify an unshared personal bot. | Set up the extension, verify consented user and chat claims, and match each employee ID. The optional private bot has no handlers or channels. |
| [Rocket.Chat](rocket-chat-setup.md) | Receive new commands through a dedicated outgoing integration. Separately inspect an existing inactive bot with no reported rooms. | Configure Message Sent in one approved channel, a dedicated token and a Post as user. Link each local employee by ID. |
| [Matrix / Element](matrix-setup.md) | Prepare and check a single-sender registration offline. Accept [plain-text employee commands](matrix-setup.md#connect-one-request-room) in one approved room. | Load the registration on the homeserver, arrange membership and link each approved local employee. |
| [Discord](discord-setup.md) | Check a private server installation, register a [signed command receiver](discord-setup.md#receive-employee-requests) and link individual employee requests. | Approve installation, register the guild command and configure the interactions endpoint in Discord. |

**Evidence as of 2026-12-15:** the setup tools have local fixtures, not
live installation qualification. OpenEmployee also has fixtures for Slack
and Teams intake, private results and reviewer cards, Google Chat
direct requests with a fixed acknowledgment, Webex bot requests, Zoom
private commands, Mattermost direct messages, LINE WORKS private text
and Discord guild commands with a private acknowledgment. Matrix accepts
application-service transactions without posting to the room. Rocket.Chat
accepts new channel commands with a silent acknowledgment.
Cliq accepts signed plain-text commands from a US extension with consented
identity and channel data. Its public sample is not a verified test vector.
Other providers are research only.
A knowledge source or incoming webhook alone cannot run workplace chat.

## Connect a conversation

Open **Setup steps and owners** inside a service to see who creates
the app, reviews permissions, installs or activates it and verifies the
receiver. The last six steps cover requester access, employee identity,
conversation routing, test intake, private results and card approvals.
These are instructions, not confirmation from the provider. Only Slack
and Teams offer optional result delivery and exact-action approvals.
Google Chat and Discord can acknowledge a request without sharing results.

### Check an interrupted receiver save

If Discord, Zoom, LINE WORKS or Mattermost loses the reply to a receiver
save, keep the review open and select **Check [service] connection**.
The desk reads the saved settings without sending another registration
or asking for a token. Check the original receiver with the company admin
if the details differ. If there is no active receiver, confirm the
original setup before choosing **Review original settings**. Missing
records do not prove a write failed.

An administrator can also use `GET /api/v1/chat-setup/receivers/{id}` for
those four services. Match the returned `connection`, `provider` and
`digest` to the reviewed settings. The receipt confirms only the current
local configuration, not credential validity, upstream installation,
membership or delivery. Use the provider-specific steps for a missed
reply during app creation or installation.

### Link an employee

In **Administration > Chat apps > Link employees**, choose a configured connection.
Before linking, confirm the provider step shown for the selected connection
with its named administrator or operator. If a saved Google Chat, Zoom,
Discord, Matrix, Rocket.Chat, Cliq or LINE WORKS receiver is missing, check that the
connection is enabled and refresh Administration. The picker stays
empty until you choose a connection. Saving a receiver does not link
a conversation.
Use **Connect a conversation** to link an
employee to a verified provider account and a conversation to its worker.
For Slack use the member ID and channel ID. For Teams use the user's Entra
object ID and the Bot Framework conversation ID. For Google Chat use the
exact `users/NUMBER` and `spaces/ID` names from a single-user bot DM.
For Webex use the sender's Webex person ID and their direct room ID with the bot.
For Zoom use the case-sensitive user ID and the exact personal JID.
For Mattermost confirm the server and team, then use the user ID and
the direct channel ID for that person and the bot.
For LINE WORKS use the primary-domain user resource ID for both the
actor and the conversation. The form fills the latter automatically.
For Discord use the exact user ID and server text channel ID. The link
applies to one account, even if other people use that channel.
For Matrix, verify the full local user ID with your homeserver administrator.
The room ID is fixed at receiver setup. Each person requires their own link.
For Rocket.Chat, verify a permanent human user ID against the configured
workspace. The channel is fixed. The Post as account cannot request work.
For Cliq, verify the employee's numeric user ID and organization ID.
The channel's `CT_...` chat ID is fixed at setup.
Names, email addresses
and Graph result chat IDs are not substitutes. Verify these identifiers in
the company's workspace or tenant. This form does not read a provider directory.

Employees can find the two provider identifiers before the first link:

| App | How to find the IDs |
| --- | --- |
| Slack | Run `/openemployee connection` in the channel to connect. Slack displays the member and channel IDs only to the caller. |
| Microsoft Teams | From the compose menu in the bot's personal conversation, choose **Show connection IDs** in the current app package. The private dialog contains the Entra object and conversation IDs. |
| Google Chat | Send the exact text `openemployee connection` to the bot in a direct message. The reply gives the caller's `users/...` and `spaces/...` resource names. |

These lookups use the provider's authenticated request, require no directory
permissions and do not create work or check whether anyone is already
linked. A copied ID or screenshot is **not proof of identity**. Verify
the provider account independently before choosing an employee. Never
ask the employee to share a sign-in or verification code.

Select an enabled employee and worker. Check their full IDs under **Review
links**, especially when names match. The worker needs to accept requests
from this employee already. In Slack and Teams the account mapping applies to the connection
and the conversation routes requests for **all** permitted, linked people.
These are two separate mappings, not a private route for one person.
For Google Chat, Webex, Zoom, Mattermost and LINE WORKS the employee, DM and worker
form one inseparable mapping. Discord instead links one employee to one
worker in one server text channel. Other people in that channel need
their own employee links.

**Connect conversation** adds any missing links together. Existing matches
need no changes. If an account or conversation already points elsewhere,
stop and check the earlier assignment. The guided flow cannot replace it.
If the save is unconfirmed, choose **Check saved links**. This checks the
original account, conversation and worker without saving again. Expand
**Original link details** to compare the IDs. If the check fails, the
same check stays available. If both links match the original review, the
desk offers the request test. If a link is missing or the settings have
changed, choose **Back to form** and review both links before making changes.
Test with a real mention, supported command or personal bot message after installation.
Check the task's requester and owner. A paused worker can receive queued
requests but will not run until resumed. Outbound replies, cards, approvals
and upstream data access have separate settings.

The same workflow is available to a signed-in company administrator under
`/api/v1/chat-setup/intake`. `GET` lists enabled connections with configured
ingress and excludes pending Slack installations. `POST /preview` takes
`connection`, `actor`, `employee`, `conversation` and `seat`. Use the three
OpenEmployee UUIDs and the two provider identifiers above. Inspect the
returned `review`, `linked` and `routed` flags. To save, `POST` to the base
path with `route` from `review.route` and the returned `digest`. A conflict
means the requested pair cannot be saved as reviewed. Check the current
mapping and permissions before starting a new review.

Disabling an employee removes their Slack and Teams account links and
the Teams private result destination. Other people can still use a shared
channel. Google Chat, Webex, Zoom and LINE WORKS lose that person's direct
mapping. Discord loses that person's channel link. After reactivation verify the employee's current account, then
review and save the links again. A confirmation from before departure or
backup restore cannot reconnect an account. Mattermost requires a separate
[reviewed restart](mattermost-intake.md).

## Slack and Microsoft Teams

| Stage | Slack | Microsoft Teams |
| --- | --- | --- |
| Define | Review a [manifest][slackcfg] or use [apps.manifest.create][slack] with a user/workspace configuration token. It can manage more than one app; keep it out of the worker. | [Register an Entra application][teamreg], provision an [Azure Bot][azbots] and enable its [Teams channel][teamchannel]. Use separately authorized Graph and Azure management access. Build a [Teams ZIP package][teamsmanifest] with the bot ID, icons and required scopes. |
| Install | Use [Slack OAuth v2][slackoauth] and workspace approval, or the eligible manager flow below. Adding scopes can require reinstallation. Add the installed bot to the intended channels. | [Submit the ZIP][teams] with delegated `POST /appCatalogs/teamsApps`. `AppCatalog.Submit` with `requiresReview=true` asks for review; it cannot publish. Graph v1.0 does not support application-only catalog submission. An authorized admin can publish. |
| Target | Check the OAuth app ID and [workspace and bot identity][slacktest]. Select specific workspaces even within one enterprise. A workspace installation does not identify a requester. | After catalog approval install the catalog app for a [user][teampersonal], [team][teaminstall] or [chat][teamschat] where supported. Use the returned catalog ID, not the Entra client ID. Check tenant policy, installation rights, [resource consent][teamresource] and [Graph consent][teamsconsent] separately. |
| Receive | Configure [signed HTTP events][slackauth] and [app mentions][slackmention] at `/api/v1/ingress/slack/{id}`. Map workspace, Slack user and channel; retain the thread. OpenEmployee ignores bot/subtype traffic and excludes externally shared mentions. | Configure the bot messaging endpoint at `/api/v1/ingress/teams/{id}`. Bind the exact tenant, bot app ID and service URL. Check [Bot Connector authentication][teamsauth], then map the Entra object and conversation IDs. |
| Reply | Use the installed bot token for Web API calls, not the signing secret. Enable [private results](connectors.md#slack-requester-results) separately. Recheck the recipient's DM before sharing reviewer-approved text. | OpenEmployee uses a **separate delegated Graph sender** and [bound one-to-one chat](connectors.md#teams-requester-results). [Graph chat sends][teamsgraph] use delegated `ChatMessage.Send` here; an inbound activity token or migration grant cannot replace it. [Proactive bot messages][teamspro] are a different design. |

For both columns, `{id}` is the OpenEmployee connection ID. Bind actors
and routes on that connection as in [Teams intake](connectors.md#teams-intake)
or the matching `/api/v1/connections/{id}/slack/actors` and
`/api/v1/connections/{id}/slack/routes` endpoints. Configure
[private cards](connectors.md#private-collaboration-cards) separately.
Installing an app does not enable chat approvals. Keep the authenticated
Work Desk available for decisions the chat surface cannot safely display.

### One Slack app per AI employee

Slack's [Add to Slack][slackmanager] supports an internal, undistributed
manager in its own workspace. Distributed Marketplace managers need an
invitation. An authorized person [installs the manager][slackmanagerstart]
first. Its user token can create managed apps with
`app_configurations:write`. The first [managed install][slackinstall]
requires a manager **user** token with `managed_apps:install`; a manager
bot token can only reinstall an already installed app. Start with bot
scopes. Managed user scopes require separate Slack enablement.

Keep admin approval in the loop. If a request is pending, wait for its
decision. On an org token, omitting the target on first install can grant
all workspaces, including future ones. Set explicit workspace IDs, verify
each grant and retain the installed app's own credentials separately.
[Adopting an existing app][slackmanagerexisting] requires owner consent.
Use ordinary OAuth when managed installation is unavailable. Treat an
approved installation as permission for the scopes granted, never as a
blanket authorization for other seats or personal user access.

## Zoom Team Chat registration

Use [OpenEmployee's Zoom receiver](zoom-chat-setup.md) or an independently
operated HTTPS bot handler. In both cases supply a separate customer-managed
OAuth redirect path on the same origin. For native intake, replace the bot
URL in both examples with the exact callback from **Chat apps**.
The [manifest][zoommktmanifest] defines a development General app, unlisted,
with admin management, Zoom Chat only and the required `imchat:bot` scope.
This scope permits messaging after installation. Verify both endpoints,
the app contact and the requested slash command with the bot owner.

To prepare a file offline for **Marketplace > Developer > Created apps >
Develop > Build from an app manifest**, run:

```sh
openemployee chat-setup zoom manifest \
  --app-name 'Queue Desk' --company-name 'Example Operations' \
  --contact-name 'Ops Team' --contact-email chat@example.org --command queue \
  --customer-bot-endpoint https://chat.example.org/zoom/bot \
  --oauth-redirect-uri https://chat.example.org/zoom/oauth > manifest.json
```

Alternatively, use the [Marketplace API][zoommarket]. Check **Created
apps** for an existing app first. Use a single persistent private directory
(mode 0700) for all reviews and attempts for this account. Generate the
preview offline, replacing the account and user IDs with the exact IDs
of the authorized operator:

```sh
openemployee chat-setup zoom preview \
  --account-id ACCOUNT_ID --operator-id USER_ID \
  --app-name 'Queue Desk' --company-name 'Example Operations' \
  --contact-name 'Ops Team' --contact-email chat@example.org --command queue \
  --customer-bot-endpoint https://chat.example.org/zoom/bot \
  --oauth-redirect-uri https://chat.example.org/zoom/oauth > /private/zoom/plan.json
```

Review the entire saved plan and its `sha256`. Keep the original bytes.
The operator's user OAuth token needs `user:read:user` for the
[profile check](https://developers.zoom.us/docs/api/users/),
`marketplace:read:app` for verification and `marketplace:write:app` for
creation. Check account owner permissions and application eligibility in
Zoom. Use a private file (0600) containing only the access token. This
credential is separate from the new bot's credentials.

```sh
openemployee chat-setup zoom create --preview /private/zoom/plan.json \
  --confirm REVIEWED_SHA256 --user-access-token-file /private/zoom-operator
```

The CLI verifies the active user and account, validates the manifest, saves
a `zoom-*.attempt` file before the POST, and checks the returned ID, name,
unpublished state and exported manifest. A grant for a different operator
or a changed preview stops creation. The marker applies to this directory,
account and name. It cannot coordinate independent copies.

If the receipt is missing, inspect **Created apps**. Check a candidate by
its Marketplace app ID, not its OAuth client ID. This uses only GETs:

```sh
openemployee chat-setup zoom check --preview /private/zoom/plan.json \
  --app-id MARKETPLACE_ID --user-access-token-file /private/zoom-reader
```

The published create request lists `general`, but some response and error
documentation omits it. Server-added defaults also prevent an exact match.
If unconfirmed, retain the attempt and review with the account owner.
Do not retry creation or switch to the manual upload path to bypass an
unresolved attempt. The CLI neither stores application secrets nor publishes
or installs the app. Secure the [app credentials and bot JID](https://developers.zoom.us/docs/chat/get-credentials/),
verify the chosen callback and authorize installation
separately. Verify General app eligibility with the tenant before rollout.

## Mattermost bot registration

Enable [bot accounts][mmbots2] on the intended Mattermost server. Use the
active human operator's 26-character user ID and a private token file
(0600 or 0400). Check permission to create and read bots and to look up the
exact username. Guests, bot operators and existing usernames are ineligible.
Use one trusted HTTPS origin or canonical base path without a trailing
slash. The CLI sends this credential directly to that server.

Use one existing absolute, private (0700) journal directory across operators
and retries. Review the proposed owner, server, username and display name:

```sh
openemployee chat-setup mattermost create-bot \
  --approved-server https://chat.example.org \
  --operator-id HUMAN_MATTERMOST_USER_ID --token-file /private/operator.token \
  --journal-dir /private/mattermost --username oe-operations \
  --display-name 'Operations' --description 'Internal operations desk'
```

Without confirmation, this performs read-only checks. For `review_required`,
repeat the same command with `--confirm-create-sha256 REVIEWED_SHA256`,
using the independently reviewed `create_sha256` value. The
[creation request][mmopen] asks for a default bot only. Mattermost
[may open a direct chat and send its own setup reminder](https://github.com/mattermost/mattermost/blob/master/server/channels/app/bot.go).
The server can report an error after it has saved the account.

The CLI saves the intent before the POST. It checks both the user and bot
records, including active state, default role, owner, ID and properties.
`created_verified` means the POST and read-back agreed.
`observed_after_unconfirmed_post` and `observed_after_attempt` mean the
account was observed without proving which request created it. A prior
attempt blocks any further POST. Recheck using the same command without
confirmation. Keep the original attempt and identity files even on error;
never switch directories to retry. If the record is missing or inconsistent,
resolve the original attempt with the server administrator. Token issuance,
memberships, posting and OpenEmployee intake are separate from bot creation.
Continue with [Receive private Mattermost requests](mattermost-intake.md)
to activate a specific direct channel.

## Other workplace platforms

**API** means a documented interface for the named step. **Guided** means
the reviewed path needs a person or console; it does not claim an API is
impossible. **Partial** names a narrower operation. In every row, setup
authority belongs to the operator. The route column lists identifiers to
bind and recheck, not proof of company membership.

| Provider | Define and install | Runtime credential, route and limit |
| --- | --- | --- |
| Google Chat | **Partial.** Each app needs a Cloud project. For Workspace add-ons, [PATCH the existing chatAppConfig][google] for initial setup or updates with human OAuth (`cloud-platform`) and project IAM, not a service account. Enable the Workspace add-ons API. Use the console for other Chat apps. Check [distribution][googlemarket] and admin policy. | [Service-account app auth][googleauth] with `chat.bot` for supported methods; broader `chat.app.*` scopes require admin approval. A [user-authorized membership call][googleadd] can add the calling app to a permitted space. Bind Workspace customer, app, space, [thread][googlesend] and actor. |
| Cisco Webex | **Guided.** [Register a bot][webex] in My Webex Apps. [Register webhooks][webhooks] separately, then have users contact it or add it to an approved space. | Bot bearer token, not a human integration grant. Bind organization, bot person ID, room, message and actor. Group message events generally require an @mention. Check membership independently; a webhook registration ID is not a message ID. |
| Zoom Team Chat | **API.** [Marketplace Apps][zoommarket] `POST /marketplace/apps`, `app_type=general`, with a [manifest][zoommktmanifest] including [Chat Subscription][zoomcfghtml]. Requires a Marketplace OAuth grant such as `marketplace:write:app`. Preapproval, adding the app and [authorization][zoomchathtml] are distinct. | Chatbot client-credentials token (`imchat:bot`), distinct from user OAuth and setup access. Bind [account ID, bot JID and destination user or channel JID][zoomchatsendhtml]. Reauthorize changed scopes or webhooks. |
| Mattermost | **API.** Enable [bot creation][mmbots2]. A permitted operator creates the bot through [POST /api/v4/bots][mmopen], issues its access token, and adds it to selected teams and channels. | Bot bearer token. Bind server, bot user, team, channel and thread root. Do not grant system-admin or unrestricted posting. A bot cannot provision other bots. |
| Rocket.Chat | **Guided.** A workspace administrator configures one outgoing integration with the Message Sent trigger. The built-in receiver is separate from a [bot account][rocketsetup] and does not [create users][rocketauth]. | Dedicated shared token, exact site, channel and local user ID. No [message send][rocketsend], replies, announcements, history fetch or [bot subscription][rocketarch]. |
| Discord | **Guided.** Define an [application and bot][discord] in the Developer Portal. Use an [OAuth install][discordauth] for the approved guild, with minimal permissions. A server install needs a member with Manage Server; a user install is different. | Bot token for API access; authenticate [interactions][messagediscord] separately. Bind application, guild, user, channel or thread, and interaction. A DM alone proves no guild or company affiliation. |
| Matrix / Element | **Guided.** A homeserver admin loads a single-sender [application service registration][matrix] and controls membership. OpenEmployee receives authenticated transactions for one approved room. Element is a client. | The Work Desk uses only the inbound verifier. Each local user needs an employee and worker link. No [client bot][matrixclient] login, federation qualification, decryption, replies or chat approvals. |
| Zulip | **Guided.** An allowed organization member [creates a bot][zulip]; admins may restrict this. Choose [generic or outgoing webhook][zulipbots] for interaction and add the necessary channel subscriptions. | [Bot email and API key][zulipauth2]. Bind realm URL, bot, sender and [channel/topic or direct recipients][zulipsend]. An incoming webhook bot is send-only. |
| Zoho Cliq | **Guided.** Use a [US webhook extension](zoho-cliq-setup.md#receive-channel-requests) for requests. Separately, [OAuth][zohooauth] and `ZohoCliq.Bots.CREATE` allow [creating a personal bot][zohobots]. | Verify the extension key, organization and channel, plus each requesting employee. No responses, [bot subscriptions][zoho], direct chats or approvals. |
| RingCentral Team Messaging | **Guided.** Create a [bot app][ringbot] and [install once per account][ringinstall] with Install Bot permission. Private bots use Developer Console. Members add the bot to conversations. | Bot extension access token per account. Subscribe to events; bind account, bot extension, actor and [chat ID][ringchats]. Private installs and public authorization-code installs return credentials differently. |
| Symphony Messaging | **Guided.** A pod admin creates a [service account][symphonybot], assigns roles and configures identity material. Establish permitted room access independently. | [Session and Key Manager tokens][symphonytokens]. Bind pod, service account, sender and [stream ID][symphonystreams]. Require the deployment's supported authentication and messaging infrastructure. |

## Regional platforms and external messaging

| Provider | Define and install | Runtime credential, route and limit |
| --- | --- | --- |
| Lark / Feishu | **Guided.** Provision the custom app in the correct regional developer portal, enable the bot and request scopes, availability and release approval. The official [Lark CLI][larktools] can start app creation with browser confirmation. Check [Lark][larkdocs] and [Feishu][feishudocs] separately. | Use the app's [tenant access token][feishuauth], not a personal grant. Bind regional host, tenant key, app, sender and [chat or user ID][larkmsg]. [Feishu messaging][feishusend] also requires recipient availability or group membership. Keep IDs and credentials separate across regions. |
| DingTalk | **Partial.** [Internal app creation][dingcreate] with micro-app management authority covers H5/mini-apps (`POST /v1.0/microApp/apps`). It does not establish robot setup. [Enable the enterprise robot][dingconfig], choose HTTP or Stream, publish the app and [add to the intended internal group][dinggroup]. | For server APIs use an [internal app accessToken][dingtoken]. Bind [corporation, robot code, sender and conversation][dingrx]. An event's [session reply URL][dingreply] is a separate short-lived capability, not a general bot credential. |
| WeCom | **Guided.** An administrator [creates a self-built application][wecomcreatestep] and limits member visibility. [Smart bot API mode][wecombot] requires separate callback configuration. A [group push webhook][wechatbot] is not employee intake. | Get an [app-specific access token][wechat] for the enterprise and agent. Bind CorpID, AgentID, verified [member][wechatmsg] or authorized [app chat ID][wecomgroup]. Do not substitute a consumer WeChat identifier or infer access to unrelated group chats. |
| LINE WORKS | **API.** With authorized OAuth `bot` scope, [register at tenant level][linecreate] then [register per allowed domain][linedomain]. Configure visibility and group invitations. The documented tenant ceiling is 300 bots; do not assume one per seat at scale. | A [service account][linetoken] can obtain an access token for permitted methods. Bind tenant, domain, bot ID and [user][lineuser] or joined [channel][linechannel]. [External LINE or other-tenant rooms][lineworks] are excluded. |
| Telegram | **Guided.** Use BotFather or a [managed bot flow][telegram] that still requires the owner to confirm creation. Users start the bot or add it to the intended group. | [Bot API token][telegramapi]. Bind bot, chat, topic and sender IDs. An account or channel is not an enterprise directory; require independent employee verification. |
| WhatsApp Business Platform | **Guided, external intake.** Register the [Meta app, business account and phone number][whatsappstart]; establish approved [webhook subscriptions][whatsappevents]. Observe [messaging policy][whatsappconsent]. | Use the appropriate [system-user access token][whatsappauth] for the business model. Bind business account, phone number ID and sender. A customer contact or opt-in is not an internal requester or approval. |

## Before enabling any route

1. Record the company, provider origin, intended tenant, exact app owner and
   proposed privileges. Compare with existing registrations before creating
   anything. After an ambiguous response, reconcile by provider ID before
   retrying. If the ID is unknown, hold for operator review.
2. Keep provisioning access separate from the installed bot and any delegated
   sender. Record secret references only. Confirm the actual installation,
   granted scopes and destination membership; leave incomplete steps pending.
3. Bind verified employee IDs and approved destinations to seats. Test event
   replay, an unmapped actor, an external participant and a withdrawn grant.
   Deliver only explicitly shared results to the checked audience. Hold an
   uncertain write for reconciliation; never retry as a broader identity.
4. Track the owner and renewal path of each grant. On removal, stop intake and
   delivery, revoke subscriptions and grants as authorized, and preserve work.
   Never delete a shared app merely because one seat retired.

The sources linked here include native-language documentation. Some public
portals serve a JavaScript shell; links use provider Markdown or API specs
where available. Check the actual tenant's edition, quotas, app policy,
callback delivery and revocation behavior before relying on any route.

[slackcfg]: https://docs.slack.dev/app-manifests/configuring-apps-with-app-manifests/
[slack]: https://docs.slack.dev/reference/methods/apps.manifest.create/
[teamreg]: https://learn.microsoft.com/en-us/graph/api/application-post-applications?view=graph-rest-1.0
[azbots]: https://learn.microsoft.com/en-us/azure/templates/microsoft.botservice/botservices
[teamchannel]: https://learn.microsoft.com/en-us/cli/azure/bot/msteams?view=azure-cli-latest
[teamsmanifest]: https://learn.microsoft.com/en-us/microsoftteams/platform/concepts/build-and-test/apps-package
[slackoauth]: https://docs.slack.dev/authentication/installing-with-oauth/
[teams]: https://learn.microsoft.com/en-us/graph/api/teamsapp-publish?view=graph-rest-1.0
[slacktest]: https://docs.slack.dev/reference/methods/auth.test/
[teampersonal]: https://learn.microsoft.com/en-us/graph/api/userteamwork-post-installedapps?view=graph-rest-1.0
[teaminstall]: https://learn.microsoft.com/en-us/graph/api/team-post-installedapps?view=graph-rest-1.0
[teamschat]: https://learn.microsoft.com/en-us/graph/api/chat-post-installedapps?view=graph-rest-1.0
[teamresource]: https://learn.microsoft.com/en-us/microsoftteams/platform/graph-api/rsc/resource-specific-consent
[teamsconsent]: https://learn.microsoft.com/en-us/microsoftteams/app-permissions-admin-center
[slackauth]: https://docs.slack.dev/authentication/verifying-requests-from-slack/
[slackmention]: https://docs.slack.dev/reference/events/app_mention/
[teamsauth]: https://learn.microsoft.com/en-us/azure/bot-service/rest-api/bot-framework-rest-connector-authentication?view=azure-bot-service-4.0
[teamsgraph]: https://learn.microsoft.com/en-us/graph/api/chat-post-messages?view=graph-rest-1.0
[teamspro]: https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/send-proactive-messages
[slackmanager]: https://docs.slack.dev/app-management/add-to-slack/
[slackmanagerstart]: https://docs.slack.dev/app-management/add-to-slack/getting-started/
[slackinstall]: https://docs.slack.dev/reference/methods/apps.managedInstall/
[slackmanagerexisting]: https://docs.slack.dev/reference/methods/apps.connectManager/
[google]: https://developers.google.com/workspace/chat/configure-chat-api
[googlemarket]: https://developers.google.com/workspace/marketplace/how-to-publish
[googleauth]: https://developers.google.com/workspace/chat/authenticate-authorize-chat-app
[googleadd]: https://developers.google.com/workspace/chat/create-members
[googlesend]: https://developers.google.com/workspace/chat/create-messages
[webex]: https://developer.webex.com/messaging/docs/bots
[webhooks]: https://developer.webex.com/messaging/docs/webhooks
[zoommarket]: https://developers.zoom.us/docs/api/marketplace/
[zoommktmanifest]: https://developers.zoom.us/docs/build-flow/manifests/
[zoomcfghtml]: https://developers.zoom.us/docs/build-flow/manifests/schema/chat-subscription/
[zoomchathtml]: https://developers.zoom.us/docs/chat/installation-and-authentication/
[zoomchatsendhtml]: https://developers.zoom.us/docs/chat/send-edit-and-delete-messages/
[mmbots2]: https://docs.mattermost.com/developers/integrate/reference/bot-accounts
[mmopen]: https://raw.githubusercontent.com/mattermost/mattermost/master/api/v4/source/bots.yaml
[rocketauth]: https://developer.rocket.chat/apidocs/create-user
[rocketsetup]: https://developer.rocket.chat/docs/bots-development-environment-setup.md
[rocketsend]: https://developer.rocket.chat/apidocs/post-message.md
[rocketarch]: https://developer.rocket.chat/docs/bots-architecture.md
[discord]: https://docs.discord.com/developers/quick-start/getting-started
[discordauth]: https://docs.discord.com/developers/topics/oauth2
[messagediscord]: https://docs.discord.com/developers/interactions/receiving-and-responding
[matrixclient]: https://spec.matrix.org/latest/client-server-api/
[matrix]: https://spec.matrix.org/latest/application-service-api/
[zulip]: https://zulip.com/help/add-a-bot-or-integration
[zulipbots]: https://zulip.com/help/bots-overview
[zulipauth2]: https://zulip.com/api/rest
[zulipsend]: https://zulip.com/api/send-message
[zohooauth]: https://www.zoho.com/cliq/help/restapi/v3/oauth/
[zohobots]: https://www.zoho.com/cliq/help/restapi/v3/bots/
[zoho]: https://www.zoho.com/cliq/help/platform/bots.html
[ringbot]: https://developers.ringcentral.com/guide/team-messaging/bots/walkthrough
[ringinstall]: https://developers.ringcentral.com/guide/team-messaging/bots/installing-bots
[ringchats]: https://developers.ringcentral.com/guide/team-messaging/concepts/chats
[symphonybot]: https://docs.developers.symphony.com/bots/getting-started/creating-a-bot-user.md
[symphonytokens]: https://docs.developers.symphony.com/bots/authentication.md
[symphonystreams]: https://docs.developers.symphony.com/bots/datafeed/overview-of-streams.md
[larktools]: https://raw.githubusercontent.com/larksuite/cli/main/README.md
[larkdocs]: https://open.larksuite.com/llms.txt
[feishudocs]: https://open.feishu.cn/llms.txt
[feishuauth]: https://open.feishu.cn/document/server-docs/authentication-management/access-token/tenant_access_token_internal.md
[larkmsg]: https://open.larksuite.com/document/server-docs/im-v1/message/create.md
[feishusend]: https://open.feishu.cn/document/server-docs/im-v1/message/create.md
[dingcreate]: https://open.dingtalk.com/document/development/create-an-h5-application-for-your-enterprise.md
[dingconfig]: https://open.dingtalk.com/document/dingstart/configure-the-robot-application.md
[dinggroup]: https://open.dingtalk.com/document/dingstart/add-robot-to-group.md
[dingtoken]: https://open.dingtalk.com/document/development/obtain-the-access-token-of-an-internal-app.md
[dingrx]: https://open.dingtalk.com/document/dingstart/robot-receive-message.md
[dingreply]: https://open.dingtalk.com/document/dingstart/robot-reply-and-send-messages.md
[wecomcreatestep]: https://developer.work.weixin.qq.com/document/path/90487
[wecombot]: https://developer.work.weixin.qq.com/document/path/101039
[wechatbot]: https://developer.work.weixin.qq.com/document/path/91770
[wechat]: https://developer.work.weixin.qq.com/document/path/91039
[wechatmsg]: https://developer.work.weixin.qq.com/document/path/90236
[wecomgroup]: https://developer.work.weixin.qq.com/document/path/90248
[linecreate]: https://developers.worksmobile.com/jp/docs/bot-create
[linedomain]: https://developers.worksmobile.com/jp/docs/bot-domain-register
[linetoken]: https://developers.worksmobile.com/jp/docs/auth-jwt
[lineuser]: https://developers.worksmobile.com/jp/docs/bot-user-message-send
[linechannel]: https://developers.worksmobile.com/jp/docs/bot-channel-message-send
[lineworks]: https://developers.worksmobile.com/docs/bot
[telegram]: https://core.telegram.org/bots/features
[telegramapi]: https://core.telegram.org/bots/api
[whatsappstart]: https://developers.facebook.com/documentation/business-messaging/whatsapp/get-started
[whatsappevents]: https://developers.facebook.com/documentation/business-messaging/whatsapp/webhooks/overview
[whatsappconsent]: https://business.whatsapp.com/policy
[whatsappauth]: https://developers.facebook.com/documentation/business-messaging/whatsapp/access-tokens
