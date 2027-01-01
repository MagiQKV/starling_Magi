#!/usr/bin/env python3
"""A decoding TCP proxy for the Minecraft 26.3 protocol (offline mode, no
encryption): clients connect to LISTEN, it forwards to TARGET and records
every packet in both directions as JSON lines (time, direction, state, id,
name, size and the payload), following the connection state through the
handshake, login, configuration and play (and back to configuration).

  net_capture.py proxy --listen 25570 --target localhost:25565 --out capture.jsonl

The packet names come from crates/sunrise-protocol/src/ids.rs, which is
generated from vanilla's packets report. `summary` prints what a capture
contains, `diff` compares the packet sequences of two captures (for example
Sunrise hosting and a vanilla server serving the same world). Use `proxy
--full --seal` and `diff --order` for exact clientbound comparisons.
"""
import argparse
import json
import re
import signal
import socket
import sys
import threading
import time
import zlib
from collections import Counter, deque
from itertools import count
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
STATES = ["handshake", "status", "login", "configuration", "play"]
MAX_INFLATED = 8 * 1024 * 1024
DRAIN_SECONDS = 1


def load_names(path=ROOT / "crates/sunrise-protocol/src/ids.rs"):
    """{(state, direction): [name by id]} from the generated id tables."""
    text = path.read_text()
    names = {}
    for state in STATES:
        block = re.search(r"pub mod %s \{(.*?)\n\}" % state, text, re.S)
        if not block:
            continue
        for direction in ("clientbound", "serverbound"):
            part = re.search(r"pub mod %s \{.*?NAMES: &\[&str\] = &\[(.*?)\];" % direction,
                             block.group(1), re.S)
            if part:
                names[(state, direction)] = re.findall(r'"([^"]+)"', part.group(1))
    return names


def read_varint(data, pos):
    value = shift = 0
    while True:
        if pos >= len(data):
            raise IndexError("truncated varint")
        b = data[pos]
        pos += 1
        value |= (b & 0x7F) << shift
        shift += 7
        if not b & 0x80:
            if value & 0x80000000:
                value -= 1 << 32
            return value, pos
        if shift > 35:
            raise ValueError("varint too long")


def read_varint5(data, pos):
    value = shift = 0
    while True:
        if pos >= len(data):
            raise IndexError("truncated varint")
        b = data[pos]
        pos += 1
        value |= (b & 0x7F) << shift
        shift += 7
        if not b & 0x80:
            if value & 0x80000000:
                value -= 1 << 32
            return value, pos
        if shift >= 35:
            raise ValueError("varint too long")


class Session:
    """The state both directions of one connection share."""

    def __init__(self, conn_id, out, names, lock, full, swallow=None, after_forward=None, sockets=()):
        self.id = conn_id
        self.state = {"clientbound": "handshake", "serverbound": "handshake"}
        self.threshold = -1
        self.out = out
        self.names = names
        self.lock = lock
        self.full = full
        self.swallow = swallow
        self.after_forward = after_forward
        self.start = time.time()
        self.closed = threading.Event()
        self._open_pipes = 2
        self._sockets = tuple(sockets)
        self._sock_lock = threading.Lock()
        self._sockets_closed = False

    def shutdown(self):
        """Shut down both sides of the connection so blocked pipes wake and exit."""
        with self._sock_lock:
            if self._sockets_closed:
                return
            for sock in self._sockets:
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    def pipe_done(self, src, dst):
        sockets = self._sockets or (src, dst)
        with self._sock_lock:
            if not self._sockets_closed:
                for sock in sockets:
                    try:
                        sock.shutdown(socket.SHUT_RDWR)
                    except OSError:
                        pass
            self._open_pipes -= 1
            if self._open_pipes == 0 and not self._sockets_closed:
                self._sockets_closed = True
                for sock in sockets:
                    try:
                        sock.close()
                    except OSError:
                        pass
        self.closed.set()

    def name(self, direction, packet_id):
        table = self.names.get((self.state[direction], direction), [])
        return table[packet_id] if 0 <= packet_id < len(table) else f"unknown_{packet_id}"

    def record(self, direction, packet_id, payload):
        state = self.state[direction]
        name = self.name(direction, packet_id)
        entry = {
            "conn": self.id,
            "t": round(time.time() - self.start, 4),
            "dir": "s2c" if direction == "clientbound" else "c2s",
            "state": state,
            "id": packet_id,
            "name": name,
            "size": len(payload),
        }
        if self.full or len(payload) <= 4096:
            entry["data"] = payload.hex()
        else:
            entry["head"] = payload[:512].hex()
        with self.lock:
            self.out.write(json.dumps(entry) + "\n")
            self.out.flush()
        self.transition(direction, name, payload)

    def transition(self, direction, name, payload):
        s = self.state
        if direction == "serverbound":
            if s["serverbound"] == "handshake" and name == "intention":
                pos = read_varint(payload, 0)[1]
                length, pos = read_varint(payload, pos)
                intent = read_varint(payload, pos + length + 2)[0]
                nxt = {1: "status", 2: "login", 3: "login"}.get(intent, "login")
                s["serverbound"] = s["clientbound"] = nxt
            elif s["serverbound"] == "login" and name == "login_acknowledged":
                s["serverbound"] = s["clientbound"] = "configuration"
            elif s["serverbound"] == "configuration" and name == "finish_configuration":
                s["serverbound"] = s["clientbound"] = "play"
            elif s["serverbound"] == "play" and name == "configuration_acknowledged":
                s["serverbound"] = s["clientbound"] = "configuration"
        elif s["clientbound"] == "login" and name == "login_compression":
            self.pending_threshold = read_varint(payload, 0)[0]


class Pipe(threading.Thread):
    def __init__(self, session, direction, src, dst):
        super().__init__(daemon=True)
        self.session, self.direction, self.src, self.dst = session, direction, src, dst

    def frames(self):
        buffer = b""
        s = self.session
        while True:
            chunk = self.src.recv(1 << 16)
            if not chunk:
                return
            buffer += chunk
            while True:
                try:
                    length, pos = read_varint(buffer, 0)
                except IndexError:
                    break
                if len(buffer) < pos + length:
                    break
                raw_frame = buffer[:pos + length]
                body, buffer = buffer[pos:pos + length], buffer[pos + length:]
                threshold = s.threshold
                if threshold >= 0:
                    size, p = read_varint(body, 0)
                    body = zlib.decompress(body[p:]) if size else body[p:]
                yield raw_frame, body

    def run(self):
        s = self.session
        try:
            for raw_frame, body in self.frames():
                packet_id, p = read_varint(body, 0)
                state = s.state[self.direction]
                name = s.name(self.direction, packet_id)
                payload = body[p:]
                drop = s.swallow is not None and s.swallow(s, self.direction, state, name, payload)
                s.record(self.direction, packet_id, payload)
                pending = getattr(s, "pending_threshold", None)
                if pending is not None:
                    s.threshold = pending
                    s.pending_threshold = None
                if not drop:
                    self.dst.sendall(raw_frame)
                    if s.after_forward is not None:
                        s.after_forward(s, self.direction, state, name, self.dst)
        except (OSError, ValueError, zlib.error) as e:
            with s.lock:
                s.out.write(json.dumps({"conn": s.id, "event": "error", "dir": self.direction,
                                        "error": str(e)}) + "\n")
                s.out.flush()
        finally:
            s.pipe_done(self.src, self.dst)


class SealedSession(Session):
    def __init__(self, conn_id, names, sockets, recorder):
        super().__init__(conn_id, None, names, None, recorder.full, sockets=sockets)
        self.recorder = recorder
        self.tickets = count()
        self.failure = None

    def shutdown(self):
        with self._sock_lock:
            if not self._open_pipes:
                return
            self.failure = self.failure or "proxy stopped before both directions reached EOF"
            for sock in self._sockets:
                try:
                    sock.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

    def pipe_done(self, dst, direction, failure):
        with self._sock_lock:
            if failure is not None:
                self.failure = self.failure or f"{direction}: {failure}"
            try:
                dst.shutdown(socket.SHUT_WR)
            except OSError as exc:
                self.failure = self.failure or f"{direction} half-close failed: {exc}"
            self._open_pipes -= 1
            if self._open_pipes == 0:
                for sock in self._sockets:
                    sock.close()
                self.closed.set()


class SealedPipe(Pipe):
    def run(self):
        s = self.session
        failure = "pipe exited unexpectedly"
        try:
            while True:
                chunk = self.src.recv(1 << 16)
                # Stamp before sendall so a peer's immediate reply replays after its trigger.
                ticket = next(s.tickets)
                if chunk:
                    self.dst.sendall(chunk)
                s.recorder.offer(s, ticket, time.time() - s.start, self.direction, chunk)
                if not chunk:
                    break
            failure = None
        except OSError as exc:
            failure = str(exc)
        finally:
            s.pipe_done(self.dst, self.direction, failure)


class SealedDecoder:
    def __init__(self, session, writer):
        self.session, self.writer = session, writer
        self.expected = 0
        self.held = {}
        self.partial = {}

    def discard(self):
        charge = sum(len(chunk) + 256 for _, _, chunk in self.held.values())
        charge += sum(map(len, self.partial.values()))
        self.held.clear()
        self.partial.clear()
        self.writer.release(charge)

    def consume(self, elapsed, direction, chunk):
        old = self.partial.pop(direction, b"")
        combined = 0
        try:
            if not chunk:
                if old:
                    raise ValueError("connection ended inside a frame")
                return
            if old:
                self.writer.reserve(len(old) + len(chunk))
                combined = len(old) + len(chunk)
                chunk = old + chunk
            view = memoryview(chunk)
            pos = 0
            while pos < len(view):
                length = 0
                for width, byte in enumerate(view[pos:pos + 3], 1):
                    length |= (byte & 0x7F) << (7 * (width - 1))
                    if byte < 0x80:
                        break
                else:
                    if len(view) - pos >= 3:
                        raise ValueError("invalid frame length")
                    break
                if length == 0:
                    raise ValueError("invalid frame length")
                end = pos + width + length
                if end > len(view):
                    break
                self.record(elapsed, direction, view[pos + width:end])
                pos = end
            if pos != len(view):
                self.writer.reserve(len(view) - pos)
                self.partial[direction] = bytes(view[pos:])
        finally:
            self.writer.release(len(old) + combined)

    def record(self, elapsed, direction, body):
        s = self.session
        inflated_charge = 0
        try:
            if s.threshold >= 0:
                size, pos = read_varint5(body, 0)
                body = body[pos:]
                if size:
                    if not s.threshold <= size <= MAX_INFLATED:
                        raise ValueError("invalid declared inflated packet length")
                    self.writer.reserve(size + 1)
                    inflated_charge = size + 1
                    decoder = zlib.decompressobj()
                    body = memoryview(decoder.decompress(body, inflated_charge))
                    if len(body) != size or not decoder.eof or decoder.unused_data:
                        raise ValueError("inflated packet length disagrees with frame")
            if not body:
                return
            packet_id, pos = read_varint5(body, 0)
            state, name = s.state[direction], s.name(direction, packet_id)
            payload = body[pos:]
            s.transition(direction, name, payload)
            if direction == "clientbound" and state == "login" and name == "login_compression":
                s.threshold = s.pending_threshold
            self.writer.write(s.id, elapsed, direction, state, packet_id, name, payload)
        finally:
            self.writer.release(inflated_charge)


class SealedWriter:
    def __init__(self, out, full, budget=32 * 1024 * 1024):
        self.out, self.full, self.budget = out, full, budget
        self.pending = deque()
        self.retained = 0
        self.incomplete = {}
        self.invalidated = set()
        self.error = None
        self.done = False
        self.ready = threading.Condition()
        self.worker = threading.Thread(target=self.run, daemon=True)
        self.worker.start()

    def offer(self, session, ticket, elapsed, direction, chunk):
        charge = len(chunk) + 256
        with self.ready:
            if self.error or session.id in self.incomplete:
                return
            if self.retained + charge > self.budget:
                self.incomplete[session.id] = "recording queue overflow"
                self.invalidated.add(session.id)
            else:
                self.retained += charge
                self.pending.append((session, ticket, elapsed, direction, chunk))
            self.ready.notify()

    def reserve(self, size):
        with self.ready:
            if self.retained + size > self.budget:
                raise ValueError("recording decode budget exceeded")
            self.retained += size

    def release(self, size):
        with self.ready:
            self.retained -= size

    def write(self, conn, elapsed, direction, state, packet_id, name, payload):
        row = {"conn": conn, "t": round(elapsed, 4), "dir": "s2c" if direction == "clientbound" else "c2s",
               "state": state, "id": packet_id, "name": name, "size": len(payload)}
        if self.full or len(payload) <= 4096:
            row["data"] = payload.hex()
        else:
            row["head"] = payload[:512].hex()
        self.out.write(json.dumps(row) + "\n")
        self.out.flush()

    def run(self):
        decoders = {}
        try:
            while True:
                with self.ready:
                    self.ready.wait_for(lambda: self.pending or self.invalidated or self.done)
                    invalidated, self.invalidated = self.invalidated, set()
                    entry = self.pending.popleft() if self.pending else None
                    if entry is None and not invalidated and self.done:
                        break
                for conn in invalidated:
                    decoder = decoders.pop(conn, None)
                    if decoder is not None:
                        decoder.discard()
                if entry is None:
                    continue
                session, ticket, elapsed, direction, chunk = entry
                if session.id in self.incomplete:
                    self.release(len(chunk) + 256)
                    continue
                decoder = decoders.get(session.id)
                if decoder is None:
                    decoder = decoders[session.id] = SealedDecoder(session, self)
                decoder.held[ticket] = (elapsed, direction, chunk)
                while decoder.expected in decoder.held:
                    elapsed, direction, chunk = decoder.held.pop(decoder.expected)
                    decoder.expected += 1
                    try:
                        decoder.consume(elapsed, direction, chunk)
                    except (IndexError, ValueError, zlib.error) as exc:
                        with self.ready:
                            self.incomplete.setdefault(session.id, f"{direction}: {exc}")
                        decoders.pop(session.id).discard()
                        break
                    finally:
                        self.release(len(chunk) + 256)
            for conn, decoder in decoders.items():
                if decoder.held or decoder.partial:
                    self.incomplete.setdefault(conn, "recording ended with undecoded bytes")
                decoder.discard()
        except Exception as exc:
            with self.ready:
                self.error = exc

    def finish(self):
        with self.ready:
            self.done = True
            self.ready.notify()
        self.worker.join()
        if self.error is not None:
            raise self.error
        return self.incomplete


class ProxyStop:
    """Stop handle returned by start_background.

    Supports .set() to request stop and .close() to request stop and wait until
    every active pipe has exited and the capture file is closed.
    """

    def __init__(self, event, thread):
        self._event = event
        self._thread = thread

    def set(self):
        self._event.set()

    def close(self):
        self._event.set()
        self._thread.join()


def serve(listen, target, out_path, full=False, ready=None, stop=None,
          swallow=None, after_forward=None, names=None, seal=False):
    if seal and (swallow is not None or after_forward is not None):
        raise ValueError("sealed recording does not support proxy hooks")
    names = load_names() if names is None else names
    host, port = target.rsplit(":", 1)
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as server:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind(("127.0.0.1", listen))
        server.listen()
        server.settimeout(0.5)
        lock = threading.Lock()
        conn_id = 0
        sessions = []
        pipes = []
        with open(out_path, "x" if seal else "a") as out:
            recorder = SealedWriter(out, full) if seal else None
            incomplete = {}
            if ready:
                ready.set()
            try:
                while not (stop and stop.is_set()):
                    try:
                        client, _ = server.accept()
                    except socket.timeout:
                        continue
                    conn_id += 1
                    try:
                        upstream = socket.create_connection((host, int(port)))
                    except OSError as e:
                        client.close()
                        if seal:
                            incomplete[conn_id] = f"upstream: {e}"
                        else:
                            with lock:
                                out.write(json.dumps({"conn": conn_id, "event": "error",
                                                      "error": f"upstream: {e}"}) + "\n")
                                out.flush()
                        continue
                    for sock in (client, upstream):
                        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    if seal:
                        session = SealedSession(conn_id, names, (client, upstream), recorder)
                        pipe_type = SealedPipe
                    else:
                        session = Session(conn_id, out, names, lock, full, swallow=swallow,
                                          after_forward=after_forward, sockets=(client, upstream))
                        pipe_type = Pipe
                    pair = (pipe_type(session, "serverbound", client, upstream),
                            pipe_type(session, "clientbound", upstream, client))
                    sessions.append(session)
                    for pipe in pair:
                        pipe.start()
                        pipes.append(pipe)
            finally:
                if seal:
                    deadline = time.monotonic() + DRAIN_SECONDS
                    for session in sessions:
                        session.closed.wait(max(0, deadline - time.monotonic()))
                for session in sessions:
                    session.shutdown()
                for pipe in pipes:
                    pipe.join()
                if seal:
                    incomplete.update(recorder.finish())
                    for session in sessions:
                        if session.failure:
                            incomplete.setdefault(session.id, session.failure)
            if seal:
                out.write(json.dumps({"event": "capture_end", "connections": conn_id,
                                      "incomplete": incomplete}) + "\n")


def start_background(listen, target, out_path, full=False,
                     swallow=None, after_forward=None, names=None, seal=False):
    """Run the proxy on a thread; returns a handle whose .set() stops it and .close() waits for shutdown."""
    ready, stop = threading.Event(), threading.Event()
    thread = threading.Thread(
        target=serve,
        args=(listen, target, out_path, full, ready, stop, swallow, after_forward, names, seal),
        daemon=True,
    )
    thread.start()
    ready.wait(5)
    return ProxyStop(stop, thread)


def load(path):
    return [json.loads(line) for line in Path(path).read_text().splitlines() if line.strip()]


def play_sessions(entries):
    """Connections that reached the play state."""
    return sorted({e["conn"] for e in entries if e.get("state") == "play"})


def summary(entries, conn=None):
    lines = []
    entries = [e for e in entries if not (isinstance(e, dict) and e.get("event") == "capture_end")]
    conns = [conn] if conn else sorted({e["conn"] for e in entries})
    for c in conns:
        mine = [e for e in entries if e["conn"] == c and "name" in e]
        lines.append(f"connection {c}: {len(mine)} packets")
        counts = Counter((e["dir"], e["state"], e["name"]) for e in mine)
        for (d, s, n), k in sorted(counts.items()):
            size = sum(e["size"] for e in mine if (e["dir"], e["state"], e["name"]) == (d, s, n))
            lines.append(f"  {d} {s:13} {n:40} x{k:<6} {size} bytes")
        for e in entries:
            if e["conn"] == c and e.get("event") == "error":
                lines.append(f"  error ({e.get('dir')}): {e['error']}")
    return "\n".join(lines)


def sequence(entries, conn, direction="s2c", until="player_position"):
    """Packet names in order, up to and including the first `until`."""
    out = []
    for e in entries:
        if isinstance(e, dict) and e.get("event") == "capture_end":
            continue
        if e["conn"] != conn or e.get("dir") != direction or "name" not in e:
            continue
        out.append(f"{e['state']}/{e['name']}")
        if e["name"] == until and e["state"] == "play":
            break
    return out


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("proxy")
    p.add_argument("--listen", type=int, required=True)
    p.add_argument("--target", required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--full", action="store_true", help="keep every payload in full")
    p.add_argument("--seal", action="store_true", help="use a new output file and write a footer on clean stop")
    s = sub.add_parser("summary")
    s.add_argument("capture", type=Path)
    d = sub.add_parser("diff")
    d.add_argument("a", type=Path)
    d.add_argument("b", type=Path)
    d.add_argument("--until", help="end the legacy name comparison at this play packet (default: player_position)")
    d.add_argument("--order", action="store_true", help="compare full clientbound bytes and bundle order per connection")
    d.add_argument("--between", nargs=2, metavar=("START", "END"),
                   help="compare exclusively between unique play NAME:HEX anchors with --order")
    d.add_argument("--between-b", nargs=2, metavar=("START", "END"),
                   help="use these anchors for B with --between")
    d.add_argument("--ignore", action="append", default=[], metavar="NAME[,NAME...]",
                   help="omit named clientbound packets from the selected window with --order")
    d.add_argument("--allow-unequal-ignored", action="store_true",
                   help="allow different counts of excluded packets with --ignore")
    d.add_argument("--mask", action="append", default=[], metavar="PACKET.FIELD[,PACKET.FIELD...]",
                   help="mask named fields with --order (add_entity.uuid, add_entity.velocity,"
                        " add_entity.rotation, set_entity_motion.velocity, set_time.game_time,"
                        " set_time.clock_values)")
    d.add_argument("--all", action="store_true", help="show all differing hunks with --order")
    d.add_argument("--allow-unsealed", action="store_true",
                   help="compare captures without a completion footer with --order and warn")
    args = parser.parse_args(argv)
    if args.command == "proxy":
        if args.seal:
            stop = threading.Event()
            previous = {sig: signal.signal(sig, lambda *_: stop.set())
                        for sig in (signal.SIGINT, signal.SIGTERM)}
            try:
                serve(args.listen, args.target, args.out, args.full, stop=stop, seal=True)
            finally:
                for sig, handler in previous.items():
                    signal.signal(sig, handler)
        else:
            serve(args.listen, args.target, args.out, args.full)
    elif args.command == "summary":
        print(summary(load(args.capture)))
    else:
        if args.between_b and not args.between:
            parser.error("--between-b requires --between")
        if args.allow_unequal_ignored and not args.ignore:
            parser.error("--allow-unequal-ignored requires --ignore")
        if args.order:
            if args.until is not None:
                parser.error("--until is only for the legacy diff")
            if __package__:
                from .net_capture_order import compare
            else:
                sys.path.insert(0, str(Path(__file__).resolve().parent))
                from net_capture_order import compare
            try:
                names = load_names()
            except (OSError, ValueError) as exc:
                print(f"Invalid capture: could not load packet names: {exc}")
                return 2
            return compare(args.a, args.b, names, args.between, args.between_b,
                           args.ignore, args.allow_unequal_ignored, masks=args.mask,
                           all_hunks=args.all, allow_unsealed=args.allow_unsealed)
        if args.between or args.ignore or args.mask or args.all or args.allow_unsealed:
            parser.error("--between, --ignore, --mask, --all and --allow-unsealed require --order")
        import difflib
        a, b = load(args.a), load(args.b)
        until = args.until if args.until is not None else "player_position"
        sa = sequence(a, play_sessions(a)[0], until=until)
        sb = sequence(b, play_sessions(b)[0], until=until)
        sys.stdout.writelines(difflib.unified_diff([x + "\n" for x in sa], [x + "\n" for x in sb],
                                                   str(args.a), str(args.b)))


if __name__ == "__main__":
    raise SystemExit(main())
