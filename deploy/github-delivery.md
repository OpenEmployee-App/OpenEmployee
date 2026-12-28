# Verify GitHub and GitLab delivery

Use the provider-specific credential and grant for each task. See
[GitLab merge requests](#gitlab-merge-requests) for GitLab.com and
self-managed GitLab.

## GitHub.com pull requests

Use `github_delivery` when a worker follows an existing pull request through
reviews, CI and a merge performed in GitHub. This preset only reads. It
doesn't open, edit, approve, merge or deploy a change. It is separate from
the `github_issues` tracker and knowledge sources. For write operations
or a hosted coding agent, see the [company adapter](README.md#change-delivery-and-hosted-coding-agents).

For one change through verified merge, follow **Set up the binding** below.
To keep a private queue of policy and source reviews across the repository,
set up a watch instead. Both paths use the same read credential and evidence
rules.

## Watch incoming pull requests

An administrator authorizes one seat and repository watch. For each open PR,
the watch checks the current source diff with the seat's primary model and
shows a private security report in OpenEmployee. The policy check still uses
the configured target branch, workflow digest, required checks and approval
floor. Diff analysis also runs for draft, fork and other-target PRs when the
base repository belongs to this watch. It cannot post a comment, approve,
merge or deploy. A report is model-assisted evidence, not a security
guarantee, branch-protection rule or proof that a change shipped.

1. Create the read-only `github_delivery` connection in steps 1 and 2 below.
   Deploy the Security Engineer or another role with
   `governance.pull.review` on the same team. Use an active supervised or
   autonomous seat with an enabled primary model and sufficient seat and
   company budget. Company controls and the model's data rule must allow
   `model.security_review`, `github.pull.diff`, and the watch's
   `connection.<id>` source. The policy queue also needs
   `development.change.read` and `governance.pull.review` without
   case-by-case review. Do not enable code egress to an endpoint that is not
   approved for this repository's data.
2. Open **Pull requests > Watch a repository** as an administrator. Select
   the seat and connection. Enter the repository's GitHub `node_id`
   (not the numeric repository ID), target branch, workflow path and
   approved SHA-256 of its bytes. Set 1-100 independent approvals and
   1-32 distinct checks. Include at least one Actions job. Use the trusted
   producer IDs described below.
3. Enter a new, independent webhook secret (32-256 printable ASCII
   characters without spaces). Keep it in the company secret manager.
   It is encrypted at rest and never returned by the API. Enable the
   watch, expand **Connection and review policy**, and copy the webhook
   path. Keep the normal executor running with the configured credential key.
4. In the same GitHub repository configure an HTTPS webhook at the
   installation origin plus that path, with the same secret and
   `application/json`. Subscribe to `pull_request`, `pull_request_review`,
   `pull_request_review_thread`, `check_run`, `check_suite` and `status`.
   Preserve the raw body and GitHub headers. Verify the signed ping. A
   delivery only schedules a read; no verdict comes from the webhook.
5. Select **Import open PRs**, then **Import next page** until complete.
   This covers work opened before setup. The live list can change during
   pagination. Repeat after delivery gaps or a changing list. Each PR has
   one current row. **Refresh reviews** reads local results only.

Administrators and the seat team's owners and reviewers can see the
queue. Administrator reads are logged. Open **Inspect evidence** for the
current check results, workflow digest, approvals and unresolved threads.
The **Security review** panel contains findings tied to the same current
head. OpenEmployee retains the structured report, not the source diff. Each
model call is metered and charged against the worker and company limits.
The reader checks the REST identity, collects GraphQL evidence, then
confirms the PR is still open on that head. New notices invalidate earlier
proof. If an older notice arrives late, the current head needs a second
inspection. A policy pass expires after five minutes. Pending or failed
policy evidence does not hide the security report. **Last checked** refers
to GitHub. **Reviewed** is when the worker completed the report for that
commit. If the check expires or GitHub cannot confirm the latest commit,
the desk marks the earlier result **Last known report**. A mismatched
commit, missing review time or incomplete list of findings requires a
recheck. **No findings** requires an explicit empty result list.

**Draft** means the author has not marked the PR ready. Its report can
already be available; the draft itself cannot pass the delivery check.
The desk distinguishes **Incomplete input** (for example, an omitted
patch) from **Incomplete response**. Both require manual review. A
partial or oversized saved report is withheld even after an upgrade.
**Source policy** means an applicable processing rule prevents the
review. **Budget limit** means the call could not be reserved.

In the expanded report, administrators and owners of the reviewing
team can see the number of calls, known cost and amount reserved across
attempts on that exact watch, pull request and commit. The cost includes
identified estimates; unpriced calls are counted separately. Reserved
funds are a ceiling, not a charge. An unpriced call is not a free call.
A team reviewer without ownership sees the report without those amounts.

Diff ingestion is
all-or-nothing: it stops for a missing patch, unsupported file, more than 300
files or more than 256 KiB of patches and marks the source review for manual
handling. If the model, source policy or budget is unavailable, the UI says
so. Changed heads invalidate prior results. Findings must point into lines
present in the reviewed patch. A complete report still does not prove that no
vulnerability exists. Forks, other targets and unsupported policy evidence
may need manual policy review even when their security report completed.

### Watch API and recovery

Use the authenticated endpoints below the normal `/api/v1` prefix.
The [runtime contracts](../schemas/runtime-v1.json) describe the payloads.

| Request | Purpose |
| --- | --- |
| `GET /pull-watches` | List visible watches. Administrators also see candidate seats and connections. |
| `POST /pull-watches` | Submit `PullWatchCreate` with a fresh `Idempotency-Key`. A lost response can be recovered with exactly the same request and key (201, then 200). |
| `POST /pull-watches/{id}/backfill` | Submit `{"revision":1,"page":1}` at the current revision. Use a new key per page, reusing it for retries. Follow `next` until null. A full 50-item page may be followed by an empty one. |
| `GET /pull-watches/{id}` | Inspect up to 50 PRs in descending order. Pass the returned `next` as `?before=NUMBER` to continue. |
| `DELETE /pull-watches/{id}?revision=REVISION` | Revoke the watch, remove the signing secret and invalidate in-flight results. |

Only GitHub uses `POST /api/v1/ingress/github/pulls/{id}`. It requires
`X-Hub-Signature-256`, `X-GitHub-Delivery` and `X-GitHub-Event`. Requests
are limited to 2 MiB. Expect 202 for a newly recorded event or 204 for an
identical retry. Reusing the delivery ID with different content is an error.

**Rate limited** on a metadata check uses the later of the retry window
and the normal backoff, up to 24 hours. **Access refused** stops automatic
retries and hides the prior report. Check the repository grant before
importing open PRs again. Provider outages retry with backoff. If **Next check** is absent on an
unavailable review, fix the connection and import open PRs again or
redeliver missing notices. Pausing the seat stops inspection. An inactive
grant suppresses prior evidence. To rotate a secret, change the approved
policy or recover from a paused restore, revoke the old watch and configure
a new one. Replace the GitHub webhook URL and secret, then import open PRs.
Back up the credential key with the installation.

The watch tests use loopback HTTP and PostgreSQL. Verify actual webhook
subscriptions, identity, repository rules and rate limits on an authorized
GitHub.com repository before relying on this workflow.

## Set up the binding

1. Select a company-owned credential that can read **only the approved
   repository**, including its pull requests and review threads, contents,
   Actions, Checks, commit statuses and applied branch rules. Metadata access
   is also needed. Verify read access to the [REST pull request](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request)
   and [GraphQL fields](../crates/app/src/execute/github.graphql) with the
   actual identity. The executor uses a bearer token; it does not install
   a GitHub App or issue, refresh or renew its credentials.
2. As an administrator, use `POST /api/v1/connections/preset` with
   `preset: "github_delivery"`, a label, the approved team ID, a credential,
   and `endpoint: "https://api.github.com/repos/Example/books"`. Use the
   repository's canonical name and case. Only GitHub.com and local
   loopback fixtures are supported. Store the token using the normal
   encrypted connection flow. Revoke and replace the connection to rotate it.
3. Grant one numeric pull request to the team with
   `POST /api/v1/bindings`. Replace these example IDs:

```json
{
  "team_id": "00000000-0000-4000-8000-000000000001",
  "grant": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "capability": "development.change.read",
    "resource": "17",
    "include_children": false
  }
}
```

Select this binding when deploying the Software Developer or another role
with the read capability. The model and company rules must permit
`connection.<connection UUID without hyphens>`. Choose a queued or waiting
task on the active supervised or autonomous seat. In **Engineering & delivery
> Set delivery rules**, select the approved pull request. The repository is
fixed by its connection. Pin a target branch, the SHA-256 of the exact
reviewed workflow file bytes, a minimum review count and all required
checks. Use names as GitHub reports them, including any matrix suffixes.

Set **Actions job** to the job's exact name and the trusted GitHub App's
numeric database ID, not its installation ID. For a **Commit status**, use
the context name and the trusted creator's GraphQL node ID, not a username.
Verify these IDs independently with the repository owner before binding.
At least one Actions job is required. All configured jobs must use the
same workflow. You can require extra checks beyond GitHub's branch rules.

Example API equivalent for `POST /api/v1/tasks/{task}/delivery`:

```json
{
  "revision": 1,
  "previous": null,
  "policy": {
    "connection": "00000000-0000-4000-8000-000000000002",
    "change": "17",
    "repository": "Example/books",
    "target": "main",
    "ci_config_sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    "minimum_approvals": 1,
    "merge": "human",
    "github": {
      "workflow": ".github/workflows/test.yml",
      "checks": [
        {"kind": "workflow", "name": "test", "app_id": 15368},
        {"kind": "status", "name": "release / signoff", "creator_id": "U_12"}
      ]
    }
  }
}
```

Use the current task revision, real producer IDs and a real digest. On
replacement, set `previous` to the existing binding ID. Replacing rules
requires fresh evidence. You cannot change the binding during a pending,
dispatching or uncertain effect.

## What the worker verifies

The executor first reads `GET /repos/OWNER/REPO/pulls/17` (REST version
`2022-11-28`). It checks the base and head repository IDs and names, pull
number, target branch, head SHA and merge state. An open pull request's
temporary test merge does not count. The second request is a fixed
[GraphQL query](https://docs.github.com/en/graphql/reference/objects)
against the same origin. Workers cannot provide query documents, URLs or
repository paths. The broker rechecks authorization before both calls and
before returning the result. No database transaction spans network I/O.

The read must agree on the repository and pull identities, exact head,
target branch, merge state and revision. The reader obtains the head's
tree and hashes the complete UTF-8 workflow file at that commit. It checks:

- **CI:** an overall successful rollup, all configured jobs and statuses,
  the required names in branch protection and active status rules, and
  every other context marked required by GitHub. A job must have completed
  successfully for the current head under the selected App. GitHub's run
  record must identify the exact workflow path and immutable head revision.
  Only `push` and `pull_request` runs qualify. A status needs success from
  its pinned creator. Pending, skipped, missing or misattributed checks
  do not pass. Additional required contexts need an explicit binding.
- **Reviews:** the greater of the administrator's minimum and the reported
  branch minimum. Only the latest opinionated review per writer counts,
  and only for a user other than the author who approved the exact head.
  GitHub must report `APPROVED`; a null decision is not authorization.
  No outstanding requests for changes or unresolved threads are allowed.
- **Merge:** the pull must be merged and the exact merged revision must
  equal the target branch tip or be behind it. GitHub must identify both
  revisions in its comparison. A closed, unmerged pull is not delivery.

The read receipt is a projection. It contains Git identifiers, a digest
of the check results, the observed workflow hash, check IDs and outcomes,
review totals, target tip and merge evidence. The reader discards PR
text and workflow contents. A verified **read** may show outstanding
checks. Only a complete read cited by the worker can support a delivery
outcome. The normal five-minute freshness window, later-work invalidation,
reviewer access checks and final human verification still apply.

## Boundaries and troubleshooting

This path handles same-repository pull requests on GitHub.com with one
workflow and 1-32 configured checks. Each connection of reviews, threads,
status contexts or active rules must fit one complete page of at most
100 nodes. The maximum response is 1 MiB per request; the workflow limit
is 256,000 bytes. No link returned by GitHub is followed. Forks, GitHub
Enterprise Server, merge queues, required organization workflows, test
merges, missing workflow provenance and unsupported comparisons cannot
establish delivery here.

Check **Engineering & delivery** for blocked checks and the review count.
If the read itself is denied, inconsistent, truncated or incomplete, the
executor holds the task without issuing a receipt. Inspect the connection,
GitHub permissions, token expiry, current grant, pull and provider limits.
Resolve the issue and authorize a new read; do not edit receipt evidence.
An operator refreshing the desk only reads local state.

The loopback fixtures in `crates/app/src/execute/jobs/tests/github_delivery.rs`
use synthetic credentials, a scripted model and disposable PostgreSQL.
The static query was validated against GitHub's [published schema](https://docs.github.com/public/fpt/schema.docs.graphql).
No live repository is qualified. Before relying on this workflow, test the
actual identity, rule visibility, run-file URLs, checks, review behavior
after merge and branch comparison in an authorized repository.

## GitLab merge requests

Use `gitlab_delivery` for a **same-project merge request** on GitLab.com
or an approved self-managed GitLab installation at the root of its HTTPS
origin. A human merges externally. This is a separate connection from the
`gitlab` issue assignment preset. No repository write operation is available.

### Bind one project and merge request

1. Select a dedicated project-scoped bearer credential with
   [read API access](https://docs.gitlab.com/api/rest/authentication/).
   The identity must see the source repository, merge request, timestamps
   and applicable approval rules, discussions, pipeline jobs, statuses,
   static CI lint and pipeline metadata in GraphQL. Verify the actual role
   at the provider; a token scope alone does not prove visibility.
2. As company admin, send `POST /api/v1/connections/preset` with
   `preset: "gitlab_delivery"`, label, team ID, credential and
   `endpoint: "https://gitlab.com/api/v4/projects/42"`. Use the actual
   GitLab origin and numeric project ID. A self-managed origin must serve
   both `/api/v4` and `/api/graphql` with the same credential and valid
   TLS. The executor never follows redirects, pagination URLs or web URLs
   returned by GitLab. HTTP is reserved for local loopback tests.
3. Use the read binding example above with this connection and `resource`
   set to the project-local merge request IID as a decimal string, e.g.
   `"11"` for `company/bookkeeping!11`. Do not use the global MR ID.
   Select that binding for the seat. Model policy must allow this connection.
4. In **Engineering & delivery > Set delivery rules**, choose the change,
   enter the exact namespace/project path, target branch, and lowercase
   SHA-256 of the reviewed root `.gitlab-ci.yml` file. Add 1-100 trusted
   GitLab reviewer IDs and a positive minimum no larger than that list.
   Provide every expected job name and trusted numeric runner ID (1-32
   jobs). Use dedicated runners whose identity the company has verified.

Example for `POST /api/v1/tasks/{task}/delivery` (substitute actual IDs,
current revision, digest and rules):

```json
{
  "revision": 1,
  "previous": null,
  "policy": {
    "connection": "00000000-0000-4000-8000-000000000003",
    "change": "11",
    "repository": "company/bookkeeping",
    "target": "release/main",
    "ci_config_sha256": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    "minimum_approvals": 1,
    "merge": "human",
    "gitlab": {
      "project": "42",
      "reviewers": [12, 15],
      "jobs": [{"name": "verify", "runner_id": 88}]
    }
  }
}
```

### GitLab proof and limitations

All requests are GETs. The broker reapplies current authority before each
request and rechecks the binding before returning evidence. The reader
repeats the merge request, target, pipeline, discussion and approval reads
to detect changes. It stores a bounded receipt with object IDs, configuration
digest, pipeline and job evidence, counts and blockers. It discards file
contents, commit messages, discussion text and user profiles.

- **Revision.** Match the [merge request](https://docs.gitlab.com/api/merge_requests/),
  project, source commit, current diff version and target branch. Rebuild
  the Git SHA-1 root tree ID from a complete listing. Check the root
  [CI file](https://docs.gitlab.com/api/repository_files/) against the tree's
  blob ID, provider hash, observed SHA-256 and the administrator's digest.
- **CI.** Require a [detached MR pipeline](https://docs.gitlab.com/ci/pipelines/merge_request_pipelines/)
  on `refs/merge-requests/<iid>/head` at that commit. Inspect the project
  configuration path and pipeline source, type and job count via a fixed
  [GraphQL query](https://docs.gitlab.com/api/graphql/reference/objects/#pipeline).
  Require repository configuration and a successful
  [static lint](https://docs.gitlab.com/api/lint/) with no includes. Each
  [current job](https://docs.gitlab.com/api/jobs/#list-all-jobs-by-pipeline)
  needs an exact pipeline, allowed runner and matching
  [commit status](https://docs.gitlab.com/api/commits/#list-commit-statuses).
  An extra external status, skipped or optional job, child pipeline,
  pending work or untrusted source cannot verify CI.
- **Review.** The [approval summary](https://docs.gitlab.com/api/merge_request_approvals/)
  must identify the MR, its revision timestamp and applicable requirements.
  Count distinct active, unlocked, named non-author reviewers who approved
  after GitLab created the latest diff and no later than the merge. If
  rules apply, their details must be visible, unmodified and satisfied
  by eligible current votes. The worker checks all
  [resolvable discussions](https://docs.gitlab.com/api/discussions/#merge-requests).
- **Merge.** Accept a direct fast-forward or a two-parent merge retaining
  the reviewed head. Require the [merge base](https://docs.gitlab.com/api/repositories/#get-merge-base)
  between the reported merge commit and current target tip to equal the
  merge commit. Squash, forks, merge trains and merged-result pipelines
  are outside this read path.

Each response is capped at 1 MiB. The CI file is capped at 256,000 bytes.
Lists must fit one page of 100 with explicit page, page size and empty
next-page header. Totals, if present, must agree. Missing pagination
proof, permission errors, partial GraphQL responses, unavailable approval
details and conflicting records hold the task. Some GitLab editions omit
approval fields or restrict rule details by subscription. GitLab Community
Edition's reduced approvals response cannot establish this proof. No
OpenEmployee Enterprise entitlement is required.

The loopback scenarios in `crates/app/src/execute/jobs/tests/gitlab_delivery.rs`
exercise a scripted worker and disposable PostgreSQL. Live GitLab.com
and self-managed versions remain unqualified. Check the exact deployment's
approval fields, pagination headers, pipeline type, GraphQL support and
CI permissions before relying on the verifier.
