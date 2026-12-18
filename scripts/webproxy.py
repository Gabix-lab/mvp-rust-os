#!/usr/bin/env python3
"""Tiny forward proxy so the guest OS can reach the real internet.

The guest has no TLS implementation, so HTTPS sites cannot be fetched
directly. This proxy runs on the host (reachable at 10.0.2.2 from QEMU user
networking), fetches absolute-URI requests with Python's urllib - which does
TLS, follows redirects and handles compression - and returns the final body as
plain HTTP/1.0 with a Content-Length.

Usage:
    python3 scripts/webproxy.py [port]

Requests look like a classic proxy request:

    GET https://example.com/ HTTP/1.0
    Host: example.com

Only http and https schemes are accepted. Private/link-local targets are
rejected so the proxy cannot be used to scan the host's own network.
"""

import sys
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8080
MAX_BODY = 4 * 1024 * 1024
TIMEOUT = 25
USER_AGENT = "Mozilla/5.0 (RustOS; +https://example.com) rust-os-browser/0.3"


def is_private(host):
    if not host:
        return True
    host = host.lower()
    if host in ("localhost", "localhost.localdomain"):
        return True
    if host.endswith(".local") or host.endswith(".internal"):
        return True
    try:
        import ipaddress

        address = ipaddress.ip_address(host)
        return address.is_private or address.is_loopback or address.is_link_local
    except ValueError:
        return False


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def log_message(self, fmt, *args):
        sys.stderr.write("proxy: " + (fmt % args) + "\n")

    def _fail(self, code, message):
        body = ("<html><body><h1>Proxy error</h1><p>%s</p></body></html>" % message).encode()
        self.send_response(code)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        target = self.path
        if not target.startswith(("http://", "https://")):
            self._fail(400, "absolute http:// or https:// URL required")
            return

        parsed = urllib.parse.urlsplit(target)
        if not parsed.hostname:
            self._fail(400, "missing host")
            return
        if is_private(parsed.hostname):
            self._fail(403, "private addresses are not proxied")
            return

        request = urllib.request.Request(
            target,
            headers={
                "User-Agent": USER_AGENT,
                "Accept": "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.8",
                "Accept-Language": "en",
            },
        )
        try:
            with urllib.request.urlopen(request, timeout=TIMEOUT) as response:
                body = response.read(MAX_BODY)
                status = response.status
                content_type = response.headers.get("Content-Type", "text/html; charset=utf-8")
                final_url = response.geturl()
        except urllib.error.HTTPError as error:
            body = error.read(MAX_BODY) if error.fp else b""
            status = error.code
            content_type = error.headers.get("Content-Type", "text/html; charset=utf-8")
            final_url = target
        except urllib.error.URLError as error:
            self._fail(504, "cannot reach %s: %s" % (parsed.hostname, error.reason))
            return
        except Exception as error:  # noqa: BLE001 - report anything to the guest
            self._fail(502, "upstream failure: %s" % error)
            return

        sys.stderr.write("proxy: %s -> %s %d bytes\n" % (target, final_url, len(body)))
        self.send_response(status if status >= 100 else 502)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("X-Final-Url", final_url)
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)


def main():
    server = ThreadingHTTPServer(("0.0.0.0", PORT), Handler)
    sys.stderr.write("web proxy listening on http://0.0.0.0:%d\n" % PORT)
    sys.stderr.flush()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
