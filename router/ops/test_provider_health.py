import tempfile
import unittest
from pathlib import Path
from provider_health_monitor import build_blacksmith_record, build_github_record, classify_blacksmith, classify_github, component_map, write_snapshot


def status_payload(x86=None, api="operational", actions="operational", api_requests="operational", affected_override=None, incidents=None, maintenances=None):
    names = ["us-west x86", "us-east x86", "eu-central x86", "eu-west x86", "API", "GitHub Actions", "GitHub API Requests"]
    states = dict(x86 or {})
    states.update({"API": api, "GitHub Actions": actions, "GitHub API Requests": api_requests})
    components = [{"id": f"component-{i}", "name": name} for i, name in enumerate(names, 1)]
    id_by_name = {item["name"].casefold(): item["id"] for item in components}
    affected = affected_override
    if affected is None:
        affected = [{"component_id": id_by_name[name.casefold()], "status": state} for name, state in states.items() if state != "operational"]
    return {"summary": {"id": "status-page-id", "name": "Blacksmith", "components": components, "affected_components": affected, "ongoing_incidents": incidents if incidents is not None else [], "scheduled_maintenances": maintenances if maintenances is not None else []}}


class ProviderHealthTests(unittest.TestCase):
    def test_incidentio_unaffected_components_are_operational(self):
        state, _, diagnostics = classify_blacksmith(status_payload())
        self.assertEqual(state, "healthy")
        self.assertEqual(len(diagnostics["runner_components"]), 4)

    def test_incidentio_joins_affected_component_by_id(self):
        state, _, diagnostics = classify_blacksmith(status_payload(x86={"eu-west x86": "major_outage"}))
        self.assertEqual(state, "degraded")
        self.assertEqual(diagnostics["runner_components"]["eu-west x86"], "blocked")

    def test_incidentio_one_region_outage_degrades_not_blocks(self):
        self.assertEqual(classify_blacksmith(status_payload(x86={"us-west x86": "major_outage"}))[0], "degraded")

    def test_incidentio_all_x86_regions_down_blocks(self):
        regions = {name: "major_outage" for name in ("us-west x86", "us-east x86", "eu-central x86", "eu-west x86")}
        self.assertEqual(classify_blacksmith(status_payload(x86=regions))[0], "blocked")

    def test_incidentio_api_or_github_dependency_outage_blocks(self):
        self.assertEqual(classify_blacksmith(status_payload(api="major_outage"))[0], "blocked")
        self.assertEqual(classify_blacksmith(status_payload(actions="major_outage"))[0], "blocked")
        self.assertEqual(classify_blacksmith(status_payload(api_requests="major_outage"))[0], "blocked")

    def test_incidentio_global_major_incident_blocks(self):
        payload = status_payload(incidents=[{"name": "Global runner outage", "impact": "major", "status": "investigating"}])
        self.assertEqual(classify_blacksmith(payload)[0], "blocked")

    def test_incidentio_partial_incident_degrades(self):
        payload = status_payload(incidents=[{"name": "Partial runner issue", "impact": "partial_outage", "status": "monitoring"}])
        self.assertEqual(classify_blacksmith(payload)[0], "degraded")

    def test_incidentio_active_maintenance_degrades_critical_service(self):
        payload = status_payload(maintenances=[{"name": "EU maintenance", "status": "in_progress"}])
        self.assertEqual(classify_blacksmith(payload)[0], "degraded")

    def test_incidentio_unknown_affected_status_fails_closed(self):
        payload = status_payload(affected_override=[{"component_id": "component-1", "status": "brand_new_state"}])
        self.assertEqual(classify_blacksmith(payload)[0], "unknown")

    def test_incidentio_malformed_affected_component_is_rejected(self):
        with self.assertRaises(RuntimeError):
            classify_blacksmith(status_payload(affected_override=[{"status": "major_outage"}]))

    def test_incidentio_unknown_component_id_is_rejected(self):
        with self.assertRaises(RuntimeError):
            classify_blacksmith(status_payload(affected_override=[{"component_id": "not-present", "status": "major_outage"}]))

    def test_incidentio_missing_required_region_is_rejected(self):
        payload = status_payload()
        payload["summary"]["components"] = [item for item in payload["summary"]["components"] if item["name"] != "eu-west x86"]
        with self.assertRaises(RuntimeError):
            classify_blacksmith(payload)

    def test_incidentio_duplicate_required_component_is_rejected(self):
        payload = status_payload()
        payload["summary"]["components"].append({"id": "duplicate", "name": "us-west x86"})
        with self.assertRaises(RuntimeError):
            classify_blacksmith(payload)

    def test_incidentio_missing_summary_is_rejected(self):
        with self.assertRaises(RuntimeError):
            classify_blacksmith({"components": []})

    def test_incidentio_non_blacksmith_page_is_rejected(self):
        payload = status_payload()
        payload["summary"]["name"] = "Other"
        with self.assertRaises(RuntimeError):
            classify_blacksmith(payload)

    def test_incidentio_unknown_incident_impact_fails_closed(self):
        payload = status_payload(incidents=[{"name": "Unknown incident", "impact": "new_impact_value"}])
        self.assertEqual(classify_blacksmith(payload)[0], "unknown")

    def test_incidentio_no_incidents_and_no_maintenance_is_healthy(self):
        self.assertEqual(classify_blacksmith(status_payload())[0], "healthy")

    def test_blacksmith_requires_manual_account_eligibility(self):
        status, reason, diagnostics = classify_blacksmith(status_payload())
        record = build_blacksmith_record(status, reason, diagnostics, 100, "unknown", "blacksmith-2vcpu-ubuntu-2604")
        self.assertEqual(record["status"], "unknown")

    def test_blacksmith_account_blocked_overrides_public_operational_status(self):
        status, reason, diagnostics = classify_blacksmith(status_payload())
        record = build_blacksmith_record(status, reason, diagnostics, 100, "blocked", "blacksmith-2vcpu-ubuntu-2604")
        self.assertEqual(record["status"], "blocked")

    def test_blacksmith_account_eligible_allows_healthy_public_status(self):
        status, reason, diagnostics = classify_blacksmith(status_payload())
        record = build_blacksmith_record(status, reason, diagnostics, 100, "eligible", "blacksmith-2vcpu-ubuntu-2604")
        self.assertEqual(record["status"], "healthy")
        self.assertEqual(record["eligibility_source"], "manual-admin-gate")

    def test_github_requires_actions_and_api_operational(self):
        healthy = {"components": [{"name": "Actions", "status": "operational"}, {"name": "API Requests", "status": "operational"}]}
        blocked = {"components": [{"name": "Actions", "status": "major_outage"}, {"name": "API Requests", "status": "operational"}]}
        self.assertEqual(classify_github(healthy)[0], "healthy")
        self.assertEqual(classify_github(blocked)[0], "blocked")

    def test_nested_component_map(self):
        result = component_map({"components": [{"name": "Runners", "children": [{"name": "Actions", "status": "operational"}]}]})
        self.assertEqual(result["actions"], "operational")

    def test_snapshot_is_written_atomically(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            path = Path(temp_dir) / "health" / "providers.json"
            write_snapshot({"schema_version": 2, "generated_at": 123, "providers": {}}, path)
            self.assertTrue(path.exists())
            self.assertEqual(path.stat().st_mode & 0o777, 0o640)

    def test_github_record_keeps_provider_and_runner(self):
        record = build_github_record("healthy", "ok", {}, 123, "ubuntu-latest")
        self.assertEqual(record["runner"], "ubuntu-latest")
        self.assertEqual(record["status"], "healthy")

    def test_blacksmith_record_preserves_manual_gate_source(self):
        status, reason, diagnostics = classify_blacksmith(status_payload())
        record = build_blacksmith_record(status, reason, diagnostics, 123, "eligible", "blacksmith-2vcpu-ubuntu-2604")
        self.assertEqual(record["eligibility_source"], "manual-admin-gate")


if __name__ == "__main__":
    unittest.main()
