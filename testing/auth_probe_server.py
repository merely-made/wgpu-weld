"""Serve one HTTP Basic challenge, as an origin (401) or as a proxy (407).

Usage: python testing/auth_probe_server.py {origin|proxy} PORT

Accepts only the test credentials probe:probe. The page's title reports the
outcome, and every request is printed, so a run shows separately whether the
challenge was served, whether credentials came back, and what the page saw.

In origin mode, /open-fetch and /open-frame load without a challenge and then
request a protected URL as a fetch or an iframe: Chromium handles a challenge
on a top-level navigation separately from one on a subresource.
"""
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import sys

MODE, PORT = sys.argv[1], int(sys.argv[2])
STATUS, ASK, ANSWER = {
    "origin": (401, "WWW-Authenticate", "Authorization"),
    "proxy": (407, "Proxy-Authenticate", "Proxy-Authorization"),
}[MODE]
OPEN = {
    "/open-fetch": "<!doctype html><title>waiting</title><script>fetch('/protected-fetch')"
                   ".then(r => document.title = 'auth:fetch-' + r.status)</script>",
    "/open-frame": "<!doctype html><title>waiting</title><iframe src='/protected-frame' "
                   "onload=\"document.title = 'auth:' + (contentDocument ? contentDocument.title : 'blocked')\">"
                   "</iframe>",
}
EXPECTED = "Basic " + base64.b64encode(b"probe:probe").decode()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        if MODE == "origin" and self.path in OPEN:
            return self.reply(200, OPEN[self.path])
        answer = self.headers.get(ANSWER)
        accepted = answer == EXPECTED
        print(f"{self.path} credentials={'none' if answer is None else 'accepted' if accepted else 'wrong'}",
              flush=True)
        title = "auth:accepted" if accepted else "auth:refused"
        self.reply(200 if accepted else STATUS, f"<!doctype html><title>{title}</title><p>{title}")

    def reply(self, status, page):
        body = page.encode()
        self.send_response(status)
        if status == STATUS:
            self.send_header(ASK, 'Basic realm="weld"')
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
