# Create and install a Slack app

Use **Administration > Chat apps** with an OpenEmployee company administrator.
Choose **Set up apps** if shown, then search for **Slack**.
You need a public HTTPS Work Desk origin, the installation credential key
on the server, and permission to create an app in the intended Slack
workspace. The app is customer-owned. No vendor service is required.

## Review and create

1. Enter the Slack workspace ID (starts with T), the app name and the
   public origin, for example `https://desk.example.org`. Select the
   OpenEmployee team allowed to use this connection. **All teams** makes
   the connection available for separate binding across teams.
2. Select private result delivery only if reviewers should be able to
   send a verified result through the bot. Use the organization token
   option only with an organization-level token. That option includes
   the specific workspace as `team_id` in the Slack create request.
3. Choose **Preview app**. Review the app name, workspace, callback URLs,
   requested scopes and the exact manifest. Keep the displayed connection
   ID in case the browser closes during creation. This step is local.
4. At [Your Apps](https://api.slack.com/apps), generate an **App
   Configuration Token** for the intended workspace. Supply the access
   token, not a refresh token, signing secret or bot token. Slack documents
   [a 12-hour lifetime](https://docs.slack.dev/app-manifests/configuring-apps-with-app-manifests/).
   The token can manage more than this app. Use it only in this administrator
   flow. OpenEmployee does not store it or ask for a refresh token.
5. Choose **Validate and create app**. OpenEmployee checks the reviewed
   settings and [validates the manifest](https://docs.slack.dev/reference/methods/apps.manifest.validate/)
   before [creating it](https://docs.slack.dev/reference/methods/apps.manifest.create/).
   These requests use `app_configurations:write`. The public callback
   address, signing credential and pending client secret are bound to the
   new connection. Credentials are encrypted under the installation key.

## Approve the installation

Open the Work Desk at the reviewed HTTPS origin. Select **Prepare
installation**, then **Continue to Slack**. Stay in that browser. Check the
target workspace and approve the requested permissions under company policy.
If an administrator must approve the app first, wait for that approval,
then prepare a new link. The latest link expires after ten minutes. A new
link supersedes the previous one. A different browser, expired or revoked
administrator session or restored database cannot complete an old link.

The return tab shows **Slack installation verified** on success. If it
says **Slack installation not approved**, the registration is still saved.
Prepare a new link on that registration only if you intend to continue.
**Check Slack installation** means the result is uncertain. Follow the
[recovery steps](#recovery-and-limits) before trying again.

Back in the original Work Desk tab, choose **Check installation** on the
app. This reads the saved registration without preparing another link.
If installation is verified, check the Events URL and choose **Link a
Slack channel**. The desk loads the current connection for that app,
workspace and team, even if installation finished after you opened the
desk. It leaves the employee, channel and worker for you to review.
If the connection is unavailable, verify the original app and its access,
then refresh Administration. Do not choose a same-name replacement.

The callback exchanges the one-time code using
[Slack OAuth v2](https://docs.slack.dev/authentication/installing-with-oauth/).
It checks the returned app, workspace, bot identity and exact permissions.
The bot token is encrypted for this connection and the pending client
secret is discarded. Keep request bodies, OAuth query strings, cookies
and authorization headers out of access logs at the reverse proxy.

| Selection | Bot scopes | Use |
| --- | --- | --- |
| Default | `app_mentions:read`, `commands` | Signed mentions and the `/openemployee` command |
| Private results | Also `chat:write`, `im:read`, `im:write` | Open and check the intended direct conversation before posting a reviewed result |

No history, directory or user scopes are requested. Knowledge indexing needs
a separately approved source. The app uses signed HTTPS events, not Socket
Mode. This setup is for one workspace and a nonrotating bot installation.
It does not enable company-wide deployment or token rotation.

## Connect people and work

Refresh **Chat apps**. Check that Slack shows the Events URL as verified.
If Slack sent a challenge before the signing secret was saved, use Slack's
verification retry on the generated Events URL. Do not create another app.
Invite the bot to the intended private or public channel.

Run `/openemployee connection` in the intended channel to display your
member ID and the channel ID privately. This works before mapping.
Use [Connect a conversation](chat-apps.md#connect-a-conversation) to
review and add both links. For separate changes use the displayed
connection ID in the following authenticated administrator requests.
Verify the actual person's Slack member ID and employee UUID first.
Unlike the guided flow, a new mapping here for the same Slack user or
channel replaces the old mapping.

| POST path under `/api/v1/connections/{id}` | JSON body |
| --- | --- |
| `/slack/actors` | `{"external_user":"U0123456789","employee_id":"EMPLOYEE_UUID"}` |
| `/slack/routes` | `{"channel":"C0123456789","seat_id":"WORKER_SEAT_UUID"}` |
| `/cards` (optional) | `{"desk_url":"https://desk.example.org","approvals":false}` |

The seat still checks the requester. A route does not grant assignment
permission. Chat approvals remain off until separately authorized. See
[private cards](connectors.md#private-collaboration-cards) for
`/openemployee inbox`, [rounds](team-rounds.md#ask-from-slack-or-teams)
for `/openemployee rounds`, and [delivery](connectors.md#slack-requester-results)
for the optional delivery worker. Use `/openemployee verify` for a mapped
employee's private verification challenge.

## Operator CLI and API

In a private working directory, preview without a database or a token:

```sh
openemployee chat-setup slack preview --workspace T0123456789 \
  --origin https://desk.example.org --name 'Operations Desk' > slack-plan.json
```

Optional flags: `--team-id UUID`, `--deliver-results`, `--organization-token`.
Review the saved plan and its digest. Preserve the file: another preview
allocates a different connection ID. With the local database and installation
key configured, substitute the exact reviewed digest and two private
regular files (mode 0600 or 0400):

```sh
openemployee chat-setup slack create --preview slack-plan.json \
  --confirm REVIEWED_DIGEST --token-file /private/oe-admin \
  --configuration-token-file /private/slack-config
```

Complete installation from **Chat apps**. For API clients the base path
is `/api/v1/chat-setup/slack`. Administrator `GET` lists the most recent
100 attempts. `GET /{id}` reads one local registration by its connection
UUID, including older attempts. It returns the plan (`spec`), digest,
state, app ID if known and creation time. It requires no configuration
token or installation key and makes no request to Slack. `POST /preview`
takes the plan object, including a new UUID
as `id`. `POST` to the base takes `plan`, `digest` and `configuration_token`.
Only the server-generated manifest is sent to Slack. Browser installation
starts at `POST /{id}/install`; allow Slack to return to the exact generated
`/{id}/callback` URL. Do not copy a callback URL between browsers.

## Recovery and limits

**No create request was sent** means validation stopped before creation.
There is no new receipt to look up. Check the workspace, configuration
token and manifest, then choose **Preview app** again. The desk keeps the
settings and clears the token. If Slack asks you to wait, allow at least
the displayed time before submitting again. Nothing retries automatically.

If Slack rejected creation, the desk checks that the original registration
actually says **rejected** before offering another review. Correct the
problem, then use a fresh preview and connection ID. In the API these two
cases are HTTP 409 with error codes `slack_validation_failed` and
`slack_creation_rejected` respectively. A generic conflict or a missing
response does not establish a rejection.

If the browser lost the answer to **Validate and create app**, choose
**Check creation status**. This reads the original registration by ID,
compares its saved settings and checks the reviewed digest. A matching
created app can proceed to workspace approval. If
the owner already installed it, check the event URL and use **Link a Slack
channel**. If Slack rejected the request, correct the settings before
starting another review.

If you closed the tab or the attempt is older than the latest 100, open
**Chat apps**, choose **Set up apps** if shown, then open **Slack**.
Enter the **Existing Slack connection
ID** from the original preview or the app's callback path in Slack. Choose
**Find Slack setup**. Check the workspace and app name against the original
request before proceeding. This lookup never creates an app, installs a bot
or asks for a configuration token. A missing record or failed lookup cannot
rule out creation. Check the workspace with its owner before taking any
further action. Do not submit a replacement.

If creation is pending or unconfirmed,
refresh and inspect **Your Apps** on the exact workspace. Check the app ID,
event URL and command URL there. The journal prevents another create with
that request ID or an unresolved matching workspace/name. Never rename the
app just to retry. A repeated confirmed request returns its recorded ID.
If the installation link or administrator sign-in expires while the receiver
is being saved, OpenEmployee keeps the app registration but does not enable
the bot. Slack may already have approved the installation. After a missing or
late response, choose **Check installation** and check the original app in Slack.
If the registration still says **App created**, sign in again if needed and
choose **Prepare installation** on that registration. Do not create another
app. If it says **Installation verified**, continue with the event and
conversation checks.

### Recover an app after a lost creation receipt

If you find the original app in the intended workspace, use its **Basic
Information** page to verify the app and client IDs. Check that the **same
connection UUID** from Chat apps appears in its event, command and OAuth
callbacks. Use a short-lived configuration token with
`app_configurations:read` from that workspace. With the local database
configured, run this comparison first:

```sh
openemployee chat-setup slack reconcile \
  --connection SETUP_UUID --app-id A0123456789 --client-id 123.456 \
  --token-file /private/oe-admin \
  --configuration-token-file /private/slack-config
```

This reads [the exported manifest](https://docs.slack.dev/reference/methods/apps.manifest.export/)
and compares it with the recorded request. It ignores version 1 metadata,
an explicit non-hosted default, an empty user scope list and bot scope order.
Other differences stop recovery. Check the returned review against Slack,
including the workspace, endpoint, client ID and requested scopes. The
export alone cannot verify the workspace, client ID or secrets.

To recover, repeat that command with `--confirm REVIEWED_DIGEST`,
`--client-secret-file /private/slack-client` and
`--signing-secret-file /private/slack-signing`. Use separate private
files from the same app, mode 0600 or 0400, and configure the installation
credential key. The CLI exports again and records the encrypted local
registration only if it still matches. A creation stuck in progress must
be at least five minutes old. Rejected, confirmed or installed registrations
cannot be changed here. Neither step edits or creates anything in Slack.

Complete the normal installation and signed event check. If you cannot
locate the app, leave the request unresolved and check with the workspace
owner. A failed export does not establish that the app was never created.

Qualification uses disposable PostgreSQL, a loopback Slack API and synthetic
credentials. Live workspace creation, challenge timing, app approval policies
and redirect behavior require an authorized Slack workspace.
