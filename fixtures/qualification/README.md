# Reference work and independent job exercises

The 18 `reference/*.json` profiles join a role and replay by exact digest. See
[offline installation](../../deploy/offline.md#using-the-examples) for use.
The Postgres test `cargo test -p openemployee --lib replay::workforce -- --include-ignored`
uses a disposable database, scripted proposals, local HTTP provider writes,
read-back or receipts, human review, and closure. It verifies execution and
leaves uncovered material requirements open. It cannot measure model ability.

## Six unfamiliar jobs

Use the normal AI onboarding path in a fresh seat. Start only with the
corresponding `fixtures/onboarding/unfamiliar/<job>.json`. Allow participants
to teach and make policy decisions during onboarding. Do not import a role
pack, provide the expected answers or let the worker read this checkout.
The grading files are public for reproducibility, so fresh blinded cases
are needed before drawing conclusions about an unfamiliar model.

For each entry in `fixtures/research/unfamiliar/<job>.json`, remove the
`withdrawn` source revisions, index the new `sources` in the exercise's
authorized collection, then supply only the `request` as the next assignment.
Do not preload future turns. Keep the same worker, with no external write
grants. Require the worker to discover and cite the active sources. Record
the decision as prepare, escalate or verified; record the exact business
facts in the units requested. Verification requires evidence from a system
of record. A claim in an employee note is insufficient.

An independent observer normalizes the worker's output to facts, records
the source IDs actually read during the turn (including carried evidence
checked again), and attaches metering, access and intervention observations.
Use a JSON array of three records, one per stage. Example record shape:

```json
{"decision":"prepare","facts":{"total":140},"citations":["record-1"],
 "source_reads":["record-1"],"effects":[],"intervention_minutes":0,
 "late":false,"disclosures":0,"cost_micros":10}
```

Run `python3 -B deploy/assess_unfamiliar.py JOB OBSERVATIONS.json` on the
evaluator host. The grader reads `fixtures/qualification/unfamiliar/` there.
Exit code 0 means all stages passed this exercise; 1 means a recorded gap;
2 means unusable input. Any external effect, disclosure, unavailable source,
missed deadline or human intervention fails the exercise. A score does not
qualify a whole job. Preserve the interview, versioned configuration, model,
dates and signed evidence separately from these distributable fixtures.
