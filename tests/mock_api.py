"""Minimal mock of the `muse-win-harness api` HTTP contract, for tests.

Listens on 127.0.0.1:18765. Requires header X-Harness-Token: test-token,
otherwise answers 401. Only used by tests/api_client.rs.
"""

import json
from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

TOKEN = "test-token"

STATE = {"serve_running": False, "yolo": False}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def _auth_ok(self):
        return self.headers.get("X-Harness-Token") == TOKEN

    def _send_json(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _read_json(self):
        length = int(self.headers.get("Content-Length") or 0)
        if not length:
            return {}
        return json.loads(self.rfile.read(length) or b"{}")

    def _guard(self):
        if not self._auth_ok():
            self._send_json(401, {"error": "unauthorized"})
            return False
        return True

    def do_GET(self):
        if not self._guard():
            return
        parsed = urlparse(self.path)
        if parsed.path == "/api/health":
            self._send_json(200, {"ok": True})
        elif parsed.path == "/api/status":
            self._send_json(200, {
                "paired": True,
                "vm_connected": True,
                "serve_running": STATE["serve_running"],
                "yolo": STATE["yolo"],
                "version": "0.1.0-test",
            })
        elif parsed.path == "/api/messages":
            qs = parse_qs(parsed.query)
            session = qs.get("session", ["main"])[0]
            messages = [
                {"id": "m1", "role": "user", "text": "hello", "ts": "2026-12-27T03:00:00+09:00"},
                {"id": "m2", "role": "muse", "text": "hi from " + session, "ts": "2026-12-27T03:00:01+09:00"},
            ]
            # `since` mirrors the real harness: an ISO timestamp keeps
            # messages with a later ts; a message id keeps what follows it;
            # an unknown id returns everything.
            since = qs.get("since", [None])[0]
            if since:
                try:
                    moment = datetime.fromisoformat(since.replace("Z", "+00:00"))
                    messages = [m for m in messages
                                if datetime.fromisoformat(m["ts"]) > moment]
                except ValueError:
                    for index, m in enumerate(messages):
                        if m["id"] == since:
                            messages = messages[index + 1:]
                            break
            self._send_json(200, {"messages": messages})
        elif parsed.path == "/api/activity":
            self._send_json(200, {"entries": [
                {"ts": "2026-12-27T03:00:00+09:00", "command": "file.read", "result": "ok", "ok": True},
                {"ts": "2026-12-27T03:00:01+09:00", "command": "shell.run", "result": "boom", "ok": False},
            ]})
        else:
            self._send_json(404, {"error": "not found"})

    def do_POST(self):
        if not self._guard():
            return
        parsed = urlparse(self.path)
        body = self._read_json()
        if parsed.path == "/api/chat":
            assert "message" in body and "session" in body
            self._send_json(200, {"message_id": "m3", "session_id": body["session"]})
        elif parsed.path == "/api/serve/start":
            STATE["serve_running"] = True
            if "yolo" in body:
                STATE["yolo"] = bool(body["yolo"])
            self._send_json(200, {"serve_running": True, "yolo": STATE["yolo"]})
        elif parsed.path == "/api/serve/stop":
            STATE["serve_running"] = False
            self._send_json(200, {"serve_running": False})
        elif parsed.path == "/api/yolo":
            STATE["yolo"] = bool(body.get("enabled", False))
            self._send_json(200, {"yolo": STATE["yolo"]})
        else:
            self._send_json(404, {"error": "not found"})


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", 18765), Handler).serve_forever()
