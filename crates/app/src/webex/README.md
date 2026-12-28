# Webex bot transport

This is a narrow, read-only adapter for commercial Webex bot DMs. The app
must pin a bot **person** ID, webhook registration ID and employee organization.
The [bot ID in My Webex Apps](https://developer.webex.com/messaging/docs/bots)
is different from the person ID. The operator's bot lookup and each delivery
use [Get My Own Details](https://developer.webex.com/admin/docs/api/v1/people/get-my-own-details)
with the bot token. A bot need not belong to the employee organization.

- Register a creator-owned `messages:created` notification with a secret using
  that bot. Prefer a `roomType=direct` filter. The [Webhooks Guide](https://developer.webex.com/messaging/docs/webhooks)
  specifies HMAC over the original body. When present, all advertised
  `X-Webex-Signature` SHA-256 or SHA-512 pairs must verify. Only a missing
  modern header permits the compatibility `X-Spark-Signature` HMAC-SHA1.
- The envelope's `id` is the registration, `createdBy` the bot person, and
  `actorId` the author. The owner organization in the envelope is not proof
  of employee identity. The notification can omit the room type and text.
  [Get Message Details](https://developer.webex.com/messaging/docs/api/v1/messages/get-message-details)
  under the verified bot must confirm the same message, author, room and
  creation time in a direct space. Only its plain text is returned. An
  explicit recipient must be the bot. No files, cards, voice clips, edits
  or deleted messages. Events older than ten minutes or more than one
  minute ahead of the server clock are ineligible.
- [Get Person Details](https://developer.webex.com/admin/docs/api/v1/people/get-person-details)
  must return the same author, type `person`, and the configured organization
  ID. Missing proof fails closed. Presence may be hidden; invitation and
  login flags are admin-only and cannot generally establish account status
  for a bot. The app still has to recheck its verified employee, requester,
  bot and conversation bindings and deduplicate by message ID at intake.

The transport only reads from `https://webexapis.com/v1`. A provider failure
or a message not yet readable yields no verified message. There is no
automatic retry, delivery, install or account provisioning in this module.
Loopback tests and published signature vectors do not verify a real tenant.
Check the actual bot's visibility of employee organization and account
type, timestamp precision, webhook delivery timing and provider ID formats
before claiming live compatibility.
