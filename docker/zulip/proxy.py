#!/usr/bin/env python3
"""Loopback-only reverse proxy for the local Docker Zulip stack.

Forwards every request to the upstream Zulip port, sets `Host` to the realm host name and
overwrites `X-Forwarded-Proto` with `https`, so the client does not need proxy header
workarounds. Nothing about requests (paths, queries, headers, bodies) is logged.
"""

import argparse
import http.client
import http.server
import ipaddress
import socket
import sys

DEFAULT_LISTEN = "127.0.0.1:19981"
DEFAULT_UPSTREAM = "127.0.0.1:19980"
DEFAULT_UPSTREAM_HOST = "zune-dev.localhost:19980"
DEFAULT_TIMEOUT = 120.0

HOP_BY_HOP = frozenset(
    {
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "proxy-connection",
    }
)
OVERRIDDEN_REQUEST_HEADERS = frozenset({"host", "x-forwarded-proto"})
METHODS = ("GET", "POST", "PATCH", "PUT", "DELETE", "HEAD")


class AddressError(ValueError):
    """Raised for malformed or non-loopback addresses."""


def parse_hostport(value, option):
    """Splits `host:port` (or `[v6]:port`) into (host, port)."""
    if value.startswith("["):
        host, sep, rest = value[1:].partition("]")
        if not sep or not rest.startswith(":"):
            raise AddressError(f"{option}: expected [host]:port, got {value!r}")
        port_text = rest[1:]
    else:
        host, sep, port_text = value.rpartition(":")
        if not sep or ":" in host:
            raise AddressError(
                f"{option}: expected host:port (use [::1]:port for IPv6), got {value!r}"
            )
    if not host:
        raise AddressError(f"{option}: empty host in {value!r}")
    try:
        port = int(port_text)
    except ValueError:
        raise AddressError(f"{option}: invalid port in {value!r}") from None
    if not 0 < port < 65536:
        raise AddressError(f"{option}: port out of range in {value!r}")
    return host, port


def is_loopback_host(host):
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def parse_loopback_address(value, option):
    """Parses `host:port` and rejects anything that is not a loopback host."""
    host, port = parse_hostport(value, option)
    if not is_loopback_host(host):
        raise AddressError(
            f"{option}: host {host!r} is not loopback; only 127.0.0.1, ::1 and localhost are allowed"
        )
    return host, port


class ProxyServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True

    def __init__(self, listen, upstream, upstream_host, timeout, handler=None):
        self.upstream = upstream
        self.upstream_host = upstream_host
        self.upstream_timeout = timeout
        if ":" in listen[0]:
            self.address_family = socket.AF_INET6
        super().__init__(listen, handler or ProxyHandler)


class ProxyHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "zune-proxy"

    def log_message(self, format, *args):  # noqa: A002 - signature fixed by base class
        pass

    def log_request(self, code="-", size="-"):
        # Method and status code only; no path, query, or headers.
        sys.stderr.write(f"{self.command} {code}\n")

    def _forward(self):
        server = self.server
        headers = {}
        for name, value in self.headers.items():
            lower = name.lower()
            if lower in HOP_BY_HOP or lower in OVERRIDDEN_REQUEST_HEADERS:
                continue
            headers[name] = value
        headers["Host"] = server.upstream_host
        headers["X-Forwarded-Proto"] = "https"

        body = None
        length = self.headers.get("Content-Length")
        if length:
            try:
                body = self.rfile.read(int(length))
            except ValueError:
                self.send_error(400)
                return

        host, port = server.upstream
        conn = http.client.HTTPConnection(host, port, timeout=server.upstream_timeout)
        try:
            conn.request(self.command, self.path, body=body, headers=headers)
            resp = conn.getresponse()
            payload = resp.read()
        except (OSError, http.client.HTTPException):
            self.send_error(502)
            return
        finally:
            conn.close()

        self.send_response(resp.status, resp.reason)
        for name, value in resp.getheaders():
            lower = name.lower()
            if lower in HOP_BY_HOP or lower == "content-length":
                continue
            self.send_header(name, value)
        # Keep the upstream Content-Length (HEAD has it with an empty body).
        upstream_length = resp.getheader("Content-Length")
        if upstream_length is not None:
            self.send_header("Content-Length", upstream_length)
        elif self.command != "HEAD":
            self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(payload)

    do_GET = do_POST = do_PATCH = do_PUT = do_DELETE = do_HEAD = _forward


def build_parser():
    parser = argparse.ArgumentParser(
        description="Loopback reverse proxy that injects X-Forwarded-Proto: https."
    )
    parser.add_argument("--listen", default=DEFAULT_LISTEN, help="host:port (loopback only)")
    parser.add_argument("--upstream", default=DEFAULT_UPSTREAM, help="host:port (loopback only)")
    parser.add_argument(
        "--upstream-host",
        default=DEFAULT_UPSTREAM_HOST,
        help="value sent as the Host header upstream",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        help="upstream timeout in seconds (Zulip long-polls for 90 s)",
    )
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        listen = parse_loopback_address(args.listen, "--listen")
        upstream = parse_loopback_address(args.upstream, "--upstream")
    except AddressError as err:
        print(f"proxy: {err}", file=sys.stderr)
        return 2
    server = ProxyServer(listen, upstream, args.upstream_host, args.timeout)
    print(f"proxy: listening on {args.listen}", file=sys.stderr)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
