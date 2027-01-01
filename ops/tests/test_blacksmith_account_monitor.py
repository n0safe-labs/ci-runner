import unittest
from ops.providers.blacksmith_account_monitor import EXPECTED_ORG, evaluate_limit


class BlacksmithMonitorTests(unittest.TestCase):
    def fixture(self, *, action="block", enforced=True, configured=True, blocked=False):
        return {"org": EXPECTED_ORG, "limits": [{"group":"runners", "scope":"org", "set":configured,
            "action":action, "enforced":enforced, "usage":[{"blocked":blocked}]}]}

    def test_block_limit_not_reached_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture())["account_status"], "eligible")

    def test_enforced_block_limit_reached_is_blocked(self):
        self.assertEqual(evaluate_limit(self.fixture(blocked=True))["account_status"], "blocked")

    def test_notify_only_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture(action="notify"))["account_status"], "eligible")

    def test_no_limit_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture(configured=False))["account_status"], "eligible")

    def test_wrong_org_fails(self):
        with self.assertRaises(RuntimeError):
            evaluate_limit({"org":"someone-else", "limits":[]})

    def test_missing_limit_fails(self):
        with self.assertRaises(RuntimeError):
            evaluate_limit({"org":EXPECTED_ORG, "limits":[]})

    def test_missing_block_flag_fails(self):
        doc=self.fixture()
        doc["limits"][0]["usage"][0]["blocked"]="no"
        with self.assertRaises(RuntimeError):
            evaluate_limit(doc)


if __name__ == "__main__":
    unittest.main()
