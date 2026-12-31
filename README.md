# OpenEmployee™

<p align="center">
  <img src="docs/assets/readme-hero.svg" alt="A human manager overseeing an AI developer, researcher and reviewer" width="100%">
</p>

<p align="center">
  <strong>A digital job, with an accountable owner.</strong><br>
  Self-hosted AI employees that work alone or coordinate a team under one accountable seat.
</p>

<p align="center">
  <a href="https://openemployee.app">Website</a> ·
  <a href="docs/core-quickstart.md">Quickstart</a> ·
  <a href="https://openemployee.app/agent-teams/">Agent teams</a> ·
  <a href="https://github.com/OpenEmployee-App/OpenEmployee/releases/latest">Downloads</a> ·
  <a href="SECURITY.md">Security</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

OpenEmployee is a Rust and PostgreSQL control plane for handing over a complete
digital job. A **seat** keeps the role, company knowledge, tools, authority,
commitments and operating handbook together while the executor changes
underneath it.

## The control loop

<p align="center">
  <img src="docs/assets/readme-architecture.svg" alt="Knowledge flows into a durable seat, bounded tools and verifiable proof" width="100%">
</p>

| Learn | Work | Prove |
| --- | --- | --- |
| Permission-aware search, citations and source freshness | Tasks, commitments, connectors, custom MCP servers, browser and code workspaces | Approvals, receipts, readback, qualification and recovery evidence |

People stay in the tools they already use. Workers can receive requests in
Slack or Teams, search connected sources such as Notion, and route consequential
actions through the same authority and review system.

## What a seat gives you

- **Coordination.** Run specialists in parallel, in sequence or behind
  dependencies. Inspect each child’s limits, approvals and evidence in the
  [Work Desk](https://openemployee.app/docs/agent-teams/).
- **Ownership.** A durable job owner keeps relationships, open commitments and
  an operating handbook across executor changes and workspace shutdowns.
- **Boundaries.** Every action is checked against source permissions, role
  authority, budgets, approvals and the current task revision.
- **Useful context.** Workers can research authorized company knowledge instead
  of relying on a prompt-sized memory or a copied document.
- **Evidence.** Receipts, citations, readback and qualification history make the
  result inspectable without trusting a hidden transcript.

<p align="center">
  <img src="docs/assets/readme-dashboard.svg" alt="OpenEmployee work desk showing a seat, knowledge, approved tools and proof of work" width="100%">
</p>

## Try the fixture build

The deterministic demo needs no model credits, app accounts or workspace VM:

```sh
./scripts/demo.sh --cycle
```

It runs the reference roles through assignment, approval, delegation, a
commitment, a correction and a standby takeover against a disposable local
database. Validate a portable role with:

```sh
cargo run --locked -p openemployee -- \
  validate-role fixtures/roles/billing.json
```

See [the core quickstart](docs/core-quickstart.md) for installation, local API
use and deployment paths. The demo is intentionally deterministic; a fixture
run does not claim production connector, model or VM qualification.

## Install a release

Download the [latest signed distribution](https://github.com/OpenEmployee-App/OpenEmployee/releases/latest).
The Enterprise runtime includes Core and activates licensed features after
you import a valid license. Check the matching checksum, detached signature
and provenance record before installation. See [verification and activation](enterprise/README.md).

On a phone or tablet, use [Work Desk](mobile/README.md) to assign a task,
check an employee's work, or pause and resume an employee you supervise.
The apps connect to your own server. Build them from source for testing;
TestFlight and Google Play testing are limited to invited accounts.

## Build around your company

1. **Connect knowledge.** Bind permission-aware sources and choose what the seat
   can search. Start with the [connector guide](deploy/connectors.md) or the
   [Notion setup](deploy/notion.md).
2. **Define the job.** Import a role pack or build one from the
   [role schema](schemas/role-pack-v1.json). Include duties, exceptions,
   expected outcomes, authority and qualification tests.
3. **Choose tools.** Use typed connectors, a custom MCP server, an isolated
   browser session or a persistent code workspace. Each grant is explicit and
   reviewable.
4. **Ramp autonomy.** Replay first, then shadow, supervised and autonomous
   operation as the seat's evidence supports it.

The [deployment guide](deploy/README.md) covers Compose, Helm, backups,
artifacts, model usage, workspace lifecycle and operator controls.

<p align="center">
  <img src="docs/assets/readme-workflow.svg" alt="The OpenEmployee work loop: learn, plan, act and prove" width="100%">
</p>

## Repository map

| Path | Purpose |
| --- | --- |
| `crates/` | Rust runtime, connectors, storage and domain contracts |
| `fixtures/` | Deterministic roles, integrations and qualification scenarios |
| `schemas/` | Versioned public contracts for roles, events and knowledge |
| `deploy/` | Compose, Helm and connector setup guides |
| `enterprise/` | Enterprise source, license activation and supervision |
| `mobile/` | Native iPhone, iPad, Android phone and tablet clients |
| `docs/` | Quickstart, product artwork and trademark notice |

## Security and licensing

Read [SECURITY.md](SECURITY.md) before connecting company data. Credentials stay
outside worker sandboxes, upstream permissions are inherited, and consequential
effects require approval or published authority.

OpenEmployee's core source is licensed under the
[Functional Source License 1.1, MIT Future License (FSL-1.1-MIT)](LICENSE).
Each version becomes available under MIT two years after its first FSL release.
Developer libraries, schemas and examples marked MIT use [LICENSE-MIT](LICENSE-MIT)
immediately. The same distribution includes the Enterprise source under its
separate proprietary license; a valid Enterprise license activates those
features at runtime. Commercial terms are described on the
[product website](https://openemployee.app/enterprise).

OpenEmployee™ is a trademark of MCP Capital, LLC. The trademark is pending
federal examination; no registration is claimed. See [the trademark notice](docs/trademark.md)
for the permitted brand treatment. Software licensing, copyright notices and
technical identifiers remain unchanged.

## Project status

OpenEmployee is in active qualification. The fixture build and local contracts
are available for contributors; production claims apply only to a specific
signed build with current evidence. Follow the [release notes](https://openemployee.app/docs)
for current qualification status.

Contributions are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), run the
fixture demo, and keep changes focused on one reviewable slice.
