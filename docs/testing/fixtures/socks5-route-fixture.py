#!/usr/bin/env python3
"""Synthetic SOCKS5 proxy and web page for the browser network route procedure.

The proxy resolves the names in NAMES itself. The machine's own resolver does
not know these names, so a page that loads proves that the browser sent the
name to the proxy and did not look it up on this machine. The proxy prints one
line for each CONNECT. The web page shows which way it was reached.

Usage: socks5-route-fixture.py [--socks-port 1080] [--http-port 8089]
Only loopback addresses are used. Stop it with Ctrl+C.
"""
import argparse
import http.server
import socket
import socketserver
import struct
import sys
import threading

NAMES = {"routed.horizon.test": "127.0.0.1"}


def relay(source, target):
    try:
        while True:
            data = source.recv(65536)
            if not data:
                break
            target.sendall(data)
    except OSError:
        pass
    finally:
        for sock in (source, target):
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass


class Socks5(socketserver.BaseRequestHandler):
    def handle(self):
        client = self.request
        greeting = client.recv(2)
        if len(greeting) < 2 or greeting[0] != 5:
            return
        client.recv(greeting[1])
        client.sendall(b"\x05\x00")
        header = client.recv(4)
        if len(header) < 4 or header[1] != 1:
            client.sendall(b"\x05\x07\x00\x01" + b"\x00" * 6)
            return
        kind = header[3]
        if kind == 1:
            host = socket.inet_ntoa(client.recv(4))
        elif kind == 3:
            host = client.recv(client.recv(1)[0]).decode("ascii", "replace")
        else:
            client.sendall(b"\x05\x08\x00\x01" + b"\x00" * 6)
            return
        port = struct.unpack("!H", client.recv(2))[0]
        address = NAMES.get(host, host)
        print(f"CONNECT {host}:{port} kind={'name' if kind == 3 else 'ipv4'}", flush=True)
        try:
            upstream = socket.create_connection((address, port), timeout=10)
        except OSError:
            client.sendall(b"\x05\x04\x00\x01" + b"\x00" * 6)
            return
        client.sendall(b"\x05\x00\x00\x01" + b"\x00" * 6)
        threading.Thread(target=relay, args=(upstream, client), daemon=True).start()
        relay(client, upstream)


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = (
            "<!doctype html><title>Routed page</title>"
            f"<h1 id='route'>reached as {self.headers.get('Host', '?')}</h1>"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--socks-port", type=int, default=1080)
    parser.add_argument("--http-port", type=int, default=8089)
    arguments = parser.parse_args()
    socks = Server(("127.0.0.1", arguments.socks_port), Socks5)
    page = Server(("127.0.0.1", arguments.http_port), Page)
    threading.Thread(target=page.serve_forever, daemon=True).start()
    print(f"socks5 127.0.0.1:{arguments.socks_port} page 127.0.0.1:{arguments.http_port}", flush=True)
    try:
        socks.serve_forever()
    except KeyboardInterrupt:
        sys.exit(0)


if __name__ == "__main__":
    main()
