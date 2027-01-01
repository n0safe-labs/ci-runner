import unittest
from router.ops.blacksmith_account_monitor import EXPECTED_ORG, evaluate_limit


class RepoBlacksmithMonitorTests(unittest.TestCase):
    def fixture(self, *, action="block", enforced=True, configured=True, blocked=False):
        return {
            "org": EXPECTED_ORG,
            "limits": [
                {
                    "group": "runners",
                    "scope": "org",
                    "set": configured,
                    "action": action,
                    "enforced": enforced,
                    "usage": [{"blocked": blocked}],
                }
            ],
        }

    def test_block_limit_not_reached_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture())["account_status"], "eligible")

    def test_enforced_block_limit_reached_is_blocked(self):
        self.assertEqual(evaluate_limit(self.fixture(blocked=True))["account_status"], "blocked")

    def test_notify_only_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture(action="notify"))["account_status"], "eligible")

    def test_no_limit_is_eligible(self):
        self.assertEqual(evaluate_limit(self.fixture(configured=False))["account_status"], "eligible")

    def test_wrong_org_fails_closed(self):
        with self.assertRaises(RuntimeError):
            evaluate_limit({"org": "someone-else", "limits": []})


if __name__ == "__main__":
    unittest.main()
