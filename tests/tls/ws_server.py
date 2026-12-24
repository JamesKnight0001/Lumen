"""A WebSocket server on a loopback port, with or without TLS, for `ws_client.py`."""
from __future__ import annotations

import base64
import errno
import hashlib
import socket
import ssl
import struct
import threading

TEXT, BINARY, CLOSE, PING, PONG = 1, 2, 8, 9, 10


def frame(opcode: int, data: bytes) -> bytes:
    n = len(data)
    if n < 126:
        head = struct.pack("!BB", 0x80 | opcode, n)
    elif n < 65536:
        head = struct.pack("!BBH", 0x80 | opcode, 126, n)
    else:
        head = struct.pack("!BBQ", 0x80 | opcode, 127, n)
    return head + data


class Connection:
    def __init__(self, sock: ssl.SSLSocket):
        self.sock, self.inbox = sock, b""

    def read(self, n: int) -> bytes:
        parts, have = [self.inbox], len(self.inbox)
        while have < n:
            part = self.sock.recv(65536)
            if not part:
                raise EOFError
            parts.append(part)
            have += len(part)
        data = b"".join(parts)
        self.inbox = data[n:]
        return data[:n]

    def request(self) -> tuple[str, dict[str, str]]:
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += self.read(1)
        lines = head.decode("ascii").split("\r\n")
        fields = (line.split(": ", 1) for line in lines[1:] if line)
        return lines[0], {name.lower(): value for name, value in fields}

    def message(self) -> tuple[int, bytes]:
        first, second = self.read(2)
        assert first & 0x80 and second & 0x80, "a client sends whole, masked frames"
        n = second & 0x7F
        if n == 126:
            n, = struct.unpack("!H", self.read(2))
        elif n == 127:
            n, = struct.unpack("!Q", self.read(8))
        mask = self.read(4)
        data = self.read(n)
        wide = int.from_bytes(data, "little") ^ int.from_bytes((mask * (n // 4 + 1))[:n], "little")
        return first & 0x0F, wide.to_bytes(n, "little")


def listen() -> tuple[int, list[socket.socket]]:
    """A free port on 127.0.0.1 and, where there is IPv6, on ::1. `localhost`
    can be both, and Windows takes two seconds to see that one of them is closed."""
    while True:
        first = socket.create_server(("127.0.0.1", 0), backlog=64)
        port = first.getsockname()[1]
        try:
            return port, [first, socket.create_server(("::1", port), family=socket.AF_INET6, backlog=64)]
        except OSError as e:
            if e.errno != errno.EADDRINUSE:
                return port, [first]
            first.close()


class Server:
    """Serves until the block ends. `faults` has what clients did wrong.
    Without a certificate it answers as a server without TLS does, or with
    `plain_websocket` it speaks `ws://`. `tls` is the oldest version it takes."""

    def __init__(self, certificate: str | None, plain_websocket: bool = False,
                 tls: ssl.TLSVersion = ssl.TLSVersion.TLSv1_2):
        self.context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.context.minimum_version = tls
        self.plain = certificate is None
        self.plain_websocket = plain_websocket
        if certificate:
            self.context.load_cert_chain(certificate)
        self.context.sni_callback = lambda sock, name, _: setattr(sock, "asked_for", name)
        self.port, self.listeners = listen()
        self.faults: list[str] = []
        self.serving: list[threading.Thread] = []

    def __enter__(self) -> Server:
        for listener in self.listeners:
            threading.Thread(target=self.accept, args=(listener,), daemon=True).start()
        return self

    def __exit__(self, *_) -> None:
        for listener in self.listeners:
            listener.close()

    def accept(self, listener: socket.socket) -> None:
        while True:
            try:
                sock, _ = listener.accept()
            except OSError:
                return
            thread = threading.Thread(target=self.serve, args=(sock,), daemon=True)
            thread.start()
            self.serving.append(thread)

    def seen(self) -> list[str]:
        """What went wrong with the clients until now, which have ended."""
        while self.serving:
            self.serving.pop().join(timeout=60)
        faults, self.faults = self.faults, []
        return faults

    def serve(self, raw: socket.socket) -> None:
        raw.settimeout(60)
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        try:
            if self.plain and not self.plain_websocket:
                raw.recv(4096)
                raw.sendall(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                raw.close()
                return
            sock = raw if self.plain else self.context.wrap_socket(raw, server_side=True)
        except OSError:
            raw.close()   # the client refused the certificate
            return
        path = "?"
        try:
            with sock:
                line, headers = Connection.request(connection := Connection(sock))
                path = line.split(" ")[1]
                if headers["host"] not in [f"{name}:{self.port}" for name in ("localhost", "127.0.0.1", "[::1]")]:
                    self.faults.append(f"Host: {headers['host']}")
                if path == "/refuse":
                    sock.sendall(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                    return
                accept = hashlib.sha1((headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode())
                answer = ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                          f"sec-websocket-ACCEPT:  {base64.b64encode(accept.digest()).decode()} \r\n\r\n").encode()
                self.talk(connection, path, answer)
        except (OSError, EOFError, AssertionError) as e:
            self.faults.append(f"{path}: {type(e).__name__} {e}")

    def talk(self, connection: Connection, path: str, answer: bytes) -> None:
        sock = connection.sock
        if path == "/joined?a=1":
            sock.sendall(answer + frame(TEXT, b"with the handshake"))
            sock.sendall(frame(TEXT, b"two") + frame(BINARY, b"in one"))
        elif path == "/cut":
            # The connection ends inside of a message, without a goodbye.
            sock.sendall(answer + frame(TEXT, b"whole") + frame(TEXT, b"half of it")[:6])
            sock.shutdown(socket.SHUT_RDWR)
            return
        else:
            sock.sendall(answer)
        if path == "/name":
            sock.sendall(frame(TEXT, str(getattr(sock, "asked_for", None)).encode()))
        elif path == "/control":
            sock.sendall(frame(PING, b"there?") + frame(PONG, b"here") + frame(TEXT, b"") + frame(CLOSE, b"\x03\xe8"))
        while True:
            opcode, data = connection.message()
            if opcode == CLOSE:
                # A client says goodbye in TLS too, or an attacker could cut a
                # connection without anybody noticing. `recv` raises then.
                if connection.inbox or sock.recv(1):
                    self.faults.append(f"{path}: data after the close message")
                return
            reply = frame(opcode, data)
            if path == "/slow":
                for i in range(len(reply)):
                    sock.sendall(reply[i:i + 1])
            else:
                sock.sendall(reply)
