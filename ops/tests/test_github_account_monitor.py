import unittest
from ops.providers.github_account_monitor import MonitorError, evaluate_account, usage_amounts, action_sku


class GitHubMonitorTests(unittest.TestCase):
    def test_alert_only_budget_does_not_block(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"organization","budget_amount":10,"prevent_further_usage":False}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":999}]
        result = evaluate_account(budgets, usage)
        self.assertEqual(result["status"], "eligible")
        self.assertFalse(result["blocking"])

    def test_hard_stop_budget_blocks_at_observed_amount(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"organization","budget_amount":10,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":10}]
        result = evaluate_account(budgets, usage)
        self.assertEqual(result["status"], "blocked")

    def test_zero_budget_does_not_block_when_no_paid_usage(self):
        budgets = [{"budget_type":"ProductPricing","budget_product_skus":["actions"],"budget_scope":"organization","budget_amount":0,"prevent_further_usage":True}]
        usage = [
            {"product":"Actions","sku":"actions_linux","grossAmount":7.686,"discountAmount":7.686,"netAmount":0.0},
            {"product":"Actions","sku":"actions_macos","grossAmount":1.922,"discountAmount":1.922,"netAmount":0.0},
        ]
        result = evaluate_account(budgets, usage)
        self.assertEqual(result["status"], "eligible")
        self.assertFalse(result["blocking"])

    def test_zero_budget_blocks_once_paid_usage_is_incurred(self):
        budgets = [{"budget_type":"ProductPricing","budget_product_skus":["actions"],"budget_scope":"organization","budget_amount":0,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","grossAmount":12.1,"discountAmount":12.0,"netAmount":0.1}]
        result = evaluate_account(budgets, usage)
        self.assertEqual(result["status"], "blocked")

    def test_hard_stop_budget_under_cap_is_not_blocked(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"organization","budget_amount":10,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":4.5}]
        self.assertEqual(evaluate_account(budgets, usage)["status"], "eligible")

    def test_product_budget_aggregates_action_skus(self):
        budgets = [{"budget_type":"ProductPricing","budget_product_skus":["actions"],"budget_scope":"organization","budget_amount":10,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":4}, {"product":"Actions","sku":"actions_windows","netAmount":6}]
        self.assertEqual(evaluate_account(budgets, usage)["status"], "blocked")

    def test_repository_hard_stop_budget_requires_repository_context(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"repository","budget_amount":1,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":100}]
        with self.assertRaises(MonitorError):
            evaluate_account(budgets, usage)

    def test_enterprise_hard_stop_budget_requires_enterprise_usage(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"enterprise","budget_amount":1,"prevent_further_usage":True}]
        usage = [{"product":"Actions","sku":"actions_linux","netAmount":0.5}]
        with self.assertRaises(MonitorError):
            evaluate_account(budgets, usage)

    def test_missing_usage_for_hard_stop_fails_closed(self):
        budgets = [{"budget_type":"SkuPricing","budget_product_skus":["actions_linux"],"budget_scope":"organization","budget_amount":10,"prevent_further_usage":True}]
        with self.assertRaises(MonitorError):
            evaluate_account(budgets, [])

    def test_non_actions_budgets_ignored(self):
        budgets = [{"budget_type":"ProductPricing","budget_product_skus":["packages"],"budget_scope":"organization","budget_amount":0,"prevent_further_usage":True}]
        self.assertEqual(evaluate_account(budgets, [])["status"], "eligible")


if __name__ == "__main__":
    unittest.main()
