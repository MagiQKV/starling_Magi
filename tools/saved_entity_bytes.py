#!/usr/bin/env python3
"""Compare exact entity bytes from quiescent worlds after a flushed save and clean stop.

Reads region/ and entities/ under dimensions/<namespace>/<path>, the legacy
world root, DIM-1 and DIM1. Checks nested Passengers and legacy Riding records,
and refuses ambiguous empty-key list wrappers at entity positions. By default,
compare covers entity-region payloads and inventory plus terrain chunks with
nonempty saved entity lists. It ignores terrain-only region inventory and
chunks with absent or empty entity lists. A legacy entity-bearing terrain
chunk still carries its entire named payload, including unrelated fields.
--strict-terrain adds full region inventory and allocated zero-length terrain
slot comparisons, without comparing terrain-only payloads. Player files (including RootVehicle), level.dat,
pending portal arrivals, structure templates, POI, and entity data embedded
in items or block entities require separate witnesses. A missing slot cannot
distinguish a cleared record from one never written.

Modern dimension paths may contain storage directory names. Traversal classifies
region files by their immediate parent and accepts only recognized storage files
in the dimension tree. It refuses unknown files, invalid paths and symlinks.
Within the tree, POI region files and dimension data files (.dat and .dat_old, including nested
paths) are classified but excluded. Unreferenced .mcc sidecars have no chunk.
Offsets, header timestamps, compressed
bytes and inline/external placement are outside the byte comparison.

Codec 4 requires liblz4 and libxxhash. The native decoder refuses unusual
lz4-java compatibility blocks (including zero-offset matches) with exit 2.
Item coverage describes canonical saved shapes. UUID values do not prove origin
and populated components do not prove registry admission. Inspect coercions
separately and check canonical output after datafix. Capture manifests guard
against accidental truncation. A rewritten listing cannot prove source metadata.
Use dump for one record and extract for whole-world validation.

Exit 0 for success or identical captures, 1 for differences, 2 for errors.
"""

import argparse
import ctypes
import os
from ctypes.util import find_library
from collections import Counter
from functools import cache
from hashlib import sha256
import json
from pathlib import Path
import re
import stat
import struct
import sys
from uuid import UUID
import zlib


SECTOR = 4096
MAX_COMPRESSED = 64 << 20
MAX_OUTPUT = 1 << 30
REGION_NAME = re.compile(r"r\.([+-]?[0-9]+)\.([+-]?[0-9]+)\.mc[ar]")
SIDECAR_NAME = re.compile(r"c\.-?[0-9]+\.-?[0-9]+\.mcc")
DIMENSION_SEGMENT = re.compile(r"[a-z0-9_.-]+")
REGION_FOLDERS = ("region", "entities", "poi")
FIXED_WIDTH = {1: 1, 2: 2, 3: 4, 4: 8, 5: 4, 6: 8}
VERSION = 4
ITEM_IDS = ("item", "minecraft:item", "Item")
UUID_STATES = ("missing", "malformed", "present")
STRUCTURAL_KEYS = {
    "Level", "Entities", "entities", "Passengers", "Riding", "id", "Item",
    "Owner", "Thrower", "UUID", "components", "Age", "PickupDelay",
}
ARRAY_WIDTH = {7: 1, 11: 4, 12: 8}


@cache
def lz4_functions():
    lz4_name = find_library("lz4")
    xxhash_name = find_library("xxhash")
    if not lz4_name or not xxhash_name:
        raise ValueError("Anvil codec 4 requires liblz4 and libxxhash")
    decompress = ctypes.CDLL(lz4_name).LZ4_decompress_safe
    decompress.argtypes = (ctypes.c_char_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_int)
    decompress.restype = ctypes.c_int
    checksum = ctypes.CDLL(xxhash_name).XXH32
    checksum.argtypes = (ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint32)
    checksum.restype = ctypes.c_uint32
    return decompress, checksum


def decode_lz4(data):
    decompress, checksum = lz4_functions()
    output = bytearray()
    offset = 0
    while len(data) - offset >= 21:
        magic, token, packed, size, expected = struct.unpack_from("<8sBIII", data, offset)
        offset += 21
        method = token & 0xf0
        if (magic != b"LZ4Block" or method not in (0x10, 0x20)
                or size > 1 << (10 + (token & 15))
                or (packed == 0) != (size == 0)
                or (method == 0x10 and packed != size)):
            raise ValueError("invalid LZ4 block header")
        if size == 0:
            if expected:
                raise ValueError("invalid LZ4 terminator")
            return output
        if packed > len(data) - offset or size > MAX_OUTPUT - len(output):
            raise ValueError("LZ4 block exceeds input or output bounds")
        block = data[offset:offset + packed]
        offset += packed
        if method == 0x20:
            buffer = ctypes.create_string_buffer(size)
            if decompress(block, buffer, packed, size) != size:
                raise ValueError("invalid compressed LZ4 block")
            block = buffer.raw
        if checksum(block, len(block), 0x9747B28C) & 0x0FFFFFFF != expected:
            raise ValueError("LZ4 block checksum mismatch")
        output.extend(block)
    raise ValueError("missing LZ4 terminator")


def decode_region(codec, payload):
    if codec in (1, 2):
        window = 31 if codec == 1 else 15
        decoder = zlib.decompressobj(window)
        output = bytearray()
        while True:
            output.extend(decoder.decompress(payload, MAX_OUTPUT + 1 - len(output)))
            if len(output) > MAX_OUTPUT or not decoder.eof:
                raise ValueError("truncated or oversized deflate stream")
            payload = decoder.unused_data
            if codec == 2 or len(payload) < 10 or not payload.startswith(b"\x1f\x8b"):
                return output
            decoder = zlib.decompressobj(window)
    if codec == 3:
        return payload
    if codec == 4:
        return decode_lz4(payload)
    raise ValueError(f"unsupported Anvil compression id {codec}")


def read_exact(file, length):
    data = file.read(length)
    if len(data) != length:
        raise ValueError("truncated region file")
    return data


def allocations(path, header, size, region_x, region_z):
    used = {}
    for slot, (location,) in enumerate(struct.iter_unpack(">I", header[:SECTOR])):
        if not location:
            continue
        chunk = (region_x * 32 + slot % 32, region_z * 32 + slot // 32)
        sector, count = divmod(location, 256)
        if sector < 2 or count == 0 or sector * SECTOR + 5 > size:
            raise ValueError(f"{path}, chunk {chunk}: invalid or truncated location entry")
        if (sector + count - 1) * SECTOR >= size:
            raise ValueError(f"{path}, chunk {chunk}: allocation extends past the final sector")
        for index in range(sector, sector + count):
            if index in used:
                raise ValueError(f"{path}: overlapping sector {index} for chunks {used[index]} and {chunk}")
            used[index] = chunk
        yield chunk, sector, count


def region_chunks(path, region_x, region_z):
    """Yield absolute chunk coordinates and the uncompressed bytes, or None for a tombstone."""
    with path.open("rb") as file:
        header = file.read(2 * SECTOR)
        if not header:
            return
        if len(header) != 2 * SECTOR:
            raise ValueError(f"{path}: truncated region header")
        entries = list(allocations(path, header, os.fstat(file.fileno()).st_size, region_x, region_z))
        for chunk, sector, count in entries:
            try:
                file.seek(sector * SECTOR)
                length, codec = struct.unpack(">IB", read_exact(file, 5))
                if length == 0:
                    yield chunk, None
                    continue
                if length + 4 > count * SECTOR:
                    raise ValueError("chunk length exceeds sector count")
                if codec & 128:
                    sidecar = path.with_name(f"c.{chunk[0]}.{chunk[1]}.mcc")
                    if sidecar.is_symlink():
                        raise ValueError(f"linked sidecar: {sidecar}")
                    with sidecar.open("rb") as external:
                        payload = external.read(MAX_COMPRESSED + 1)
                    if len(payload) > MAX_COMPRESSED:
                        raise ValueError("oversized external region stream")
                else:
                    payload = read_exact(file, length - 1)
                yield chunk, decode_region(codec & 127, payload)
            except (OSError, ValueError, zlib.error) as error:
                raise ValueError(f"{path}, chunk {chunk}: {error}") from error


def java_string(raw):
    if raw.isascii():
        return raw.decode("ascii")
    units = bytearray()
    offset = 0
    while offset < len(raw):
        lead = raw[offset]
        offset += 1
        if lead < 0x80:
            value, following = lead, 0
        elif 0xc0 <= lead < 0xe0:
            value, following = lead & 0x1f, 1
        elif 0xe0 <= lead < 0xf0:
            value, following = lead & 0x0f, 2
        else:
            raise ValueError("invalid Java modified UTF-8 lead byte")
        if offset + following > len(raw):
            raise ValueError("truncated Java modified UTF-8")
        for byte in raw[offset:offset + following]:
            if byte & 0xc0 != 0x80:
                raise ValueError("invalid Java modified UTF-8 continuation")
            value = (value << 6) | (byte & 0x3f)
        offset += following
        units.extend(value.to_bytes(2, "big"))
    return units.decode("utf-16-be", "surrogatepass")


class Nbt:
    """Walk NBT framing while retaining the original byte offsets and payload."""

    def __init__(self, data):
        self.data = memoryview(data)
        self.offset = 0

    def take(self, size):
        end = self.offset + size
        if end > len(self.data) or size < 0:
            raise ValueError("NBT payload exceeds input")
        start, self.offset = self.offset, end
        return self.data[start:end]

    def number(self, fmt):
        return struct.unpack(fmt, self.take(struct.calcsize(fmt)))[0]

    def string(self):
        return self.take(self.number(">H")).tobytes()

    def list_header(self):
        kind = self.number(">B")
        count = max(0, self.number(">i"))
        if count and not 1 <= kind <= 12:
            raise ValueError("invalid NBT list element type")
        return kind, count

    def skip(self, kind, depth=0):
        if kind in (9, 10) and depth >= 512:
            raise ValueError("NBT nesting exceeds 512 levels")
        if kind in FIXED_WIDTH:
            self.take(FIXED_WIDTH[kind])
        elif kind in ARRAY_WIDTH:
            self.take(self.number(">i") * ARRAY_WIDTH[kind])
        elif kind == 8:
            self.take(self.number(">H"))
        elif kind == 9:
            element, count = self.list_header()
            if element in FIXED_WIDTH:
                self.take(count * FIXED_WIDTH[element])
            else:
                for _ in range(count):
                    self.skip(element, depth + 1)
        elif kind == 10:
            while child := self.number(">B"):
                self.take(self.number(">H"))
                self.skip(child, depth + 1)
        else:
            raise ValueError(f"invalid NBT type {kind}")

    def fields(self, payload_offset):
        self.offset = payload_offset
        fields = {}
        while kind := self.number(">B"):
            name = java_string(self.string())
            if name in STRUCTURAL_KEYS and name in fields:
                raise ValueError(f"duplicate structural NBT key {name!r}")
            fields[name] = kind, self.offset
            self.skip(kind, 1)
        return fields

    def read_string(self, field):
        if field and field[0] == 8:
            self.offset = field[1]
            return java_string(self.string())
        return None

    def read_short(self, field):
        if field is None:
            return "missing"
        if field[0] != 2:
            return "malformed"
        self.offset = field[1]
        return self.number(">h")

    def read_uuid(self, field):
        if field and field[0] == 11:
            self.offset = field[1]
            if self.number(">i") == 4:
                return str(UUID(bytes=self.take(16).tobytes()))
        return None


def uuid_state(nbt, field):
    if field is None:
        return "missing"
    return "present" if nbt.read_uuid(field) else "malformed"


def entity_list_header(nbt, field, path):
    if field[0] != 9:
        raise ValueError(f"{path}: entity list is not a list tag")
    nbt.offset = field[1]
    kind, count = nbt.list_header()
    if count and kind != 10:
        raise ValueError(f"{path}: entity list has non-compound entries")
    return kind, count


def entity_lists(nbt, fields, terrain):
    if not terrain:
        if "Entities" in fields:
            yield ("Entities",), fields["Entities"]
        return
    for key in ("entities", "Entities"):
        if key in fields:
            yield (key,), fields[key]
    level = fields.get("Level")
    if level is not None:
        if level[0] != 10:
            raise ValueError("Level is not a compound")
        old_fields = nbt.fields(level[1])
        if "Entities" in old_fields:
            yield ("Level", "Entities"), old_fields["Entities"]


def entity_rows(nbt, field, path):
    _, count = entity_list_header(nbt, field, path)
    for i in range(count):
        start = nbt.offset
        fields = nbt.fields(start)
        if fields.keys() == {""}:
            raise ValueError(f"{(*path, i)}: ambiguous empty-key entity list wrapper")
        end = nbt.offset
        yield from entity_row(nbt, fields, (*path, i), start, end)
        nbt.offset = end


def entity_row(nbt, fields, position, start, end):
    entity_id = nbt.read_string(fields.get("id"))
    row = {"position": list(position), "id": entity_id}
    passengers = fields.get("Passengers")
    vehicle = fields.get("Riding")
    if vehicle is not None and vehicle[0] != 10:
        raise ValueError(f"{position}: Riding is not a compound")
    passenger_count = entity_list_header(nbt, passengers, (*position, "Passengers"))[1] if passengers else 0
    rides_vehicle = vehicle is not None
    if entity_id in ("item", "minecraft:item", "Item"):
        stack = fields.get("Item")
        stack_fields = nbt.fields(stack[1]) if stack and stack[0] == 10 else {}
        components = stack_fields.get("components")
        if stack is not None and stack[0] != 10:
            component_state = "malformed"
        elif components is None:
            component_state = "missing"
        elif components[0] != 10:
            component_state = "malformed"
        else:
            component_state = "present" if nbt.fields(components[1]) else "empty"
        row["item"] = {
            "owner": uuid_state(nbt, fields.get("Owner")),
            "thrower": uuid_state(nbt, fields.get("Thrower")),
            "components": component_state,
            "uuid": nbt.read_uuid(fields.get("UUID")),
            "age": nbt.read_short(fields.get("Age")),
            "pickup_delay": nbt.read_short(fields.get("PickupDelay")),
            "riding": rides_vehicle or position[-2] == "Passengers",
            "ridden": bool(passenger_count) or position[-1] == "Riding",
        }
    yield row, nbt.data[start:end]
    if passengers:
        yield from entity_rows(nbt, passengers, (*position, "Passengers"))
    if rides_vehicle:
        vehicle_start = vehicle[1]
        vehicle_fields = nbt.fields(vehicle_start)
        yield from entity_row(nbt, vehicle_fields, (*position, "Riding"), vehicle_start, nbt.offset)


def valid_segment(segment):
    return segment not in (".", "..") and DIMENSION_SEGMENT.fullmatch(segment) is not None


def dimension_name(directory):
    if directory == Path("."):
        return "minecraft:overworld"
    if directory == Path("DIM-1"):
        return "minecraft:the_nether"
    if directory == Path("DIM1"):
        return "minecraft:the_end"
    parts = directory.parts
    if len(parts) < 3 or parts[0] != "dimensions":
        return None
    if parts[1] == "%invalid":
        if len(parts) == 3 and re.fullmatch(r"(?:[0-9a-f]{2})+", parts[2]):
            try:
                decoded = bytes.fromhex(parts[2]).decode("utf-8")
            except UnicodeDecodeError as error:
                raise ValueError(f"invalid UTF-8 dimension directory: {directory}") from error
            namespace, colon, path = decoded.partition(":")
            if colon and not (valid_segment(namespace) and all(map(valid_segment, path.split("/")))):
                return decoded
        raise ValueError(f"invalid encoded dimension directory: {directory}")
    if not all(map(valid_segment, parts[1:])):
        raise ValueError(f"invalid dimension directory: {directory}")
    return parts[1] + ":" + "/".join(parts[2:])


def fingerprint(base, row, raw):
    return {**base, **row, "length": len(raw), "sha256": sha256(raw).hexdigest()}, raw


def chunk_rows(base, raw, terrain):
    if raw is None:
        yield fingerprint(base, {"state": "zero-length"}, b"")
        return
    nbt = Nbt(raw)
    root_kind = nbt.number(">B")
    if root_kind != 10:
        raise ValueError("region NBT root is not a named compound")
    nbt.string()
    start = nbt.offset
    fields = nbt.fields(start)
    if nbt.offset != len(raw):
        raise ValueError("trailing bytes after named compound")
    lists = list(entity_lists(nbt, fields, terrain))
    if terrain:
        lists = [(path, field) for path, field in lists if entity_list_header(nbt, field, path)[1]]
        if not lists:
            return
    yield fingerprint(base, {"state": "present"}, nbt.data)
    for path, field in lists:
        for row, entity_raw in entity_rows(nbt, field, path):
            yield fingerprint(base, row, entity_raw)


def entry_mode(path):
    try:
        mode = path.lstat().st_mode
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(mode):
        raise ValueError(f"linked dimension or storage entry: {path}")
    return mode


def entries(directory):
    mode = entry_mode(directory)
    if mode is None:
        return []
    if not stat.S_ISDIR(mode):
        raise ValueError(f"expected directory: {directory}")
    return sorted(directory.iterdir())


def classify_region_file(world, file, dimensions, regions):
    relative = file.relative_to(world)
    folder = relative.parent
    if folder.name not in REGION_FOLDERS:
        return False
    try:
        dimension = dimension_name(folder.parent)
    except ValueError as error:
        raise ValueError(f"{file}: {error}") from error
    if dimension is None:
        return False
    match = REGION_NAME.fullmatch(file.name)
    if match:
        if any(not -(1 << 26) <= int(value) < 1 << 26 for value in match.groups()):
            raise ValueError(f"{file}: region coordinates exceed chunk coordinate bounds")
        dimensions.add(dimension)
        if folder.name != "poi":
            regions[file] = dimension
        return True
    if SIDECAR_NAME.fullmatch(file.name):
        dimensions.add(dimension)
        return True
    return False


def dimension_data_file(relative):
    if not valid_segment(relative.name) or relative.suffix not in (".dat", ".dat_old"):
        return False
    if relative.parts[:2] == ("dimensions", "%invalid"):
        return len(relative.parts) >= 5 and relative.parts[3] == "data"
    return any(parent.name == "data" and len(parent.parts) >= 4 for parent in relative.parents)


def scan_dimensions(world, dimensions, regions):
    pending = [world / "dimensions"]
    while pending:
        directory = pending.pop()
        relative = directory.relative_to(world)
        parts = relative.parts
        if len(parts) > 1:
            if parts[1] == "%invalid":
                if len(parts) >= 3:
                    try:
                        dimension_name(Path(*parts[:3]))
                    except ValueError as error:
                        raise ValueError(f"{directory}: {error}") from error
                    if len(parts) > 3 and (
                            parts[3] not in (*REGION_FOLDERS, "data")
                            or len(parts) > 4 and parts[3] != "data"):
                        raise ValueError(f"unexpected encoded dimension descendant: {directory}")
            elif not all(map(valid_segment, parts[1:])):
                raise ValueError(f"invalid dimension path: {directory}")
            if parts[1] == "%invalid" and len(parts) == 3:
                dimensions.add(dimension_name(relative))
            if parts[-1] in (*REGION_FOLDERS, "data") and len(parts) >= 4:
                owner = relative.parent
                under_data = "data" in owner.parts[3:]
                if not under_data and (parts[1] != "%invalid" or len(owner.parts) == 3):
                    dimensions.add(dimension_name(owner))
        for child in entries(directory):
            mode = entry_mode(child)
            if mode is not None and stat.S_ISDIR(mode):
                pending.append(child)
            elif mode is None or not stat.S_ISREG(mode):
                raise ValueError(f"expected regular dimension entry: {child}")
            elif not (classify_region_file(world, child, dimensions, regions)
                      or dimension_data_file(child.relative_to(world))):
                raise ValueError(f"unclassified dimension file: {child}")


def world_regions(world):
    mode = entry_mode(world)
    if mode is None or not stat.S_ISDIR(mode):
        raise ValueError(f"{world} must be an unlinked world directory")
    dimensions, regions = set(), {}
    for directory in (world, world / "DIM-1", world / "DIM1"):
        if directory != world:
            mode = entry_mode(directory)
            if mode is None:
                continue
            if not stat.S_ISDIR(mode):
                raise ValueError(f"expected legacy dimension directory: {directory}")
            dimensions.add(dimension_name(directory.relative_to(world)))
        for name in REGION_FOLDERS:
            for file in entries(directory / name):
                mode = entry_mode(file)
                if (mode is None or not stat.S_ISREG(mode)
                        or not classify_region_file(world, file, dimensions, regions)):
                    raise ValueError(f"unclassified legacy region entry: {file}")
    scan_dimensions(world, dimensions, regions)
    return sorted(dimensions), regions


def world_rows(world, label, regions=None):
    if regions is None:
        _, regions = world_regions(world)
    for file, dimension in sorted(regions.items()):
        match = REGION_NAME.fullmatch(file.name)
        for chunk, raw in region_chunks(file, *map(int, match.groups())):
            base = {"world": label, "dimension": dimension,
                    "file": file.relative_to(world).as_posix(), "chunk": list(chunk)}
            try:
                yield from chunk_rows(base, raw, file.parent.name == "region")
            except ValueError as error:
                raise ValueError(f"{file}, chunk {chunk}: {error}") from error


def row_key(row):
    return row["world"], row["dimension"], row["file"], tuple(row["chunk"]), tuple(row.get("position", ()))


def unique_members(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON member {key!r}")
        result[key] = value
    return result


def valid_position(path):
    if not isinstance(path, list) or not path:
        return False
    if path[0] == "Level":
        path = path[1:]
        if not path or path[0] != "Entities":
            return False
    if not path or path[0] not in ("Entities", "entities"):
        return False
    previous = "Passengers"
    for part in path[1:]:
        if previous == "Passengers":
            if type(part) is not int or part < 0:
                return False
        elif part not in ("Passengers", "Riding"):
            return False
        previous = part
    return len(path) > 1 and previous != "Passengers"


def region_identity(filename):
    path = Path(filename)
    if path.is_absolute() or ".." in path.parts or path.as_posix() != filename:
        raise ValueError(f"invalid region file path {filename!r}")
    match = REGION_NAME.fullmatch(path.name)
    dimension = dimension_name(path.parent.parent)
    if not match or path.parent.name not in ("entities", "region") or dimension is None:
        raise ValueError(f"invalid region file path {filename!r}")
    return dimension, tuple(map(int, match.groups()))


def validate_record(row, header):
    base = {"world", "dimension", "file", "chunk", "length", "sha256"}
    if (row["world"] != header["world"] or row["dimension"] not in header["dimensions"]
            or row["file"] not in header["regions"] or not isinstance(row["chunk"], list)
            or len(row["chunk"]) != 2 or any(type(n) is not int for n in row["chunk"])
            or type(row["length"]) is not int or row["length"] < 0
            or not re.fullmatch(r"[a-f0-9]{64}", row["sha256"])):
        raise ValueError("invalid record identity or fingerprint")
    dimension, region = region_identity(row["file"])
    if dimension != row["dimension"] or tuple(n // 32 for n in row["chunk"]) != region:
        raise ValueError("inconsistent dimension, file or chunk")
    if "position" not in row:
        if set(row) != base | {"state"} or row["state"] not in ("present", "zero-length"):
            raise ValueError("invalid chunk record schema")
        if row["state"] == "zero-length":
            if row["length"] != 0 or row["sha256"] != sha256(b"").hexdigest():
                raise ValueError("invalid zero-length record")
        elif row["length"] < 4:
            raise ValueError("invalid named compound length")
        return
    fields = base | {"id", "position"}
    is_item = row["id"] in ITEM_IDS
    if (set(row) != (fields | {"item"} if is_item else fields) or row["length"] == 0
            or row["id"] is not None and not isinstance(row["id"], str)
            or not valid_position(row["position"])
            or Path(row["file"]).parent.name == "entities" and row["position"][0] != "Entities"):
        raise ValueError("invalid entity record schema")
    if is_item:
        item = row["item"]
        if (not isinstance(item, dict) or set(item) != {
                "owner", "thrower", "components", "uuid", "age", "pickup_delay", "riding", "ridden"}
                or any(item[k] not in UUID_STATES for k in ("owner", "thrower"))
                or item["components"] not in (*UUID_STATES, "empty")
                or any(type(item[k]) is not bool for k in ("riding", "ridden"))
                or any(not (type(item[k]) is int and -32768 <= item[k] <= 32767)
                       and item[k] not in ("missing", "malformed") for k in ("age", "pickup_delay"))
                or item["uuid"] is not None and str(UUID(item["uuid"])) != item["uuid"]):
            raise ValueError("invalid item coverage schema")


def entity_parent(position):
    if position[-1] == "Riding":
        return position[:-1]
    if position[-2] == "Passengers":
        return position[:-2]
    return ()


def validate_riding(listing, line_numbers, path):
    mounts, riders = set(), set()
    for key, row in listing.items():
        position = key[-1]
        if not position:
            continue
        parent = entity_parent(position)
        if not parent:
            continue
        parent_key = key[:-1] + (parent,)
        if parent_key not in listing:
            raise ValueError(f"{path}:{line_numbers[key]}: entity row has no structural parent")
        rider_key, mount_key = (parent_key, key) if position[-1] == "Riding" else (key, parent_key)
        riders.add(rider_key)
        mounts.add(mount_key)
    for key, row in listing.items():
        item = row.get("item")
        if item and (item["riding"] != (key in riders) or item["ridden"] != (key in mounts)):
            raise ValueError(f"{path}:{line_numbers[key]}: riding coverage disagrees with entity paths")


def read_capture(path):
    listing = {}
    line_numbers = {}
    header = None
    complete = False
    counts = {"chunks": 0, "entities": 0}
    number = 0
    with path.open("rb") as file:
        for number, line in enumerate(file, start=1):
            try:
                row = json.loads(line.decode("utf-8"), object_pairs_hook=unique_members)
                if not isinstance(row, dict):
                    raise ValueError("expected a JSON object")
                if complete:
                    raise ValueError("data follows trailer")
                if number == 1:
                    if (set(row) != {"type", "version", "world", "dimensions", "regions"}
                            or row["type"] != "header" or type(row["version"]) is not int
                            or row["version"] != VERSION or not isinstance(row["world"], str)
                            or not row["world"]
                            or any(not isinstance(row[key], list)
                                   or not all(isinstance(entry, str) and entry for entry in row[key])
                                   or len(set(row[key])) != len(row[key]) for key in ("dimensions", "regions"))):
                        raise ValueError("invalid capture header")
                    if any(region_identity(filename)[0] not in row["dimensions"] for filename in row["regions"]):
                        raise ValueError("capture has a region outside the dimension inventory")
                    header = row
                elif row.get("type") == "trailer":
                    if (b"\n" != line[-1:] or row != {"type": "trailer", "version": VERSION,
                                                     "world": header["world"], **counts}
                            or any(type(row[k]) is not int for k in ("version", *counts))):
                        raise ValueError("invalid capture trailer")
                    complete = True
                else:
                    validate_record(row, header)
                    key = row_key(row)
                    if key in listing:
                        raise ValueError("duplicate record key")
                    if "position" in row and (key[:-1] + ((),) not in listing
                                              or listing[key[:-1] + ((),)]["state"] != "present"):
                        raise ValueError("entity row has no named chunk row")
                    counts["entities" if "position" in row else "chunks"] += 1
                    listing[key] = row
                    line_numbers[key] = number
            except (AttributeError, KeyError, RecursionError, TypeError, ValueError) as error:
                raise ValueError(f"{path}:{number}: {error}") from error
    if not complete:
        raise ValueError(f"{path}:{number + 1}: missing capture trailer")
    validate_riding(listing, line_numbers, path)
    return header, listing


def read_listing(path):
    return read_capture(path)[1]


def extract_rows(world, label, required_dimensions):
    dimensions, regions = world_regions(world)
    missing = set(required_dimensions) - set(dimensions)
    if missing:
        raise ValueError(f"missing required dimensions: {', '.join(sorted(missing))}")
    yield {"type": "header", "version": VERSION, "world": label, "dimensions": dimensions,
           "regions": sorted(file.relative_to(world).as_posix() for file in regions)}
    counts = {"chunks": 0, "entities": 0}
    for row, _ in world_rows(world, label, regions):
        counts["entities" if "position" in row else "chunks"] += 1
        yield row
    yield {"type": "trailer", "version": VERSION, "world": label, **counts}


def comparison_scope(header, records, strict_terrain):
    if strict_terrain:
        return header, records
    selected = {key: row for key, row in records.items()
                if row.get("state") != "zero-length" or Path(row["file"]).parent.name == "entities"}
    files = {file for file in header["regions"] if Path(file).parent.name == "entities"}
    files.update(row["file"] for row in selected.values())
    return {"regions": files, "dimensions": {region_identity(file)[0] for file in files}}, selected


def compare(left, right):
    for key in sorted(left.keys() | right.keys(), key=lambda key: (*key[:-1], json.dumps(key[-1]))):
        before, after = left.get(key), right.get(key)
        if before is None:
            yield {"status": "added", "after": after}
        elif after is None:
            yield {"status": "missing", "before": before}
        elif any(before.get(field) != after.get(field) for field in ("length", "sha256", "state")):
            yield {"status": "changed", "before": before, "after": after}


def ledger(rows, custom_uuids):
    kinds = Counter()
    variants = Counter()
    ages, delays = Counter(), Counter()
    custom = Counter()
    for row in rows:
        if "position" not in row:
            continue
        kinds[row["id"] if row["id"] is not None else "<missing id>"] += 1
        item = row.get("item")
        if item is None:
            continue
        for field in ("owner", "thrower", "components"):
            variants[f"{field}_{item[field]}"] += 1
        for field in ("riding", "ridden"):
            variants[field if item[field] else f"no_{field}"] += 1
        ages[str(item["age"])] += 1
        delays[str(item["pickup_delay"])] += 1
        if item["uuid"] in custom_uuids:
            custom[item["uuid"]] += 1
    return {
        "kinds": kinds,
        "item": {
            "variants": variants,
            "age": ages,
            "pickup_delay": delays,
            "custom_uuid": {uuid: custom[uuid] for uuid in sorted(custom_uuids)},
        },
    }


def parse_json_arg(text):
    try:
        return json.loads(text)
    except (RecursionError, ValueError) as error:
        raise argparse.ArgumentTypeError(str(error)) from error


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    modes = parser.add_subparsers(dest="mode", required=True)
    extract = modes.add_parser("extract", help="write one JSON line per entity and per entity-bearing chunk")
    extract.add_argument("world", type=Path)
    extract.add_argument("--world-label", default="world", help="stable corpus name shared by both captures")
    extract.add_argument("--require-dimension", action="append", default=[], help="require a discovered dimension")
    dump = modes.add_parser("dump", help="write one exact uncompressed chunk or entity payload to stdout")
    dump.add_argument("world", type=Path)
    dump.add_argument("file", help="world-relative .mca or .mcr file from a listing")
    dump.add_argument("chunk", nargs=2, type=int, metavar="COORD")
    dump.add_argument("--position", type=parse_json_arg, default=argparse.SUPPRESS, help='JSON list from a row, e.g. ["Entities",0]')
    check = modes.add_parser("compare", help="report added, missing and changed byte fingerprints")
    check.add_argument("before", type=Path)
    check.add_argument("after", type=Path)
    check.add_argument("--strict-terrain", action="store_true",
                       help="also compare complete input inventory and allocated zero-length terrain slots")
    inventory = modes.add_parser("ledger", help="count saved kinds and item variants")
    inventory.add_argument("listing", type=Path)
    inventory.add_argument("--custom-uuid", type=UUID, action="append", default=[],
                           help="fixture UUID explicitly assigned to an item (repeatable)")
    args = parser.parse_args(argv)
    try:
        if args.mode == "extract":
            if not args.world_label:
                raise ValueError("world label must not be empty")
            for row in extract_rows(args.world, args.world_label, args.require_dimension):
                print(json.dumps(row))
        elif args.mode == "dump":
            _, region = region_identity(args.file)
            file = args.world / args.file
            _, regions = world_regions(args.world)
            if file not in regions:
                raise ValueError("region file not found in world")
            position = getattr(args, "position", None)
            if hasattr(args, "position") and not valid_position(position):
                raise ValueError("invalid entity position")
            for chunk, raw in region_chunks(file, *region):
                if list(chunk) != args.chunk:
                    continue
                for row, payload in chunk_rows({}, raw, file.parent.name == "region"):
                    if row.get("position") == position and row.get("state") != "zero-length":
                        sys.stdout.buffer.write(payload)
                        sys.stdout.flush()
                        return 0
                break
            raise ValueError("record not found")
        elif args.mode == "compare":
            changed = False
            before_header, before = read_capture(args.before)
            after_header, after = read_capture(args.after)
            if before_header["world"] != after_header["world"]:
                raise ValueError("capture world labels differ")
            before_scope, before = comparison_scope(before_header, before, args.strict_terrain)
            after_scope, after = comparison_scope(after_header, after, args.strict_terrain)
            for field in ("dimensions", "regions"):
                missing = sorted(set(before_scope[field]) - set(after_scope[field]))
                added = sorted(set(after_scope[field]) - set(before_scope[field]))
                if missing or added:
                    changed = True
                    print(json.dumps({"status": "inventory-changed", "field": field,
                                      "missing": missing, "added": added}))
            for difference in compare(before, after):
                changed = True
                print(json.dumps(difference))
            sys.stdout.flush()
            return int(changed)
        else:
            listing = read_listing(args.listing)
            print(json.dumps(ledger(listing.values(), {str(uuid) for uuid in args.custom_uuid}),
                             indent=2, sort_keys=True))
        sys.stdout.flush()
    except BrokenPipeError as error:
        print(f"{parser.prog}: {error}", file=sys.stderr)
        with open(os.devnull, "wb") as sink:
            os.dup2(sink.fileno(), sys.stdout.fileno())
        return 2
    except (OSError, ValueError) as error:
        print(f"{parser.prog}: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
