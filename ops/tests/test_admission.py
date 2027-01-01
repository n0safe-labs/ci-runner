import unittest
from ops.admission import NoEligibleProvider, provider_passes, select_one


def snap(provider="github", available=3, status="eligible", blocking=False, infra="healthy"):
    return {
        "schema_version": 1, "provider": provider, "organization": "n0safe-labs",
        "observed_at_unix": 1000, "expires_at_unix": 1180,
        "infrastructure": {"status": infra, "source": "test"},
        "account": {"status": status, "blocking": blocking, "reason": "test"},
        "capacity": {"status": "known", "limit": 4, "reserved": 1, "available": available, "source": "lease-ledger"},
    }


class AdmissionTests(unittest.TestCase):
    def test_provider_passes_when_every_dimension_is_valid(self):
        self.assertTrue(provider_passes(snap(), now=1010, max_age=180, org="n0safe-labs", required_jobs=2))

    def test_unknown_account_is_not_eligible(self):
        self.assertFalse(provider_passes(snap(status="unknown"), now=1010, max_age=180, org="n0safe-labs", required_jobs=1))

    def test_blocked_account_is_not_eligible(self):
        self.assertFalse(provider_passes(snap(status="blocked", blocking=True), now=1010, max_age=180, org="n0safe-labs", required_jobs=1))

    def test_capacity_unknown_is_not_eligible(self):
        state = snap()
        state["capacity"]["status"] = "unknown"
        self.assertFalse(provider_passes(state, now=1010, max_age=180, org="n0safe-labs", required_jobs=1))

    def test_capacity_must_cover_workload(self):
        self.assertFalse(provider_passes(snap(available=1), now=1010, max_age=180, org="n0safe-labs", required_jobs=2))

    def test_stale_snapshot_is_not_eligible(self):
        self.assertFalse(provider_passes(snap(), now=1400, max_age=180, org="n0safe-labs", required_jobs=1))

    def test_selects_first_eligible_and_reserves_once(self):
        calls = []
        def reserve(provider, jobs):
            calls.append((provider, jobs))
            return "lease-1"
        result = select_one({"blacksmith": snap("blacksmith", available=0), "github": snap("github")},
            priority=[("blacksmith", "blacksmith-small"), ("github", "ubuntu-latest")],
            now=1010, max_age=180, organization="n0safe-labs", required_jobs=2, reserve=reserve)
        self.assertEqual((result.provider, result.runner, result.lease_id), ("github", "ubuntu-latest", "lease-1"))
        self.assertEqual(calls, [("github", 2)])

    def test_no_provider_without_capacity(self):
        with self.assertRaises(NoEligibleProvider):
            select_one({"github": snap(available=0)}, priority=[("github", "ubuntu-latest")], now=1010,
                       max_age=180, organization="n0safe-labs", required_jobs=1, reserve=lambda *_: "lease")


if __name__ == "__main__":
    unittest.main()
