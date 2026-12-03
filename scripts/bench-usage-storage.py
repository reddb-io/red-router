"""Exercise a disposable RedRouter ledger over loopback. Uses only the Python standard library."""
import argparse
import concurrent.futures
import http.client
import json
import math
import os
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import threading
import time
from contextlib import ExitStack
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ADMIN = "benchmark-local-admin-1234567890"
KEYS = [f"benchmark-managed-client-{i}-1234567890" for i in range(4)]
MODEL = "gpt-3.5-turbo"


class Upstream(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        payload = json.dumps({"id": "local", "object": "chat.completion", "model": MODEL,
                              "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "ok"}}],
                              "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def handle(self):
        try:
            super().handle()
        except ConnectionResetError:
            pass  # A router shutting down can close an idle keep-alive connection.

    def log_message(self, *args):
        pass


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def call(address, path, key=ADMIN, method="GET", body=None):
    connection = http.client.HTTPConnection("127.0.0.1", address, timeout=30)
    try:
        connection.request(method, path, body=None if body is None else json.dumps(body),
                           headers={"Authorization": "Bearer " + key, "Content-Type": "application/json"})
        response = connection.getresponse()
        data = response.read()
        if response.status != 200:
            raise RuntimeError(f"{method} {path} returned {response.status}: {data[:400]!r}")
        return json.loads(data)
    finally:
        connection.close()


def start(stack, args, directory, env, name):
    log = stack.enter_context((directory / (name + ".log")).open("wb"))
    process = subprocess.Popen(args, cwd=directory, env=env, stdout=log, stderr=log)

    def stop():
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=20)
    stack.callback(stop)
    return process


def await_port(address, process):
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline and process.poll() is None:
        try:
            with socket.create_connection(("127.0.0.1", address), 0.3):
                return
        except OSError:
            time.sleep(0.1)
    raise RuntimeError(f"local fixture startup failed (exit={process.poll()})")


def timed(count, clients, operation):
    def sample(index):
        before = time.perf_counter()
        operation(index)
        return (time.perf_counter() - before) * 1000
    with concurrent.futures.ThreadPoolExecutor(clients) as workers:
        before = time.perf_counter()
        durations = sorted(workers.map(sample, range(count)))
        elapsed = time.perf_counter() - before
    return {"count": count, "clients": clients, "seconds": round(elapsed, 3),
            "ops_per_second": round(count / elapsed, 2), "p50_ms": round(statistics.median(durations), 2),
            "p95_ms": round(durations[math.ceil(0.95 * count) - 1], 2)}


def measure(args, directory):
    data = directory / "db"
    data.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RED_ROUTER_", "REDDB_", "OMNIROUTE_"))}
    env.update(RED_ROUTER_ADMIN_KEY=ADMIN, STORAGE_ENCRYPTION_KEY="benchmark-local-encryption-key-123456",
               RED_ROUTER_ALLOW_PRIVATE_UPSTREAM="1", RED_ROUTER_MODEL_CATALOG_AUTO_REFRESH="0", LIVE_WS_PORT="0",
               OMNIROUTE_DISABLE_CREDENTIAL_HEALTH_CHECK="1")
    def sizes():
        # The SQLite shared-memory index is transient and disappears on close.
        return sum(p.stat().st_size for p in data.rglob("*") if p.is_file() and not p.name.endswith(("-shm", ".lock")))
    with ExitStack() as services:
        if args.backend == "sqlite":
            database = data / "red-router.sqlite"
            env["RED_ROUTER_DATABASE_URL"] = database.as_uri().replace("file:", "sqlite:", 1) + "?mode=rwc"

            def checkpoint():
                with sqlite3.connect(database) as db:
                    result = db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
                    if result[0]:
                        raise RuntimeError("SQLite checkpoint busy")
        else:
            wire, http, grpc = port(), port(), port()
            red = start(services, [args.red, "server", "--path", str(data / "router.rdb"),
                                   "--wire-bind", f"127.0.0.1:{wire}", "--http-bind", f"127.0.0.1:{http}",
                                   "--grpc-bind", f"127.0.0.1:{grpc}", "--no-auth", "--no-log-file"],
                        directory, env, "red")
            await_port(wire, red)
            env["RED_ROUTER_DATABASE_URL"] = f"red://127.0.0.1:{wire}"

            def checkpoint():
                call(http, "/v1/ops/physical/checkpoint", method="POST", body={})

        upstream = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        threading.Thread(target=upstream.serve_forever, daemon=True).start()
        services.callback(upstream.server_close)
        services.callback(upstream.shutdown)
        address = port()
        env.update(RED_ROUTER_DB_BACKEND=args.backend, RED_ROUTER_LISTEN=f"127.0.0.1:{address}")
        with ExitStack() as gateway:
            router = start(gateway, [args.router], directory, env, "router")
            await_port(address, router)
            call(address, "/api/admin/providers/benchmark", method="PUT",
                 body={"provider": "openai", "upstream_url": f"http://127.0.0.1:{upstream.server_port}/v1/chat/completions",
                       "api_key": "disposable-local-upstream", "enabled": True})
            for i, key in enumerate(KEYS):
                call(address, f"/api/admin/client-keys/bench-{i}", method="PUT",
                     body={"label": f"bench-{i}", "api_key": key, "scopes": ["inference:chat"], "allowed_endpoints": ["chat"],
                           "allowed_models": [MODEL], "allowed_provider_ids": ["benchmark"], "max_tokens_per_day": 10000000,
                           "max_spend_per_month_usd": 1000, "reservation_tokens": 10, "reservation_spend_usd": 0.001})
            def chat(i):
                answer = call(address, "/v1/chat/completions", KEYS[i % len(KEYS)], "POST",
                              {"model": MODEL, "messages": [{"role": "user", "content": "ping"}]})
                assert answer["usage"]["total_tokens"] == 5

            warm = 8
            for i in range(warm):
                chat(i)
            checkpoint()
            initial = sizes()
            results = {"backend": args.backend, "initial_bytes": initial}
            results["chat_serial"] = timed(args.requests, 1, chat)
            results["chat_concurrent"] = timed(args.requests, args.clients, chat)
            expected = warm + 2 * args.requests

            def report(_):
                usage = call(address, "/api/admin/usage?limit=20")["usage"]
                assert (usage["request_count"], usage["pending_request_count"], usage["tokens_input"],
                        usage["tokens_output"], usage["amount_microusd"]) == (expected, 0, expected * 3, expected * 2, expected * 5), usage
            results["report"] = timed(args.reports, 1, report)
            results["breakdown"] = timed(args.reports, 1, lambda _: call(address, "/api/admin/usage/breakdown?by=day"))
        checkpoint()
    results.update(final_bytes=sizes(), growth_bytes=sizes() - initial, events=expected)
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--router", type=Path, required=True)
    parser.add_argument("--backend", choices=("sqlite", "reddb-remote"), required=True)
    parser.add_argument("--red", type=Path)
    parser.add_argument("--requests", type=int, default=128, help="Requests in each of the two measured chat phases")
    parser.add_argument("--clients", type=int, default=4)
    parser.add_argument("--reports", type=int, default=20)
    args = parser.parse_args()
    if min(args.requests, args.clients, args.reports) < 1 or (args.backend == "reddb-remote" and not args.red):
        parser.error("provide positive sample sizes and the RedDB server binary for reddb-remote")
    args.router = args.router.resolve(strict=True)
    if args.red:
        args.red = args.red.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="router-usage-bench-") as scratch:
        try:
            print(json.dumps(measure(args, Path(scratch))))
        except Exception:
            log = Path(scratch) / "router.log"
            if log.exists():
                print(log.read_text(errors="replace")[-1500:])
            raise

