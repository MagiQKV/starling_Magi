"""Clientbound order checks for net_capture JSONL files."""
from __future__ import annotations

import json
import sys
from collections import Counter
from dataclasses import dataclass, replace
from difflib import SequenceMatcher
from itertools import zip_longest

MAX_BUNDLE_PACKETS = 4096
MAX_ALIGNMENT_CELLS = 4_000_000
MASK_FIELDS = {
    "add_entity": frozenset({"uuid", "velocity", "rotation"}),
    "set_entity_motion": frozenset({"velocity"}),
    "set_time": frozenset({"game_time", "clock_values"}),
}


def read_varint(data, start, bits=32):
    value = 0
    for shift, byte in enumerate(data[start:start + (bits + 6) // 7]):
        value |= (byte & 0x7F) << (7 * shift)
        if byte < 0x80 and value < 1 << bits:
            signed = value if value < 1 << (bits - 1) else value - (1 << bits)
            return signed, start + shift + 1
    raise ValueError("invalid VarInt" if bits == 32 else "invalid VarLong")


def login_name(data):
    size, start = read_varint(data, 0)
    if not 0 < size <= 64 or len(data) != start + size + 16:
        raise ValueError("invalid login hello username or UUID")
    return data[start:start + size].decode("utf-8")


@dataclass(frozen=True)
class Packet:
    ordinal: int
    state: str
    id: int
    name: str
    data: bytes
    bundle: str
    masked_data: bytes | None = None

    def comparison_data(self):
        return self.data if self.masked_data is None else self.masked_data

    def key(self):
        return self.state, self.id, self.comparison_data(), self.bundle

    def describe(self):
        group = f" bundle={self.bundle}" if self.bundle else ""
        return (f"packet {self.ordinal} {self.state}/{self.name} (id={self.id}){group}"
                f" len={len(self.data)} hex={self.data[:24].hex()}")


def velocity_end(data, start):
    # LpVec3 in crates/sunrise-protocol/src/buf.rs uses a zero marker or six bytes plus optional scale.
    if data[start] == 0:
        return start + 1
    end = start + 6
    if end > len(data):
        raise ValueError("truncated LpVec3")
    return read_varint(data, end)[1] if data[start] & 4 else end


def mask_set_time(data, fields):
    count, pos = read_varint(data, 8)
    if not 0 <= count <= (len(data) - pos) // 10:
        raise ValueError("invalid clock count")
    parts = [data[8:pos] if "game_time" in fields else data[:pos]]
    for _ in range(count):
        _, key_end = read_varint(data, pos)
        _, ticks_end = read_varint(data, key_end, bits=64)
        end = ticks_end + 8
        if end > len(data):
            raise ValueError("truncated clock state")
        parts.append(data[pos:key_end])
        if "clock_values" not in fields:
            parts.append(data[key_end:ticks_end + 4])
        parts.append(data[ticks_end + 4:end])
        pos = end
    if pos != len(data):
        raise ValueError("trailing bytes")
    return b"".join(parts)


def mask_packet(packet, fields):
    data = packet.data
    try:
        if packet.name == "set_time":
            return replace(packet, masked_data=mask_set_time(data, fields))
        _, id_end = read_varint(data, 0)
        if packet.name == "add_entity":
            uuid_end = id_end + 16
            _, kind_end = read_varint(data, uuid_end)
            velocity_start = kind_end + 24
            end = velocity_end(data, velocity_start)
            rotation_end = end + 3
            _, packet_end = read_varint(data, rotation_end)
            parts = (data[:id_end],
                     b"" if "uuid" in fields else data[id_end:uuid_end],
                     data[uuid_end:velocity_start],
                     b"" if "velocity" in fields else data[velocity_start:end],
                     b"" if "rotation" in fields else data[end:rotation_end],
                     data[rotation_end:packet_end])
        else:
            packet_end = velocity_end(data, id_end)
            parts = (data[:id_end],)
        if packet_end != len(data):
            raise ValueError("trailing bytes")
    except (IndexError, ValueError) as exc:
        raise ValueError(f"packet {packet.ordinal}: invalid {packet.name} layout") from exc
    return replace(packet, masked_data=b"".join(parts))


def hex_data(value):
    if not isinstance(value, str):
        raise ValueError("missing full payload, record with --full")
    data = bytes.fromhex(value)
    if data.hex() != value:
        raise ValueError("payload must use canonical lowercase hex")
    return data


def read_capture(path, names, allow_unsealed=False):
    connections = {}
    bundle_starts = {}
    players = {}
    footer = None
    with path.open(encoding="utf-8", newline="") as capture:
        for lineno, line in enumerate(capture, 1):
            try:
                if footer is not None:
                    raise ValueError("data after capture footer")
                if not line.endswith("\n"):
                    raise ValueError("unterminated JSON line")
                row = json.loads(line)
                if not isinstance(row, dict):
                    raise ValueError("expected a JSON object")
                event = row.get("event")
                if event == "capture_end":
                    footer = row
                    continue
                if event == "error":
                    raise ValueError(f"connection {row.get('conn')}: {row.get('error')}")
                if event is not None or row.get("injected"):
                    raise ValueError("unexpected capture event or injected packet")
                conn, direction, state, packet_id, name, size = (
                    row[key] for key in ("conn", "dir", "state", "id", "name", "size")
                )
                if type(conn) is not int or conn < 1:
                    raise ValueError("invalid connection id")
                if direction not in ("s2c", "c2s") or not isinstance(state, str):
                    raise ValueError("invalid packet direction or state")
                table = names.get((state, "clientbound" if direction == "s2c" else "serverbound"), [])
                if type(packet_id) is not int or not 0 <= packet_id < len(table) or table[packet_id] != name:
                    raise ValueError("unknown packet state, id or name")
                data = hex_data(row.get("data"))
                if type(size) is not int or len(data) != size:
                    raise ValueError("payload size disagrees with data")
                packets = connections.setdefault(conn, [])
                if direction == "c2s":
                    if state == "login" and name == "hello":
                        if conn in players:
                            raise ValueError(f"duplicate login hello on connection {conn}")
                        players[conn] = login_name(data)
                    continue
                ordinal = len(packets) + 1
                group = ""
                opened = bundle_starts.get(conn)
                if state == "play" and name == "bundle_delimiter":
                    if data:
                        raise ValueError("bundle delimiter has a payload")
                    if opened is None:
                        bundle_starts[conn] = ordinal
                        group = "open"
                    else:
                        del bundle_starts[conn]
                        group = "close"
                elif opened is not None:
                    if state != "play" or name == "start_configuration":
                        raise ValueError("bundle contains a protocol state change")
                    if ordinal - opened > MAX_BUNDLE_PACKETS:
                        raise ValueError(f"bundle exceeds {MAX_BUNDLE_PACKETS} members")
                    group = "member"
                packets.append(Packet(ordinal, state, packet_id, name, data, group))
            except (KeyError, ValueError, RecursionError) as exc:
                raise ValueError(f"{path}:{lineno}: {exc}") from exc
    if footer is None:
        if not allow_unsealed:
            raise ValueError(f"{path}: missing capture footer, record with --seal")
        print(f"Warning: {path}: completeness is not verified (unsealed capture)", file=sys.stderr)
    else:
        incomplete = footer.get("incomplete")
        if not isinstance(incomplete, dict):
            raise ValueError(f"{path}: missing duplex completion status, recapture with --seal")
        if incomplete:
            reasons = ", ".join(f"connection {conn}: {reason}" for conn, reason in incomplete.items())
            raise ValueError(f"{path}: incomplete capture ({reasons})")
        count = footer.get("connections")
        if (type(count) is not int or count != len(connections)
                or any(conn != i for i, conn in enumerate(sorted(connections), 1))):
            raise ValueError(f"{path}: connection ids disagree with capture footer")
    if bundle_starts:
        raise ValueError(f"{path}: unclosed play bundle on connection {min(bundle_starts)}")
    if not connections:
        raise ValueError(f"{path}: no clientbound connections")
    keyed = {}
    appearances = Counter()
    for conn, packets in sorted(connections.items()):
        if not packets:
            raise ValueError(f"{path}: connection {conn} has no clientbound packets")
        if conn in players:
            player = players[conn]
            appearances[player] += 1
            key = ("login", player, appearances[player])
        else:
            key = ("accept", conn, 0)
        keyed[key] = packets
    return keyed


def parse_anchors(anchors):
    parsed = []
    for anchor in anchors or ():
        name, sep, encoded = anchor.partition(":")
        if not name or not sep:
            raise ValueError(f"expected NAME:HEX window anchor, got {anchor!r}")
        parsed.append((name, hex_data(encoded)))
    return parsed


def window(packets, anchors):
    if not anchors:
        return packets
    positions = []
    for name, data in anchors:
        anchor = f"{name}:{data.hex()}"
        matches = [i for i, packet in enumerate(packets)
                   if packet.state == "play" and packet.name == name and packet.data == data]
        if len(matches) != 1:
            raise ValueError(f"window anchor {anchor!r} matched {len(matches)} packets; expected one")
        pos = matches[0]
        if packets[pos].bundle:
            raise ValueError(f"window anchor {anchor!r} cuts a bundle")
        positions.append(pos)
    start, end = positions
    if start >= end:
        raise ValueError("window anchors are out of order")
    return packets[start + 1:end]


def safe_print(line, *, file=None):
    stream = sys.stdout if file is None else file
    encoding = getattr(stream, "encoding", None) or "utf-8"
    try:
        print(line, file=stream)
    except UnicodeEncodeError:
        print(line.encode(encoding, errors="backslashreplace").decode(encoding), file=stream)


def connection_label(key):
    kind, value, ordinal = key
    return f"Connection {value}" if kind == "accept" else f"Connection {value!r} login #{ordinal}"


def report_packet_pair(a, b, show_ends=False):
    for side, packet in (("A", a), ("B", b)):
        if packet is not None or show_ends:
            safe_print(f"  {side} {packet.describe() if packet is not None else '<end>'}")
    if a is not None and b is not None:
        x, y = a.comparison_data(), b.comparison_data()
        if x != y:
            offset = next(i for i, (m, n) in enumerate(zip_longest(x, y)) if m != n)
            body = "masked payload" if a.masked_data is not None or b.masked_data is not None else "payload"
            safe_print(f"  First differing {body} byte offset: {offset}")


def report_first_difference(label, left, right):
    for a, b in zip_longest(left, right):
        if a is not None and b is not None and a.key() == b.key():
            continue
        safe_print(f"{label}, first clientbound difference")
        report_packet_pair(a, b, show_ends=True)
        return True
    return False


def describe_span(packets, start, end):
    if start == end:
        return f"before packet {packets[start].ordinal}" if start < len(packets) else "end of compared range"
    if end == start + 1:
        return f"packet {packets[start].ordinal}"
    return f"packets {packets[start].ordinal}-{packets[end - 1].ordinal}"


def report_all_differences(label, left, right):
    a, b = [packet.key() for packet in left], [packet.key() for packet in right]
    if a == b:
        return False
    head = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    tail = 0
    while tail < min(len(a), len(b)) - head and a[-1 - tail] == b[-1 - tail]:
        tail += 1
    mid_a, mid_b = a[head:len(a) - tail], b[head:len(b) - tail]
    if len(mid_a) * len(mid_b) > MAX_ALIGNMENT_CELLS:
        # SequenceMatcher is quadratic on repeated packets: past the bound, differences are reported by position.
        safe_print(f"{label}, region too large to align, compared by position: "
                   f"A {describe_span(left, head, len(a) - tail)}; B {describe_span(right, head, len(b) - tail)}")
        for packet_a, packet_b in zip_longest(left[head:len(a) - tail], right[head:len(b) - tail]):
            if packet_a is None or packet_b is None or packet_a.key() != packet_b.key():
                report_packet_pair(packet_a, packet_b)
        return True
    for op, start_a, end_a, start_b, end_b in SequenceMatcher(None, mid_a, mid_b, autojunk=False).get_opcodes():
        if op == "equal":
            continue
        start_a, end_a, start_b, end_b = start_a + head, end_a + head, start_b + head, end_b + head
        safe_print(f"{label}, {op} A {describe_span(left, start_a, end_a)}; B {describe_span(right, start_b, end_b)}")
        for packet_a, packet_b in zip_longest(left[start_a:end_a], right[start_b:end_b]):
            report_packet_pair(packet_a, packet_b)
    return True


def compare(a_path, b_path, names, a_anchors, b_anchors, ignore=(), allow_unequal_ignored=False,
            *, masks=(), all_hunks=False, allow_unsealed=False):
    ignored = {name for group in ignore for name in group.split(",")}
    requested = {mask for group in masks for mask in group.split(",")}
    fields_by_name = {}
    try:
        for mask in sorted(requested):
            name, _, field = mask.partition(".")
            if field not in MASK_FIELDS.get(name, ()):
                raise ValueError(f"unknown mask {mask!r}")
            if name in ignored:
                raise ValueError(f"cannot mask {mask!r} and ignore {name!r}")
            fields_by_name.setdefault(name, set()).add(field)
        clientbound = {name for (_, direction), table in names.items() if direction == "clientbound" for name in table}
        unknown = ignored - clientbound
        if unknown:
            raise ValueError(f"unknown ignored packet name(s): {', '.join(map(repr, sorted(unknown)))}")
        if "bundle_delimiter" in ignored:
            raise ValueError("bundle_delimiter cannot be ignored")
        anchors_a, anchors_b = parse_anchors(a_anchors), parse_anchors(b_anchors or a_anchors)
        left, right = (read_capture(path, names, allow_unsealed) for path in (a_path, b_path))
        counts = [{}, {}]
        masked = [Counter(), Counter()]
        for index, (path, connections, anchors) in enumerate(((a_path, left, anchors_a), (b_path, right, anchors_b))):
            for conn, packets in connections.items():
                try:
                    selected = []
                    removed = counts[index][conn] = Counter()
                    for packet in window(packets, anchors):
                        if packet.name in ignored:
                            removed[packet.name] += 1
                            continue
                        fields = fields_by_name.get(packet.name)
                        if fields and packet.state == "play":
                            packet = mask_packet(packet, fields)
                            masked[index][packet.name] += 1
                        selected.append(packet)
                    connections[conn] = selected
                except ValueError as exc:
                    raise ValueError(f"{path}: {connection_label(conn)}: {exc}") from exc
    except (OSError, ValueError) as exc:
        safe_print(f"Invalid capture: {exc}")
        return 2

    for name in sorted(ignored):
        a, b = (sum(removed[name] for removed in side.values()) for side in counts)
        safe_print(f"Ignored {name}: A={a}, B={b}")
    for mask in sorted(requested):
        name = mask.partition(".")[0]
        safe_print(f"Masked {mask}: A={masked[0][name]}, B={masked[1][name]}")
    report = report_all_differences if all_hunks else report_first_difference
    different = False
    for conn in sorted(left.keys() | right.keys()):
        label = connection_label(conn)
        if conn not in left or conn not in right:
            safe_print(f"{label} missing from {'A' if conn not in left else 'B'}")
            different = True
            continue
        if not allow_unequal_ignored:
            for name in sorted(ignored):
                a, b = (side[conn][name] for side in counts)
                if a != b:
                    safe_print(f"{label}, ignored {name} counts differ: A={a}, B={b}")
                    different = True
        if report(label, left[conn], right[conn]):
            different = True
    if different:
        return 1
    safe_print(f"Clientbound order and payloads match ({len(left)} connections)")
    return 0
