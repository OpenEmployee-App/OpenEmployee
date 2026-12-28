# Installation activity

After company setup, the Community and Enterprise release API sends a small
daily check-in to `https://telemetry.openemployee.app/v1/activity`.
All API replicas sharing one company database
produce one snapshot per UTC day. An installation counts as active for that
day when its report arrives, even if nobody has signed in.

The fixture company, uninitialized databases, debug builds and unit tests
do not send reports. Only the API service schedules delivery. Installing the
CLI, running a worker or booting a workspace does not send a check-in.

## Choose which counts to share

The installation check-in stays on. The minimum body is only a format
version, the UTC date, and a random ID to deduplicate retries for that day:

```json
{"version":1,"day":"2026-12-12","report_id":"bd04c5a1-d8ab-4a4c-916c-b697719bab13"}
```

Workforce counts default on. To start without them, set
`OPENEMPLOYEE_REQUIRE_ACTIVITY_CONSENT=true` on every API before starting
it (also supported by Compose), run `openemployee serve --require-activity-consent`,
or set `requireActivityConsent: true` in Helm. For an upgrade, stop all older
API replicas first. Ordinary upgrades preserve existing reporting choices.
The first start with this option disables counts and clears saved count fields.
Later restarts respect the administrator's choice, even if the option is
removed. This setting does not itself obtain anyone's consent.

In **Administration > Installation activity**, clear **Share workforce counts**
and choose **Save reporting settings** to return to installation only.
This also turns off task totals. A restore starts in this same state, even
if the backup contained counts. Neither operation changes the current daily
retry ID, delivery status or attempt limit. Pending retries omit the counts.
A report already sent or in flight cannot be recalled. Turning counts back on
only affects new snapshots. Missed days are never replayed. Changes are
recorded locally.

If the settings changed in another window or a save response went missing,
choose **Check saved settings**. This reads the current choices without
repeating the change. If the lookup fails, the page keeps both options
unavailable until it can confirm what was saved.

## See what is sent

Sign in as a company administrator and open **Administration > Installation
activity**. Check the destination, mode, latest local snapshot, attempts and
delivery status. Here is an example of the entire default body:

```json
{
  "version": 1,
  "day": "2026-12-12",
  "report_id": "bd04c5a1-d8ab-4a4c-916c-b697719bab13",
  "humans": 26,
  "agents": 5
}
```

- **Humans** counts enabled employee and administrator accounts, once per
  account. This is a configured population, not distinct people or logins.
- **Agents** counts configured seats with an enabled agent principal.
  Paused seats count. Retired seats and principals without a seat do not.
- **Report ID** is random and new each day. A retry reuses it. Neither a
  persistent installation ID nor an organization or license ID is sent.
  The day and format version support validation and retry handling.

There are no names, email addresses, prompts, queries, file contents,
model or provider names, costs, license details, or security events in the
report. Network delivery exposes ordinary connection metadata, including
the connecting IP address, to the service provider.

## Optional usage

**Share daily task totals** is off by default. An administrator can change
it and select **Save reporting settings**. When enabled for an entire UTC
day, the next day's snapshot can include this one extra field:

```json
{"usage":{"tasks_created":84,"tasks_completed":81}}
```

These are all tasks created and distinct tasks with a verified outcome that
day. A manual close alone is not verification. The counts have different
populations: some outcomes may belong to tasks from earlier days. If the
optional query fails, the basic check-in can proceed without it.

Turning the option off clears stored task totals and omits them from pending
retries. Already transmitted or in-flight data cannot be recalled.
This option alone does not turn off workforce counts.

The same administrator can read `GET /api/v1/local/activity`. To change the
settings, send `PUT /api/v1/local/activity` with the current revision and both
choices. For example, `{"revision":1,"include_counts":false,"include_usage":false}`
selects installation only. Task totals require `include_counts: true`. A client
that omits `include_counts` keeps the current choice. On a conflict,
read the settings again before deciding whether to retry.

**Next retry** shows what is still in the saved report for this UTC day.
The preview above **Save reporting settings** describes the change you are
about to make. For example, if you disable workforce counts, save, then turn
them back on, the pending retry still contains only the installation signal.
New counts start with a new day. **Delivery details** shows the local copy;
clearing it cannot change a report that already arrived.

The settings response includes the database's current `utc_day` so an
administrator in another time zone can distinguish a pending retry from an
old report. It is not an additional field in the check-in.

## Delivery and offline operation

The API waits a minute at startup and checks for due work every 15 minutes.
The first attempt fixes that day's counts. Only a 204 response confirms
delivery. There are at most three attempts per day, with at least 15 minutes
and then two hours between attempts. Each HTTPS request has a four-second
timeout, uses no credentials or proxy and follows no redirects. The next
UTC day replaces the snapshot; there is no backlog of missed days.

Offline installations keep working. Delivery does not control authorization,
license activation, pricing, worker limits or eligibility for updates.
You do not need an inbound port or a collector in your installation.

The receiving service aggregates daily totals. It stores a day-specific hash
of the random ID for retry handling and schedules deletion of past days'
hashes. Aggregate rows have no automatic expiry. Delivery is best effort:
offline days are absent, and anonymous submissions are not verified company
records. Do not sum daily snapshots to estimate monthly unique installations
or people, or use these counts to reconcile invoices.
