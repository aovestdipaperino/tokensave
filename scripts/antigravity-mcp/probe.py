#!/usr/bin/env python3
"""Verify the installed TokenSave stdio command against the orders.py fixture."""

import argparse
import asyncio
import json
import os
from pathlib import Path


SERVER = "tokensave"
TOOL = "tokensave_callees"
PROTOCOL_VERSION = "2024-11-05"
TARGET = "total_for_order"
FIXTURE = "orders.py"
CALLEES = {"add_service_fee", "subtotal_for"}
TIMEOUT_SECONDS = 30
SHUTDOWN_SECONDS = 5
PIPE_READ_BYTES = 8192


class ProbeError(Exception):
    """A failure with a shareable diagnostic."""


def read_registration(config):
    try:
        entry = json.loads(config.read_text(encoding="utf-8-sig"))["mcpServers"][SERVER]
        command = entry["command"]
        args = entry["args"]
        overrides = entry.get("env", {})
        disabled = entry.get("disabled", False)
    except (OSError, UnicodeError, ValueError, KeyError, TypeError):
        raise ProbeError("registration: could not read the TokenSave stdio entry") from None
    if disabled:
        raise ProbeError("registration: the TokenSave server is disabled")
    if (
        not isinstance(command, str)
        or not command
        or not isinstance(args, list)
        or not all(isinstance(arg, str) for arg in args)
        or "serve" not in args
        or not isinstance(overrides, dict)
        or not all(isinstance(value, str) for value in overrides.values())
    ):
        raise ProbeError("registration: expected a command with serve arguments and optional env")
    return [command, *args], {**os.environ, **overrides}


async def exchange(process, method, params, request_id=None):
    async def send_and_receive():
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            message["id"] = request_id
        process.stdin.write((json.dumps(message) + "\n").encode())
        await process.stdin.drain()
        if request_id is None:
            return None

        while line := await process.stdout.readline():
            response = json.loads(line)
            if not isinstance(response, dict) or response.get("jsonrpc") != "2.0":
                raise ProbeError(f"{method}: invalid JSON-RPC response")
            if response.get("id") != request_id:
                continue
            result = response.get("result")
            if "error" in response or not isinstance(result, dict) or result.get("isError"):
                raise ProbeError(f"{method}: server returned an error")
            return result
        raise ProbeError(f"{method}: server closed stdout")

    try:
        return await asyncio.wait_for(send_and_receive(), TIMEOUT_SECONDS)
    except asyncio.TimeoutError:
        raise ProbeError(f"{method}: timed out") from None
    except (OSError, ValueError):
        raise ProbeError(f"{method}: stdio or JSON framing failed") from None


async def close_server(process):
    async def drain_and_wait():
        # Drain trailing notifications so a full stdout pipe cannot block exit.
        while await process.stdout.read(PIPE_READ_BYTES):
            pass
        await process.wait()

    process.stdin.close()
    try:
        await asyncio.wait_for(drain_and_wait(), SHUTDOWN_SECONDS)
    except asyncio.TimeoutError:
        if process.returncode is None:
            try:
                process.kill()
            except ProcessLookupError:
                pass
        await drain_and_wait()
        raise ProbeError("shutdown: server did not close after stdin reached EOF") from None


def check_callees(result):
    try:
        body = json.loads(result["content"][0]["text"])
        calls = {
            entry["name"]
            for match in body["matches"]
            for entry in match["callees"]
            if entry["file"] == FIXTURE and entry["edge_kind"] == "calls"
        }
    except (ValueError, KeyError, IndexError, TypeError):
        raise ProbeError("fixture index: expected a structured callee result") from None
    if calls != CALLEES:
        raise ProbeError("fixture index: expected call edges are absent or differ")


async def probe(workspace, config):
    command, env = read_registration(config)
    try:
        process = await asyncio.create_subprocess_exec(
            *command,
            cwd=workspace,
            env=env,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
        )
    except (OSError, ValueError):
        raise ProbeError("launch: could not start the configured command") from None

    try:
        initialized = await exchange(process, "initialize", {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "tokensave-antigravity-probe", "version": "1"},
        }, 1)
        if initialized.get("protocolVersion") != PROTOCOL_VERSION:
            raise ProbeError("initialize: unexpected protocol version")
        await exchange(process, "notifications/initialized", {})
        print("initialize: ok", flush=True)

        listed = await exchange(process, "tools/list", {}, 2)
        tools = listed.get("tools")
        if not isinstance(tools, list) or not any(
            isinstance(tool, dict) and tool.get("name") == TOOL for tool in tools
        ):
            raise ProbeError(f"tools/list: {TOOL} is absent")
        print(f"tools/list: {TOOL} advertised", flush=True)

        result = await exchange(
            process, "tools/call", {"name": TOOL, "arguments": {"symbol": TARGET, "max_depth": 1}}, 3
        )
        check_callees(result)
        print(f"tools/call: {TOOL} returned both fixture call edges", flush=True)
    finally:
        await close_server(process)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workspace", type=Path, help="Indexed fixture workspace")
    parser.add_argument("config", type=Path, help="Installed Antigravity mcp_config.json")
    args = parser.parse_args()
    try:
        asyncio.run(probe(args.workspace, args.config))
    except ProbeError as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
