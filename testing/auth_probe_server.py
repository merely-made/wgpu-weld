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
