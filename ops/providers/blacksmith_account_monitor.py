#!/usr/bin/env python3
"""Fail-closed Blacksmith org runner spend-limit monitor over MCP."""
from __future__ import annotations

import argparse
import json
import os
import re
import signal
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

MCP_URL = os.environ.get("CI_RUNNER_BLACKSMITH_MCP_URL", "https://mcp.blacksmith.sh/mcp")
EXPECTED_ORG = os.environ.get("CI_RUNNER_BLACKSMITH_ORG", "n0safe-labs")
KEY_FILE = Path(os.environ.get("CI_RUNNER_BLACKSMITH_TOKEN_FILE", "/etc/ci-router/blacksmith-mcp.env"))
STATE_FILE = Path(os.environ.get("CI_RUNNER_BLACKSMITH_STATE_FILE", "/srv/ci-router-data/health/blacksmith-account.json"))
POLL_SECONDS = max(15, int(os.environ.get("CI_RUNNER_BLACKSMITH_POLL_SECONDS", "60")))
TTL_SECONDS = max(30, int(os.environ.get("CI_RUNNER_BLACKSMITH_TTL_SECONDS", "180")))
CLIENT_INFO = {"name": "n0safe-ci-router-account-monitor", "version": "0.1.0"}
PROTOCOL = "2026-07-28"
RUNNING = True


def utc_now() -> datetime:
    return datetime.now(timezone.utc)


def load_token(path: Path = KEY_FILE) -> str:
    text = path.read_text(encoding="utf-8")
    for raw in text.splitlines():
        line = re.sub(r"^\s*export\s+", "", raw.strip())
        if not line or line.startswith("#") or "=" not in line:
            continue
        name, value = line.split("=", 1)
        if name.strip() == "CI_ROUTER_BLACKSMITH_MCP_TOKEN":
            value = value.strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]
            if value:
                return value
    raise RuntimeError("credential_missing")


def decode_response(body: bytes, content_type: str, expected_id: int):
    raw = body.decode("utf-8", errors="replace")
    candidates = []
    if "text/event-stream" in content_type.lower():
        blocks = re.split(r"\r?\n\r?\n", raw)
        for block in blocks:
            data_lines = [ln[5:].lstrip() for ln in block.splitlines() if ln.startswith("data:")]
            if data_lines:
                try:
                    candidates.append(json.loads("\n".join(data_lines)))
                except json.JSONDecodeError:
                    pass
    else:
        try:
            candidates.append(json.loads(raw))
        except json.JSONDecodeError:
            for block in re.split(r"\r?\n\r?\n", raw):
                data_lines = [ln[5:].lstrip() for ln in block.splitlines() if ln.startswith("data:")]
                if data_lines:
                    try:
                        candidates.append(json.loads("\n".join(data_lines)))
                    except json.JSONDecodeError:
                        pass
    for item in reversed(candidates):
        if isinstance(item, dict) and item.get("id") == expected_id:
            return item
    for item in reversed(candidates):
        if isinstance(item, dict) and ("result" in item or "error" in item):
            return item
    raise RuntimeError("mcp_response_unrecognized")


class McpClient:
    def __init__(self, token: str):
        self.token = token
        self.next_id = 1
        self.session_id = None
        self.protocol = None

    def post(self, payload, protocol_version, method, name=None, session_id=None):
        headers = {
            "Authorization": "Bearer " + self.token,
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": protocol_version,
            "Mcp-Method": method,
            "User-Agent": "n0safe-ci-router-account-monitor/0.1.0",
        }
        if name:
            headers["Mcp-Name"] = name
        if session_id:
            headers["Mcp-Session-Id"] = session_id
        request = urllib.request.Request(
            MCP_URL,
            data=json.dumps(payload, separators=(",", ":")).encode("utf-8"),
            headers=headers,
            method="POST",
        )
        try:
            with urllib.request.urlopen(request, timeout=25) as response:
                return response.status, response.headers, response.read()
        except urllib.error.HTTPError as error:
            return error.code, error.headers, error.read()
        except Exception as error:
            raise RuntimeError("mcp_transport_" + type(error).__name__) from None

    def modern_call(self, tool_name: str, arguments: dict):
        request_id = self.next_id
        self.next_id += 1
        payload = {
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments,
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": PROTOCOL,
                    "io.modelcontextprotocol/clientInfo": CLIENT_INFO,
                    "io.modelcontextprotocol/clientCapabilities": {},
                },
            },
        }
        status, headers, body = self.post(payload, PROTOCOL, "tools/call", tool_name)
        if status in (401, 403):
            raise RuntimeError("mcp_auth_http_" + str(status))
        if status >= 400:
            return None
        response = decode_response(body, headers.get("Content-Type", ""), request_id)
        if response.get("error"):
            return None
        self.protocol = PROTOCOL
        return response.get("result")

    def legacy_call(self, tool_name: str, arguments: dict):
        init_id = self.next_id
        self.next_id += 1
        init_payload = {
            "jsonrpc": "2.0",
            "id": init_id,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": CLIENT_INFO,
            },
        }
        status, headers, body = self.post(init_payload, "2025-11-25", "initialize")
        if status in (401, 403):
            raise RuntimeError("mcp_auth_http_" + str(status))
        if status >= 400:
            raise RuntimeError("mcp_initialize_http_" + str(status))
        response = decode_response(body, headers.get("Content-Type", ""), init_id)
        if response.get("error"):
            raise RuntimeError("mcp_initialize_jsonrpc_error")
        self.session_id = headers.get("Mcp-Session-Id") or headers.get("mcp-session-id")
        self.protocol = "2025-11-25"
        notification = {"jsonrpc": "2.0", "method": "notifications/initialized"}
        self.post(notification, "2025-11-25", "notifications/initialized", session_id=self.session_id)
        call_id = self.next_id
        self.next_id += 1
        call_payload = {
            "jsonrpc": "2.0",
            "id": call_id,
            "method": "tools/call",
            "params": {"name": tool_name, "arguments": arguments},
        }
        status, headers, body = self.post(
            call_payload, "2025-11-25", "tools/call", tool_name, self.session_id
        )
        if status in (401, 403):
            raise RuntimeError("mcp_auth_http_" + str(status))
        if status >= 400:
            raise RuntimeError("mcp_tool_http_" + str(status))
        response = decode_response(body, headers.get("Content-Type", ""), call_id)
        if response.get("error"):
            raise RuntimeError("mcp_tool_jsonrpc_error")
        return response.get("result")

    def call_tool(self, name: str, arguments: dict):
        result = self.modern_call(name, arguments)
        if result is not None:
            return result
        return self.legacy_call(name, arguments)


def unwrap_tool_result(result):
    if not isinstance(result, dict):
        raise RuntimeError("mcp_result_not_object")
    if result.get("isError") is True:
        raise RuntimeError("mcp_tool_error")
    structured = result.get("structuredContent")
    if isinstance(structured, (dict, list)):
        return structured
    content = result.get("content")
    if isinstance(content, list):
        for item in content:
            if isinstance(item, dict) and item.get("type") == "text" and isinstance(item.get("text"), str):
                try:
                    parsed = json.loads(item["text"])
                    if isinstance(parsed, dict):
                        return parsed
                except json.JSONDecodeError:
                    continue
    raise RuntimeError("mcp_tool_result_missing_structured_data")


def evaluate_limit(document: dict) -> dict:
    if not isinstance(document, dict) or document.get("org") != EXPECTED_ORG:
        raise RuntimeError("organization_mismatch_or_missing")
    limits = document.get("limits")
    if not isinstance(limits, list):
        raise RuntimeError("limits_missing")
    matches = [item for item in limits if isinstance(item, dict) and item.get("group") == "runners"]
    if len(matches) != 1:
        raise RuntimeError("runner_limit_missing_or_ambiguous")
    limit = matches[0]
    if limit.get("scope") != "org":
        raise RuntimeError("runner_limit_scope_not_org")
    configured = limit.get("set")
    action = limit.get("action")
    enforced = limit.get("enforced")
    if not isinstance(configured, bool) or action not in ("block", "notify") or not isinstance(enforced, bool):
        raise RuntimeError("runner_limit_fields_invalid")

    if not configured:
        return {
            "account_status": "eligible",
            "eligible": True,
            "blocked": False,
            "reason": "no_organization_runner_spend_limit_configured",
            "limit_action": action,
            "limit_enforced": enforced,
            "limit_configured": False,
            "group": "runners",
            "scope": "org",
        }

    usage = limit.get("usage")
    if not isinstance(usage, list) or not usage:
        raise RuntimeError("runner_limit_usage_missing")
    flags = [entry.get("blocked") for entry in usage if isinstance(entry, dict)]
    if len(flags) != len(usage) or not flags or any(not isinstance(flag, bool) for flag in flags):
        raise RuntimeError("runner_limit_blocked_state_missing")
    blocked = any(flags)

    if blocked and action == "block" and enforced:
        status = "blocked"
        eligible = False
        reason = "blacksmith_runner_spend_limit_is_blocking_new_jobs"
    elif blocked:
        raise RuntimeError("inconsistent_blocked_state_for_nonblocking_limit")
    else:
        status = "eligible"
        eligible = True
        reason = "blacksmith_runner_limit_is_not_currently_blocking_jobs"

    return {
        "account_status": status,
        "eligible": eligible,
        "blocked": blocked,
        "reason": reason,
        "limit_action": action,
        "limit_enforced": enforced,
        "limit_configured": configured,
        "group": "runners",
        "scope": "org",
        "usage_subjects": len(usage),
    }


def atomic_write(document: dict, group_name: str = "root"):
    STATE_FILE.parent.mkdir(parents=True, exist_ok=True)
    now = utc_now()
    document = {
        "schema_version": 1,
        "provider": "blacksmith",
        "organization": EXPECTED_ORG,
        "source": "blacksmith_mcp.list_spend_limits",
        "observed_at": now.isoformat(),
        "observed_at_unix": int(now.timestamp()),
        "expires_at_unix": int(now.timestamp()) + TTL_SECONDS,
        "ttl_seconds": TTL_SECONDS,
        **document,
    }
    tmp = STATE_FILE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(document, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    try:
        import grp
        gid = grp.getgrnam(group_name).gr_gid
    except KeyError:
        gid = 0
    os.chown(tmp, 0, gid)
    os.chmod(tmp, 0o640)
    os.replace(tmp, STATE_FILE)


def poll_once(group_name: str):
    token = load_token()
    client = McpClient(token)
    raw = client.call_tool("list_spend_limits", {"group": "runners"})
    result = unwrap_tool_result(raw)
    evaluated = evaluate_limit(result)
    evaluated["mcp_protocol"] = client.protocol
    atomic_write(evaluated, group_name)
    return evaluated


def write_unknown(error: Exception, group_name: str):
    # Never carry forward a previous eligible state after a failed account check.
    atomic_write({
        "account_status": "unknown",
        "eligible": False,
        "blocked": None,
        "reason": "account_check_failed_closed",
        "error_class": str(error)[:100],
        "mcp_protocol": None,
    }, group_name)


def self_test():
    cases = [
        ({"org": EXPECTED_ORG, "limits": [{"group": "runners", "scope": "org", "set": True, "action": "block", "enforced": True, "usage": [{"blocked": False}]}]}, "eligible"),
        ({"org": EXPECTED_ORG, "limits": [{"group": "runners", "scope": "org", "set": True, "action": "block", "enforced": True, "usage": [{"blocked": True}]}]}, "blocked"),
        ({"org": EXPECTED_ORG, "limits": [{"group": "runners", "scope": "org", "set": True, "action": "notify", "enforced": True, "usage": [{"blocked": False}]}]}, "eligible"),
        ({"org": EXPECTED_ORG, "limits": [{"group": "runners", "scope": "org", "set": False, "action": "block", "enforced": False, "usage": []}]}, "eligible"),
    ]
    for fixture, expected in cases:
        actual = evaluate_limit(fixture)["account_status"]
        assert actual == expected, (actual, expected)
    bad = [
        {"org": "other-org", "limits": []},
        {"org": EXPECTED_ORG, "limits": []},
        {"org": EXPECTED_ORG, "limits": [{"group": "runners", "scope": "org", "set": True, "action": "block", "enforced": True, "usage": [{"blocked": None}]}]},
    ]
    for fixture in bad:
        try:
            evaluate_limit(fixture)
        except RuntimeError:
            pass
        else:
            raise AssertionError("invalid account response did not fail closed")
    print("Blacksmith account monitor self-tests: 7 passed")


def handle_signal(_signum, _frame):
    global RUNNING
    RUNNING = False


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--state-group", default="root")
    parser.add_argument("--once", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return 0
    signal.signal(signal.SIGTERM, handle_signal)
    signal.signal(signal.SIGINT, handle_signal)
    while RUNNING:
        try:
            state = poll_once(args.state_group)
            print("account_check=" + state["account_status"] + " blocked=" + str(state["blocked"]), flush=True)
        except Exception as error:
            write_unknown(error, args.state_group)
            print("account_check=unknown fail_closed error=" + str(error)[:100], file=sys.stderr, flush=True)
        if args.once:
            break
        deadline = time.monotonic() + POLL_SECONDS
        while RUNNING and time.monotonic() < deadline:
            time.sleep(min(1, max(0, deadline - time.monotonic())))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
