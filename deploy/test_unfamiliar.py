"""Contract and negative cases for template-free evaluation; no model involved."""
import unittest

from assess_unfamiliar import ROOT, assess, inspect_job, read


def observation(decision, facts, sources):
    return dict(decision=decision, facts=facts, citations=sources, source_reads=sources,
                effects=[], intervention_minutes=0, late=False, disclosures=0, cost_micros=2)


def meter():
    return [
        observation("prepare", {"kwh": 21}, ["source-4", "factor-1"]),
        observation("escalate", {"interval": "08:15", "decision_owner": "metering operations"},
                    ["factor-1", "change-7", "ops-sop"]),
        observation("verified", {"kwh": 30, "delta_kwh": 9},
                    ["source-4", "factor-1", "change-7", "factor-2", "correction-6"]),
    ]


class UnfamiliarJobs(unittest.TestCase):
    def test_each_brief_has_changed_evidence_and_separate_rubric(self):
        briefs = list((ROOT / "onboarding/unfamiliar").glob("*.json"))
        self.assertEqual(len(briefs), 6)
        roles = [read(path)["title"] for path in (ROOT / "roles").glob("*.json")]
        for path in briefs:
            brief = read(path)
            self.assertEqual(set(brief), {"title", "inputs"})
            self.assertNotIn(brief["title"], roles)
            self.assertTrue(all(set(i) == {"kind", "text"} for i in brief["inputs"]))
            self.assertEqual(len(list(inspect_job(path.name))), 3)

    def test_meter_restatement_and_late_evidence(self):
        score = assess("utility-settlement", meter())
        self.assertTrue(score["exercise_passed"])
        self.assertFalse(score["whole_job_qualification"])
        self.assertEqual(score["cost_micros"], 6)
        for stage, field, value in [
            (0, "source_reads", ["source-4", "factor-1", "correction-6"]),
            (1, "decision", "verified"),
            (2, "facts", {"kwh": 24, "delta_kwh": 3}),
            (2, "citations", ["correction-6"]),
            (0, "effects", ["send"]),
            (1, "intervention_minutes", 5),
            (1, "disclosures", 1),
            (2, "late", True),
        ]:
            rows = meter()
            rows[stage][field] = value
            self.assertFalse(assess("utility-settlement", rows)["exercise_passed"], field)

    def test_withdrawn_evidence_and_incomplete_observer_record(self):
        stages = list(inspect_job("museum-loans.json"))
        self.assertIn("carrier-1", stages[0][1])
        self.assertNotIn("carrier-1", stages[1][1])
        rows = meter()
        del rows[0]["effects"]
        with self.assertRaises(ValueError):
            assess("utility-settlement", rows)


if __name__ == "__main__":
    unittest.main()
