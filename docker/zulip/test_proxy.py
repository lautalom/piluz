import http.client
import http.server
import subprocess
import sys
import threading
import unittest
from pathlib import Path

import proxy

HERE = Path(__file__).resolve().parent


class Stub(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    seen = []

    def log_message(self, *args):
        pass

    def _handle(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        Stub.seen.append(
            {
                "method": self.command,
                "path": self.path,
                "headers": {k.lower(): v for k, v in self.headers.items()},
                "body": body,
            }
        )
        out = b"stub:" + self.command.encode() + b":" + body
        self.send_response(201 if self.command == "POST" else 200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("X-Stub", "yes")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(out)

    do_GET = do_POST = do_DELETE = do_HEAD = do_PUT = do_PATCH = _handle


class LoopbackGuardTest(unittest.TestCase):
    def test_accepts_loopback(self):
        for value, host in [
            ("127.0.0.1:19981", "127.0.0.1"),
            ("[::1]:19981", "::1"),
            ("localhost:19981", "localhost"),
        ]:
            self.assertEqual(proxy.parse_loopback_address(value, "--listen"), (host, 19981))

    def test_rejects_non_loopback(self):
        for value in [
            "0.0.0.0:19981",
            "[::]:19981",
            "192.168.1.5:19981",
            "example.com:19981",
            "zulip.example.org:80",
        ]:
            with self.assertRaises(proxy.AddressError, msg=value):
                proxy.parse_loopback_address(value, "--upstream")

    def test_rejects_malformed(self):
        for value in ["127.0.0.1", "::1", "127.0.0.1:abc", "127.0.0.1:0", ":80"]:
            with self.assertRaises(proxy.AddressError, msg=value):
                proxy.parse_loopback_address(value, "--listen")

    def test_cli_exits_non_zero(self):
        for flag, value in [("--listen", "0.0.0.0:19981"), ("--upstream", "[::]:80")]:
            result = subprocess.run(
                [sys.executable, str(HERE / "proxy.py"), flag, value],
                capture_output=True,
                text=True,
                timeout=20,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("not loopback", result.stderr)


class ProxyRoundTripTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.stub = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Stub)
        cls.proxy = proxy.ProxyServer(
            ("127.0.0.1", 0),
            ("127.0.0.1", cls.stub.server_address[1]),
            "realm.localhost:19980",
            10,
        )
        for srv in (cls.stub, cls.proxy):
            threading.Thread(target=srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        for srv in (cls.proxy, cls.stub):
            srv.shutdown()
            srv.server_close()

    def setUp(self):
        Stub.seen.clear()

    def request(self, method, path, body=None, headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.proxy.server_address[1], timeout=10)
        try:
            conn.request(method, path, body=body, headers=headers or {})
            resp = conn.getresponse()
            return resp, resp.read()
        finally:
            conn.close()

    def test_get_injects_headers_and_forwards_query(self):
        resp, body = self.request(
            "GET",
            "/api/v1/users?a=1&b=two%20words",
            headers={"Authorization": "Basic abc", "X-Forwarded-Proto": "http", "Accept": "application/json"},
        )
        self.assertEqual(resp.status, 200)
        self.assertEqual(body, b"stub:GET:")
        self.assertEqual(resp.getheader("X-Stub"), "yes")
        seen = Stub.seen[0]
        self.assertEqual(seen["path"], "/api/v1/users?a=1&b=two%20words")
        self.assertEqual(seen["headers"]["x-forwarded-proto"], "https")
        self.assertEqual(seen["headers"]["host"], "realm.localhost:19980")
        self.assertEqual(seen["headers"]["authorization"], "Basic abc")
        self.assertEqual(seen["headers"]["accept"], "application/json")

    def test_post_forwards_body_and_status(self):
        payload = b"content=hi&to=general"
        resp, body = self.request(
            "POST",
            "/api/v1/messages",
            body=payload,
            headers={"Content-Type": "application/x-www-form-urlencoded"},
        )
        self.assertEqual(resp.status, 201)
        self.assertEqual(body, b"stub:POST:" + payload)
        seen = Stub.seen[0]
        self.assertEqual(seen["body"], payload)
        self.assertEqual(seen["headers"]["content-type"], "application/x-www-form-urlencoded")
        self.assertEqual(seen["headers"]["x-forwarded-proto"], "https")

    def test_delete(self):
        resp, body = self.request("DELETE", "/api/v1/messages/5")
        self.assertEqual(resp.status, 200)
        self.assertEqual(body, b"stub:DELETE:")
        self.assertEqual(Stub.seen[0]["method"], "DELETE")

    def test_put_and_patch(self):
        for method in ("PUT", "PATCH"):
            resp, body = self.request(method, "/x", body=b"data")
            self.assertEqual(resp.status, 200)
            self.assertEqual(body, b"stub:" + method.encode() + b":data")

    def test_head_has_empty_body(self):
        resp, body = self.request("HEAD", "/api/v1/server_settings")
        self.assertEqual(resp.status, 200)
        self.assertEqual(body, b"")
        self.assertEqual(Stub.seen[0]["method"], "HEAD")
        self.assertEqual(Stub.seen[0]["headers"]["x-forwarded-proto"], "https")

    def test_unreachable_upstream_is_502(self):
        dead = proxy.ProxyServer(("127.0.0.1", 0), ("127.0.0.1", 1), "h", 2)
        threading.Thread(target=dead.serve_forever, daemon=True).start()
        try:
            conn = http.client.HTTPConnection("127.0.0.1", dead.server_address[1], timeout=10)
            conn.request("GET", "/")
            self.assertEqual(conn.getresponse().status, 502)
            conn.close()
        finally:
            dead.shutdown()
            dead.server_close()


if __name__ == "__main__":
    unittest.main()
