# Connect Google Chat through a Workspace add-on

This operator command stages an **initial, disabled** Google Chat configuration
in a dedicated Cloud project. You can use the OpenEmployee receiver or your
own [Workspace add-on HTTPS handler](https://developers.google.com/workspace/add-ons/guides/alternate-runtimes).
The OpenEmployee receiver accepts plain text from a verified company
employee in a direct conversation with the bot.

It cannot create the project, deploy or test the handler, configure standalone
Chat apps, publish a Marketplace listing, enable the app, install it in a
space or authorize a worker. Use the [Google configuration guide](https://developers.google.com/workspace/chat/configure-chat-api)
for other app types and existing configurations.

## Register the local receiver

1. In **Administration > Chat apps**, choose **Set up apps** if shown,
   then **Google Chat**. Enter the display
   name, Cloud project number, Chat domain ID and canonical public HTTPS
   origin of the Work Desk. Choose the team that can receive work.
   The domain ID is the opaque `domainId` on the organization's
   [Chat user](https://developers.google.com/workspace/chat/api/reference/rest/v1/User).
   Verify it through authorized Workspace records. Do not substitute an
   email suffix or a Directory customer ID.
2. Select **Review Google Chat connection**. Confirm the project,
   domain, team, Google service account and full callback. **Register
   Google Chat connection** creates only the local binding. A second
   connection cannot take the same project. Do not reuse another app's URL.
3. If the reply is missing, choose **Check Google Chat connection**.
   This reads the original connection without registering another one.
   If the settings differ, ask the company admin to check the saved receiver.
   If no active connection is found, check the project first; **Review
   original settings** keeps the same ID. Editing the form starts a new review.
4. The desk selects the saved receiver under **Connect a conversation**.
   Pass its exact URL as `--addon-endpoint` below. It is
   `https://desk.example.org/api/v1/ingress/google-chat/CONNECTION_UUID`
   on the example site. Preserve the HTTPS Authorization header through
   the reverse proxy; exclude authorization headers and request bodies
   from request logs.

For API setup, an administrator posts `id` (a new UUID), `label`,
`project_number` (a string), `domain_id`, `origin` and optional `team_id`
to `/api/v1/chat-setup/google/preview`. Review `review.plan`,
`review.audience` and `review.service_account`. Submit `plan` and the
returned `digest` to `/api/v1/chat-setup/google`. After an uncertain save,
an administrator can read `GET /api/v1/chat-setup/google/{id}`. Verify
that both `connection` and `digest` match the review. A 404 means no
active intake-only receiver was found for that ID; it cannot prove the
original request failed. This check does not verify Google consent,
installation, employee links or message delivery.

## Preview offline

Replace these public values with the numeric project **number**, app name
(3-25 characters), description (1-40 characters) and canonical HTTPS URL.
Use a DNS name on the normal HTTPS port and a simple path. No credentials,
query, fragment, URL-encoded path or secrets in these arguments: the preview
prints the complete proposed body.

```sh
openemployee chat-setup google \
  --project-number 123456789012 \
  --display-name "Queue Desk" \
  --description "Private reviewer workspace" \
  --addon-endpoint https://chat.example.org/workspace
```

The default reads no credential and makes no network request. Inspect the
callback owner, project, name, description, `DISABLED` state and update mask.
The `apply_sha256` covers the method, one space, the exact URL including
the mask, a newline, then the compact JSON body with sorted keys. Review
the output before using that digest; do not pipe it directly into apply.

## Check, stage and verify

1. Enable the Google Workspace add-ons API (`gsuiteaddons.googleapis.com`).
   Use a human OAuth 2.0 access token with
   `https://www.googleapis.com/auth/cloud-platform`. The operator needs
   `gsuiteaddons.chatAppConfigs.get`, `gsuiteaddons.chatAppConfigs.update`,
   `chat.bots.get` and `chat.bots.update` on this project. A Get-only
   check can instead use `cloud-platform.read-only` and the two get
   permissions. Google verifies the user and grants. Service accounts are
   unsupported for these configuration calls.
2. Have your credential tool write the raw short-lived token to a private
   regular file outside the checkout, mode `0600` or `0400`. No symlink,
   hard link, JSON, `Bearer` prefix or refresh token. Add
   `--check --user-access-token-file /private/google-user-token` to the
   preview command. This reads the [FULL view](https://developers.google.com/workspace/add-ons/reference/rest/v1/projects.chatAppConfig/get)
   and reports `empty`, `already_staged` or `different_configuration`
   without printing the remote settings.
3. Reserve an exclusive setup window. The [PATCH API](https://developers.google.com/workspace/add-ons/reference/rest/v1/projects.chatAppConfig/patch)
   documents no ETag condition. A concurrent edit between read and write
   could be replaced, including lists under `interactiveFeatureConfig`.
   If you cannot exclude concurrent changes, stop at the read-only check.
4. Only for an empty configuration, replace `--check` with
   `--apply-sha256 REVIEWED_DIGEST`, retaining the file argument and all
   four original inputs. The command reads again and sends at most one
   PATCH, only for an empty object or the matching resource name alone.
   It sets `displayName`, `description`, `state` and
   `interactiveFeatureConfig` with a single `commonUrl`. No redirects,
   automatic retries, environment proxies or calls to the handler.
5. A separate FULL read checks the disabled state, metadata, endpoint and
   absence of commands, link patterns, testers and multiuser access.
   `staged_verified` means the PATCH returned 200 and the read matched.
   `staged_observed_after_unconfirmed_patch` means the read matched but
   the PATCH response did not establish success. Neither proves who made
   the change. `already_staged` means no write. If unconfirmed, use
   `--check` and reconcile in Google Cloud before attempting another
   write. Remove the temporary token through your credential tool.

## Activate and check a direct request

After the first save, compare the service account in Google Cloud's
Connection settings with the account from the local review. It should be
`service-PROJECT_NUMBER@gcp-sa-gsuiteaddons.iam.gserviceaccount.com`.
OpenEmployee checks [the Google-issued ID token](https://developers.google.com/workspace/chat/verify-requests-from-chat)
against that account and the exact HTTPS endpoint. Project-number audiences
and the shared address for standalone bots do not apply. Allow the service
to load Google's public signing keys from `www.googleapis.com`.

Limit visibility to approved test users and activate separately in Google
Cloud. To retrieve your own IDs in the bot DM, send exactly
`openemployee connection`. This setup query works before mapping and
creates no task. Use [Connect a conversation](chat-apps.md#connect-a-conversation)
with the actual [numeric user resource](https://developers.google.com/workspace/chat/identify-reference-users)
and the direct `spaces/ID` from the authorized Chat records. The employee
must already be allowed to request work from this worker. Each bot DM is
bound to one person and worker. The connection has no personal
OAuth, Google search, delivery or approval rights.

Test an unlinked person and a linked person. Only a fresh plain-text
[message event](https://developers.google.com/workspace/add-ons/concepts/event-objects#chat-event-object)
from a human in the configured domain and a confirmed single-user bot DM
can queue a task. A join, group message, attachment, card, annotated
message or command is not supported. OpenEmployee returns **Request
received.** after the transaction commits. Check the worker and requester
in the Work Desk. Retries with the same message name and content do not
create a second task. A changed message conflicts with the first receipt.
The response never includes task content or proof.

Tests use synthetic Google claims, ephemeral signing keys, loopback HTTP
and disposable PostgreSQL. Installation, actual event payloads, consent,
service account provisioning and reply rendering need an authorized
Workspace tenant.
