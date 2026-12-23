"""Private verification receiver for docker-compose.test-hook.yml only."""
from http.server import BaseHTTPRequestHandler, HTTPServer
import hashlib
import hmac
import json
from pathlib import Path
import time

key = Path("/run/secrets/hook_test_key").read_bytes().strip()
seen = set()


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        ts = self.headers["X-CJR-Timestamp"]
        signature = hmac.new(key, ts.encode() + b"." + data, hashlib.sha256).hexdigest()
        if abs(time.time() - int(ts)) > 60 or not hmac.compare_digest(
                "sha256=" + signature, self.headers["X-CJR-Signature"]):
            self.send_error(401)
            return
        event = json.loads(data)
        assert set(event) == {"job_id", "event_id", "status"}
        event_id = event["event_id"]
        if event_id not in seen:
            seen.add(event_id)
            self.send_error(503)
            return
        print("Verified signed retry", event_id, event["status"])
        self.send_response(204)
        self.end_headers()


HTTPServer(("0.0.0.0", 8099), Handler).serve_forever()
