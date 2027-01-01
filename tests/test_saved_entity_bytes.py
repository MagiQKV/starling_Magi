import ctypes
import gzip
import json
import os
from hashlib import sha256
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from uuid import UUID
import zlib

from tools import saved_entity_bytes as gate


SECTOR = 4096
TOOL = Path(gate.__file__).resolve()


def string(raw):
    return struct.pack(">H", len(raw)) + raw


def tag(kind, name, payload):
    return bytes([kind]) + string(name) + payload


def compound(*tags):
    return b"".join(tags) + b"\0"


def compound_list(name, *elements):
    return tag(9, name, struct.pack(">Bi", 10, len(elements)) + b"".join(elements))


def int_array(name, values):
    return tag(11, name, struct.pack(f">i{len(values)}i", len(values), *values))


def entity(identifier, *tags):
    return compound(tag(8, b"id", string(identifier)), *tags)


def named(name, *tags):
    return tag(10, name, compound(*tags))


def write_region(path, records, timestamp=1):
    path.parent.mkdir(parents=True, exist_ok=True)
    header = bytearray(2 * SECTOR)
    with path.open("wb") as file:
        for slot, sector, codec, payload in records:
            struct.pack_into(">I", header, SECTOR + slot * 4, timestamp)
            record = struct.pack(">I", 0) if payload is None else (
                struct.pack(">IB", len(payload) + 1, codec) + payload)
            count = (len(record) + SECTOR - 1) // SECTOR
            struct.pack_into(">I", header, slot * 4, sector << 8 | count)
            file.seek(sector * SECTOR)
            file.write(record.ljust(count * SECTOR, b"\0"))
        file.seek(0)
        file.write(header)


class SavedEntityBytesTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.world = Path(directory.name)

    def cli(self, *args):
        return subprocess.run([sys.executable, str(TOOL), *map(str, args)], capture_output=True)

    def test_region_allocations_are_validated_before_rows(self):
        path = self.world / "entities/r.0.0.mca"
        raw = named(b"", compound_list(b"Entities", entity(b"Item")))
        for first, second in ((0x201, 0x201), (0x202, 0x301), (0x101, 0), (0x401, 0), (0x501, 0)):
            with self.subTest(first=first, second=second):
                write_region(path, [(0, 2, 3, raw), (1, 3, 3, raw)])
                with path.open("r+b") as file:
                    file.write(struct.pack(">II", first, second))
                result = self.cli("extract", self.world)
                self.assertEqual(result.returncode, 2, result)
                if first in (0x201, 0x202) and second:
                    self.assertIn(b"chunks (0, 0) and (1, 0)", result.stderr)
                    self.assertEqual([json.loads(line)["type"] for line in result.stdout.splitlines()],
                                     ["header"])
        write_region(path, [(0, 2, 128 | 3, b""), (1, 2, 128 | 3, b"")])
        for name in ("c.0.0.mcc", "c.1.0.mcc"):
            path.with_name(name).write_bytes(raw)
        self.assertEqual(self.cli("extract", self.world).returncode, 2)

    def test_incomplete_capture_cannot_compare_equal(self):
        path = self.world / "listing.jsonl"
        path.write_bytes(b"")
        self.assertEqual(self.cli("compare", path, path).returncode, 2)
        region = self.world / "entities/r.0.0.mca"
        raw = named(b"", compound_list(b"Entities", entity(b"Item")))
        write_region(region, [(0, 2, 3, raw)])
        good = self.cli("extract", self.world)
        self.assertEqual(good.returncode, 0)
        for malformed in (b"".join(good.stdout.splitlines(keepends=True)[:-1]),
                          good.stdout.rstrip(b"\n"), good.stdout + good.stdout,
                          good.stdout.replace(b'"chunks": 1, "entities": 1', b'"chunks": 1, "entities": 0')):
            path.write_bytes(malformed)
            self.assertEqual(self.cli("compare", path, path).returncode, 2)

    def test_java_structural_names_and_duplicate_fields(self):
        path = self.world / "region/r.0.0.mca"
        rider = entity(b"\xc1\x89tem", tag(10, b"\xc1\x92iding", entity(b"Pig")))
        root = entity(b"Pig", compound_list(b"\xc1\x90assengers", rider))
        listing = compound_list(b"\xc1\x85ntities", root)
        write_region(path, [(0, 2, 3, named(b"", listing))])
        rows = list(gate.world_rows(self.world, "world"))
        self.assertEqual([row.get("id") for row, _ in rows], [None, "Pig", "Item", "Pig"])
        self.assertEqual([row["sha256"] for row, _ in rows],
                         [sha256(raw).hexdigest() for raw in (named(b"", listing), root, rider, entity(b"Pig"))])
        for fields in ((listing, compound_list(b"Entities", rider)),
                       (tag(10, b"Level", compound(listing)), tag(10, b"Level", compound())),
                       (compound_list(b"Entities", entity(b"Pig", tag(10, b"Riding", root),
                                                          tag(10, b"Riding", rider))),)):
            write_region(path, [(0, 2, 3, named(b"", *fields))])
            self.assertEqual(self.cli("extract", self.world).returncode, 2)

    def test_linked_dimension_fails_loudly(self):
        outside = self.world / "elsewhere"
        write_region(outside / "entities/r.0.0.mca", [(0, 2, 3, named(b""))])
        namespace = self.world / "dimensions/minecraft"
        namespace.mkdir(parents=True)
        (namespace / "overworld").symlink_to(outside, target_is_directory=True)
        result = self.cli("extract", self.world)
        self.assertEqual(result.returncode, 2, result)
        self.assertIn(b"overworld", result.stderr)

    def test_nested_storage_named_dimension_and_link(self):
        for segment in ("poi", "data", "entities", "region"):
            with self.subTest(segment=segment):
                inside = self.world / f"dimensions/mod/a/{segment}/live"
                file = inside / "entities/r.0.0.mca"
                listings = []
                for kind in (b"Item", b"Pig"):
                    write_region(file, [(0, 2, 3, named(b"", compound_list(b"Entities", entity(kind))))])
                    result = self.cli("extract", self.world)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    listings.append(result.stdout)
                self.assertNotEqual(*listings)
                self.assertIn(f"mod:a/{segment}/live".encode(), listings[0])
                (inside / "elsewhere").symlink_to(inside, target_is_directory=True)
                self.assertEqual(self.cli("extract", self.world).returncode, 2)
                (inside / "elsewhere").unlink()

    def test_links_to_storage_entries_are_errors(self):
        for relative, is_directory in (("dimensions/mod", True),
                                       ("dimensions/mod/x/entities", True),
                                       ("dimensions/mod/x/entities/r.0.0.mca", False),
                                       ("dimensions/mod/x/entities/c.0.0.mcc", False)):
            with self.subTest(relative=relative), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / relative
                path.parent.mkdir(parents=True)
                path.symlink_to(self.world, target_is_directory=is_directory)
                result = self.cli("extract", directory)
                self.assertEqual(result.returncode, 2)
                self.assertIn(str(path).encode(), result.stderr)

    def test_storage_and_nested_dimensions_can_coexist(self):
        modern = self.world / "dimensions/mod/path"
        data = modern / "data/mod/known.dat"
        data.parent.mkdir(parents=True)
        data.write_bytes(b"out of scope")
        data.with_suffix(".dat_old").write_bytes(b"backup data")
        write_region(modern / "poi/r.0.0.mca", [])
        raw = named(b"", compound_list(b"Entities", entity(b"Item")))
        write_region(modern / "data/mod/live/entities/r.0.0.mca", [(0, 2, 3, raw)])
        # Excluded .dat files inside data/region/ must not create a false dimension.
        excluded = modern / "data/region/flags.dat"
        excluded.parent.mkdir(parents=True)
        excluded.write_bytes(b"out of scope")
        write_region(self.world / "dimensions/%invalid/6d3a2f/entities/r.0.0.mca", [(0, 2, 3, raw)])
        rows = list(gate.extract_rows(self.world, "world", []))
        self.assertEqual(rows[0]["dimensions"], ["m:/", "mod:path", "mod:path/data/mod/live"])
        self.assertEqual({row["dimension"] for row in rows[1:-1]}, {"m:/", "mod:path/data/mod/live"})
        self.assertEqual(
            self.cli("extract", self.world, "--require-dimension", "mod:path/data").returncode,
            2,
        )

    def test_unknown_dimension_entries_fail_with_path(self):
        for relative in ("dimensions/Bad/path", "dimensions/mod/path/extra.bin",
                         "dimensions/mod/path/entities/r.0.0.mcx",
                         "dimensions/mod/path/region/r.٠.0.mca"):
            with self.subTest(relative=relative), tempfile.TemporaryDirectory() as directory:
                world = Path(directory)
                path = world / relative
                path.parent.mkdir(parents=True)
                path.touch()
                result = self.cli("extract", world)
                self.assertEqual(result.returncode, 2)
                self.assertIn(str(path).encode() if "/Bad/" not in relative else b"/Bad", result.stderr)

    def test_default_compare_ignores_unrelated_terrain_but_not_legacy_entity_loss(self):
        a, b = self.world / "a", self.world / "b"
        raw = named(b"", compound_list(b"Entities", entity(b"Item")))
        empty = tag(9, b"entities", struct.pack(">Bi", 0, 0))
        terrain = lambda block: named(b"", empty, tag(8, b"block", string(block)))
        for world in (a, b):
            write_region(world / "entities/r.0.0.mca", [(0, 2, 3, raw)])
        write_region(a / "region/r.0.0.mca", [(0, 2, 3, terrain(b"stone")), (1, 3, 3, terrain(b"sand"))])
        write_region(b / "region/r.0.0.mca", [(0, 2, 3, terrain(b"dirt")), (2, 3, 3, named(b"", tag(8, b"block", string(b"gravel"))))])
        write_region(b / "DIM-1/region/r.0.0.mca", [(0, 2, 3, terrain(b"netherrack")), (3, 3, 3, None)])
        left, right = self.world / "left.jsonl", self.world / "right.jsonl"

        def capture():
            for path, world in ((left, a), (right, b)):
                extracted = self.cli("extract", world)
                self.assertEqual(extracted.returncode, 0, extracted.stderr)
                path.write_bytes(extracted.stdout)

        capture()
        result = self.cli("compare", left, right)
        self.assertEqual((result.returncode, result.stdout), (0, b""))
        strict = self.cli("compare", left, right, "--strict-terrain")
        self.assertEqual(strict.returncode, 1)
        self.assertIn(b"zero-length", strict.stdout)
        write_region(a / "region/r.0.0.mca", [(0, 2, 3, raw)])
        for destination in (named(b"", compound_list(b"Entities", entity(b"Pig"))), terrain(b"dirt"), None):
            write_region(b / "region/r.0.0.mca", [(0, 2, 3, destination)])
            capture()
            result = self.cli("compare", left, right)
            self.assertEqual(result.returncode, 1)
            self.assertIn(b'"id": "Item"', result.stdout)
            self.assertNotIn(b"zero-length", result.stdout)

    def test_compare_reports_empty_region_inventory(self):
        a, b = self.world / "a.jsonl", self.world / "b.jsonl"
        a.write_bytes(self.cli("extract", self.world).stdout)
        path = self.world / "DIM1/entities/r.0.0.mca"
        write_region(path, [])
        b.write_bytes(self.cli("extract", self.world).stdout)
        result = self.cli("compare", a, b)
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"DIM1/entities/r.0.0.mca", result.stdout)

    def test_wrapped_entity_roots_and_passengers_fail_closed(self):
        path = self.world / "entities/r.0.0.mca"
        pig = entity(b"Pig", compound_list(b"Passengers", entity(b"Item")))
        cases = (compound(tag(10, b"", pig)),
                 entity(b"Item", compound_list(b"Passengers", compound(tag(1, b"", b"\x01")))))
        for record in cases:
            write_region(path, [(0, 2, 3, named(b"", compound_list(b"Entities", record)))])
            result = self.cli("extract", self.world)
            self.assertEqual(result.returncode, 2)
            self.assertIn(b"wrapper", result.stderr)

    def test_listing_rejects_impossible_rows(self):
        file = self.world / "entities/r.0.0.mca"
        write_region(file, [(0, 2, 3, named(b"", compound_list(b"Entities", entity(b"Item"))))])
        rows = [json.loads(line) for line in self.cli("extract", self.world).stdout.splitlines()]
        listing = self.world / "listing.jsonl"
        for field, value in (("position", ["Entities", 5, "Riding"]),
                             ("position", ["Level", "Entities", 0]),
                             ("item", {**rows[2]["item"], "owner": "empty"}),
                             ("item", {**rows[2]["item"], "ridden": True})):
            altered = [*rows[:2], {**rows[2], field: value}, rows[3]]
            listing.write_text("".join(json.dumps(row) + "\n" for row in altered))
            self.assertEqual(self.cli("ledger", listing).returncode, 2)
            self.assertEqual(self.cli("compare", listing, listing).returncode, 2)

    def test_codec_suffixes_and_partial_gzip_header(self):
        raw, end = b"test", bytes.fromhex("4c5a34426c6f636b16000000000000000000000000")
        block = struct.pack("<8sBIII", b"LZ4Block", 0x10, 4, 4, 0x06A3DC3A) + raw
        if gate.find_library("lz4") and gate.find_library("xxhash"):
            self.assertEqual(gate.decode_region(4, block + end + b"x"), raw)
        self.assertEqual(gate.decode_region(1, gzip.compress(raw) + b"\x1f\x8b\x08"), raw)
        with self.assertRaises(ValueError):
            gate.decode_region(1, gzip.compress(raw) + gzip.compress(b"bad")[:-3])

    def test_deeply_nested_json_exits_two(self):
        nested = "[" * 2000 + "]" * 2000
        listing = self.world / "nested.jsonl"
        listing.write_text('{"type":"header","extra":' + nested + "}\n")
        self.assertEqual(self.cli("compare", listing, listing).returncode, 2)
        file = "entities/r.0.0.mca"
        write_region(self.world / file, [(0, 2, 3, named(b"", compound_list(b"Entities", entity(b"Item"))))])
        self.assertEqual(self.cli("dump", self.world, file, 0, 0, "--position", nested).returncode, 2)

    def test_dump_null_and_broken_pipe_exit_two(self):
        file = "entities/r.0.0.mca"
        write_region(self.world / file, [(0, 2, 3, named(b"", compound_list(b"Entities", entity(b"Item"))))])
        self.assertEqual(self.cli("dump", self.world, file, 0, 0, "--position", "null").returncode, 2)
        read, write = os.pipe()
        os.close(read)
        try:
            result = subprocess.run([sys.executable, str(TOOL), "extract", str(self.world)],
                                    stdout=write, stderr=subprocess.PIPE)
        finally:
            os.close(write)
        self.assertEqual(result.returncode, 2, result.stderr)

    def test_exact_named_payload_and_nested_entity_bytes(self):
        file = "dimensions/modded/test/deep/entities/r.-2.1.mca"
        uuid = UUID("00000001-0000-0002-0000-000300000004")
        special_id = b"mod:\xc0\x80\xed\xa0\xbd\xed\xb8\x80\xed\xa0\x80"
        rider = entity(special_id, tag(5, b"Aa", bytes.fromhex("7fc01234")),
                       tag(5, b"BB", bytes.fromhex("80000000")))
        item = entity(
            b"minecraft:item", tag(2, b"PickupDelay", struct.pack(">h", 32767)),
            compound_list(b"Passengers", rider), int_array(b"UUID", [1, 2, 3, 4]),
            int_array(b"Thrower", [7, 8, 9, 10]), tag(2, b"Age", struct.pack(">h", -32768)),
            tag(10, b"Item", compound(tag(10, b"components", compound()))),
        )
        parent = entity(b"minecraft:pig", compound_list(b"Passengers", item))
        raw = named(b"\xc0\x80", int_array(b"Position", [-61, 37]), compound_list(b"Entities", parent))
        write_region(self.world / file, [(5 * 32 + 3, 2, 2, zlib.compress(raw))])

        rows = list(gate.world_rows(self.world, "scene"))
        self.assertEqual([bytes(payload) for _, payload in rows], [raw, parent, item, rider])
        self.assertEqual([(row["length"], row["sha256"]) for row, _ in rows],
                         [(len(data), sha256(data).hexdigest()) for data in (raw, parent, item, rider)])
        item_row = rows[2][0]
        self.assertEqual(item_row["chunk"], [-61, 37])
        self.assertEqual(item_row["world"], "scene")
        self.assertEqual(item_row["dimension"], "modded:test/deep")
        self.assertEqual(item_row["position"], ["Entities", 0, "Passengers", 0])
        self.assertEqual(rows[3][0]["id"], "mod:\0\U0001f600\ud800")
        inventory = gate.ledger((row for row, _ in rows), {str(uuid)})
        self.assertEqual(inventory["item"], {
            "variants": {"owner_missing": 1, "thrower_present": 1, "components_empty": 1, "riding": 1, "ridden": 1},
            "age": {"-32768": 1}, "pickup_delay": {"32767": 1}, "custom_uuid": {str(uuid): 1},
        })
        result = subprocess.run(
            [sys.executable, str(TOOL), "dump", str(self.world), file, "-61", "37",
             "--position", '["Entities",0,"Passengers",0]'],
            check=True, capture_output=True,
        )
        self.assertEqual(result.stdout, item)

    def test_external_compression_and_sector_layout_do_not_affect_listing(self):
        path = self.world / "DIM-1/entities/r.-1.-1.mca"
        raw = named(b"", compound_list(b"Entities", entity(
            b"minecraft:item", tag(7, b"Large", struct.pack(">i", 256 * SECTOR) + bytes(256 * SECTOR)))))
        write_region(path, [(1023, 2, 128 | 3, b"")])
        external = path.with_name("c.-1.-1.mcc")
        external.write_bytes(raw)
        external_listing = [row for row, _ in gate.world_rows(self.world, "world")]
        self.assertEqual(external_listing[0]["dimension"], "minecraft:the_nether")
        write_region(path, [(1023, 5, 1, gzip.compress(raw))], timestamp=9)
        external.unlink()
        self.assertEqual(external_listing, [row for row, _ in gate.world_rows(self.world, "world")])
        write_region(path, [(1023, 2, 128 | 2, b"")])
        with self.assertRaisesRegex(ValueError, r"chunk \(-1, -1\).*c\.-1\.-1\.mcc"):
            list(gate.world_rows(self.world, "world"))

    def test_legacy_region_lists_and_riding(self):
        path = self.world / "region/r.0.0.mcr"
        item = entity(b"Item")
        pig = entity(b"Pig", tag(10, b"Riding", item))
        legacy = named(b"", tag(10, b"Level", compound(compound_list(b"Entities", pig))))
        modern_legacy = named(b"", compound_list(b"entities", item))
        unrelated = named(b"", compound_list(b"block_entities", entity(b"minecraft:chest")))
        write_region(path, [(2, 2, 3, legacy), (3, 3, 3, modern_legacy), (4, 4, 3, unrelated)])
        rows = list(gate.world_rows(self.world, "world"))
        self.assertEqual([bytes(data) for _, data in rows], [legacy, pig, item, modern_legacy, item])
        self.assertEqual(rows[2][0]["position"], ["Level", "Entities", 0, "Riding"])
        self.assertEqual(rows[4][0]["position"], ["entities", 0])
        self.assertTrue(rows[2][0]["item"]["ridden"])
        self.assertFalse(rows[2][0]["item"]["riding"])

    def test_compare_detects_wrappers_list_order_and_empty_vs_missing(self):
        path = self.world / "entities/r.0.0.mca"
        a, b = entity(b"Aa"), entity(b"BB")
        first = named(b"A", compound_list(b"Entities", a, b))
        reordered = named(b"A", compound_list(b"Entities", b, a))
        renamed = named(b"B", compound_list(b"Entities", a, b))
        empty = named(b"", compound_list(b"Entities"))

        def read(records):
            write_region(path, records)
            return {gate.row_key(row): row for row, _ in gate.world_rows(self.world, "world")}

        before = read([(0, 2, 3, first), (1, 3, 3, empty), (2, 4, 3, None), (3, 5, 3, first)])
        after = read([(0, 2, 3, reordered), (2, 4, 3, empty), (3, 5, 3, renamed), (4, 6, 3, empty)])
        differences = list(gate.compare(before, after))
        self.assertEqual([change["status"] for change in differences],
                         ["changed", "changed", "changed", "missing", "changed", "changed", "added"])
        self.assertEqual([change["before"]["chunk"] for change in differences if "before" in change],
                         [[0, 0], [0, 0], [0, 0], [1, 0], [2, 0], [3, 0]])
        self.assertEqual(list(gate.compare(before, before)), [])

    def test_full_listing_schema_and_exit_codes(self):
        a, b = self.world / "a.jsonl", self.world / "b.jsonl"
        empty = self.cli("extract", self.world, "--world-label", "fixture")
        self.assertEqual(empty.returncode, 0)
        a.write_bytes(empty.stdout)
        self.assertEqual(self.cli("compare", a, a).returncode, 0)
        self.assertEqual(self.cli("ledger", a).returncode, 0)
        self.assertEqual(self.cli("extract", self.world, "--require-dimension", "minecraft:the_end").returncode, 2)
        region = self.world / "DIM1/entities/r.0.0.mca"
        write_region(region, [(0, 2, 3, named(b"", compound_list(b"Entities", entity(b"Item"))))])
        full = self.cli("extract", self.world, "--world-label", "fixture")
        b.write_bytes(full.stdout)
        self.assertEqual(self.cli("compare", a, b).returncode, 1)
        self.assertEqual(self.cli("ledger", b).returncode, 0)
        header, chunk, item, trailer = full.stdout.splitlines()
        for malformed in (item.replace(b'"id": "Item", ', b''),
                          item.replace(b'"id": "Item"', b'"id": "Item", "id": "Item"'),
                          item.replace(b'"id": "Item"', b'"id": []'),
                          item.replace(b'"chunk": [0, 0]', b'"chunk": [0, "0"]'),
                          item + b"\n" + item):
            b.write_bytes(b"\n".join((header, chunk, malformed, trailer)) + b"\n")
            for mode, arguments in (("compare", [a, b]), ("ledger", [b])):
                result = self.cli(mode, *arguments)
                self.assertEqual(result.returncode, 2, result)
                self.assertIn(b"b.jsonl:", result.stderr)
        repeated = json.loads(trailer)
        repeated["entities"] = 2
        b.write_bytes(b"\n".join((header, chunk, item, item, json.dumps(repeated).encode())) + b"\n")
        result = self.cli("ledger", b)
        self.assertEqual(result.returncode, 2)
        self.assertIn(b"duplicate record key", result.stderr)
        with region.open("r+b") as file:
            file.seek(3 * SECTOR)
            file.write(struct.pack(">IB", 5, 2) + b"bad!")
            file.seek(4)
            file.write(struct.pack(">I", 0x301))
        failed = self.cli("extract", self.world, "--world-label", "fixture")
        self.assertEqual(failed.returncode, 2)
        b.write_bytes(failed.stdout)
        self.assertEqual(self.cli("compare", b, b).returncode, 2)

    def test_all_tag_widths_nesting_and_invalid_framing(self):
        key_values = [
            tag(kind, str(kind).encode(), bytes(range(width))) for kind, width in
            ((1, 1), (2, 2), (3, 4), (4, 8), (5, 4), (6, 8))
        ]
        key_values += [
            tag(kind, str(kind).encode(), struct.pack(">i", 2) + bytes(range(2 * width))) for kind, width in
            ((7, 1), (11, 4), (12, 8))
        ]
        key_values += [tag(8, b"8", string(b"text")),
                       tag(9, b"9", struct.pack(">BiBiq", 9, 1, 4, 1, 42)),
                       tag(10, b"10", compound())]
        body = entity(b"Item", *key_values)
        raw = named(b"", compound_list(b"Entities", body))
        self.assertEqual(bytes(list(gate.chunk_rows({}, raw, False))[-1][1]), body)
        for count in (0, -1):
            raw = named(b"", tag(9, b"Entities", struct.pack(">Bi", 0, count)))
            self.assertEqual(len(list(gate.chunk_rows({}, raw, True))), 0)
        for bad in (tag(7, b"a", struct.pack(">i", -1)),
                    tag(12, b"a", struct.pack(">i", -1)),
                    tag(9, b"Entities", struct.pack(">Bi", 0, 1)),
                    tag(1, b"Entities", b"\0"),
                    tag(9, b"Entities", struct.pack(">Bib", 1, 1, 0))):
            with self.assertRaises(ValueError):
                list(gate.chunk_rows({}, named(b"", bad), False))
        child = tag(1, b"leaf", b"\0")
        for _ in range(511):
            child = tag(10, b"c", compound(child))
        self.assertEqual(len(list(gate.chunk_rows({}, named(b"", child), False))), 1)
        with self.assertRaisesRegex(ValueError, "nesting"):
            list(gate.chunk_rows({}, named(b"", tag(10, b"c", compound(child))), False))
        for depth in (511, 512):
            nested = struct.pack(">BiB", 1, 1, 0)
            for _ in range(depth - 1):
                nested = struct.pack(">Bi", 9, 1) + nested
            raw = named(b"", tag(9, b"lists", nested))
            if depth == 511:
                self.assertEqual(len(list(gate.chunk_rows({}, raw, False))), 1)
            else:
                with self.assertRaisesRegex(ValueError, "nesting"):
                    list(gate.chunk_rows({}, raw, False))
        self.assertRaises(ValueError, gate.java_string, bytes.fromhex("f09f9880"))

    def test_legacy_root_dimension_inventory_and_zero_length(self):
        root = self.world / "region/r.0.0.mca"
        rider = entity(b"Item", tag(10, b"Riding", entity(b"Pig")))
        raw = named(b"", compound_list(b"Entities", rider))
        write_region(root, [(0, 2, 3, raw), (1, 3, 3, None)])
        write_region(self.world / "DIM1/entities/r.0.0.mca", [(0, 2, 3, raw)])
        write_region(self.world / "DIM-1/entities/r.0.0.mca", [(0, 2, 3, raw)])
        write_region(self.world / "dimensions/minecraft/overworld/entities/r.0.0.mca", [(0, 2, 3, raw)])
        capture = list(gate.extract_rows(self.world, "world", ["minecraft:overworld"]))
        self.assertEqual(capture[0]["dimensions"],
                         ["minecraft:overworld", "minecraft:the_end", "minecraft:the_nether"])
        labels = {row["file"].split("/")[0]: row["dimension"] for row in capture[1:-1]}
        self.assertEqual(labels, {"DIM-1": "minecraft:the_nether", "DIM1": "minecraft:the_end",
                                  "dimensions": "minecraft:overworld", "region": "minecraft:overworld"})
        zero = capture[-2]
        self.assertTrue(any(row.get("item", {}).get("riding") for row in capture))
        self.assertEqual(zero["state"], "zero-length")
        self.assertEqual(capture[-1]["chunks"], 5)
        with root.open("r+b") as file:
            file.truncate(3 * SECTOR + 4)
        self.assertEqual(self.cli("extract", self.world).returncode, 2)

    def test_malformed_saved_forms_do_not_count(self):
        body = entity(b"Item", tag(8, b"Owner", string(b"bad")), int_array(b"Thrower", [1, 2, 3]),
                      tag(10, b"Item", compound(tag(1, b"components", b"\0"))),
                      tag(3, b"Age", bytes(4)))
        raw = named(b"", compound_list(b"Entities", body, entity(
            b"Item", int_array(b"Owner", [0, 0, 0, 0]), int_array(b"UUID", []))))
        rows = list(gate.chunk_rows({}, raw, False))
        self.assertEqual(rows[-1][0]["item"]["owner"], "present")
        self.assertIsNone(rows[-1][0]["item"]["uuid"])
        self.assertEqual(rows[-2][0]["item"], {
            "owner": "malformed", "thrower": "malformed", "components": "malformed",
            "age": "malformed", "pickup_delay": "missing", "uuid": None, "riding": False, "ridden": False,
        })

    def test_compressed_sidecar_and_multisector_inline(self):
        path = self.world / "entities/r.0.0.mca"
        raw = named(b"", compound_list(b"Entities", entity(
            b"Item", tag(7, b"payload", struct.pack(">i", 9000) + bytes(9000)))))
        write_region(path, [(0, 2, 3, raw)])
        inline = list(gate.world_rows(self.world, "world"))
        with path.open("r+b") as file:
            file.truncate(2 * SECTOR + 5 + len(raw))
        self.assertEqual(inline, list(gate.world_rows(self.world, "world")))
        write_region(path, [(0, 2, 128 | 2, b"")])
        path.with_name("c.0.0.mcc").write_bytes(zlib.compress(raw) + b"padding")
        self.assertEqual(inline, list(gate.world_rows(self.world, "world")))
        self.assertEqual(raw, gate.decode_region(1, gzip.compress(raw[:12]) + gzip.compress(raw[12:]) + bytes(8)))
        write_region(path, [(0, 2, 128 | 1, b"")])
        path.with_name("c.0.0.mcc").write_bytes(gzip.compress(raw))
        self.assertEqual(inline, list(gate.world_rows(self.world, "world")))
        for codec, payload in ((127, raw), (2, zlib.compress(raw)[:-3]), (1, gzip.compress(raw)[:-3])):
            write_region(path, [(0, 2, codec, payload)])
            self.assertEqual(self.cli("extract", self.world).returncode, 2)

    def test_passenger_swaps_and_duplicate_identities_keep_positions(self):
        uuid = int_array(b"UUID", [1, 2, 3, 4])
        a = entity(b"Item", uuid, tag(1, b"Aa", b"\x01"), tag(1, b"BB", b"\x02"))
        b = entity(b"Item", uuid, tag(1, b"BB", b"\x02"), tag(1, b"Aa", b"\x01"),
                   *(tag(1, str(i).encode(), b"\0") for i in range(60)))
        c = entity(b"Item", uuid, tag(1, b"BB", b"\x02"))
        def records(first, second):
            raw = named(b"", compound_list(b"Entities", entity(b"Pig", compound_list(b"Passengers", *first)),
                                            entity(b"Pig", compound_list(b"Passengers", *second))))
            return {gate.row_key(row): row for row, _ in gate.chunk_rows(
                {"world": "scene", "dimension": "minecraft:overworld", "file": "entities/r.0.0.mca",
                 "chunk": [0, 0]}, raw, False)}

        before = records((a, b), (c,))
        after = records((b,), (a, c))
        self.assertEqual([row["sha256"] for row in before.values() if row.get("id") == "Item"],
                         [sha256(raw).hexdigest() for raw in (a, b, c)])
        reverse = entity(b"Item", uuid, tag(1, b"BB", b"\x02"), tag(1, b"Aa", b"\x01"))
        changed_order = list(gate.compare(before, records((reverse, b), (c,))))
        self.assertEqual(len(changed_order), 3)
        self.assertTrue(all(change["status"] == "changed" for change in changed_order))
        changes = [change for change in gate.compare(before, after)
                   if change.get("before", change.get("after")).get("id") == "Item"]
        self.assertEqual([(change["status"], change.get("before", change.get("after"))["position"])
                          for change in changes],
                         [("changed", ["Entities", 0, "Passengers", 0]),
                          ("missing", ["Entities", 0, "Passengers", 1]),
                          ("changed", ["Entities", 1, "Passengers", 0]),
                          ("added", ["Entities", 1, "Passengers", 1])])

    @unittest.skipUnless(
        gate.find_library("lz4") and gate.find_library("xxhash"),
        "optional liblz4/libxxhash not installed",
    )
    def test_lz4_match_through_region_and_java_compatibility_error(self):
        path = self.world / "entities/r.0.0.mca"
        raw = named(b"", compound_list(b"Entities", entity(
            b"Item", tag(7, b"payload", struct.pack(">i", 500) + bytes(500)))))
        library = ctypes.CDLL(gate.find_library("lz4"))
        compress = library.LZ4_compress_default
        compress.argtypes = (ctypes.c_char_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_int)
        compress.restype = ctypes.c_int
        _, checksum = gate.lz4_functions()
        header = struct.Struct("<8sBIII")
        end = header.pack(b"LZ4Block", 0x16, 0, 0, 0)

        def compressed_block(data):
            buffer = ctypes.create_string_buffer(len(data))
            size = compress(data, buffer, len(data), len(buffer))
            self.assertTrue(0 < size < len(data))
            return header.pack(b"LZ4Block", 0x26, size, len(data),
                               checksum(data, len(data), 0x9747B28C) & 0x0FFFFFFF) + buffer.raw[:size]

        stream = compressed_block(raw[:250]) + compressed_block(raw[250:]) + end
        write_region(path, [(0, 2, 4, stream)])
        self.assertEqual(bytes(list(gate.world_rows(self.world, "world"))[0][1]), raw)
        write_region(path, [(0, 2, 128 | 4, b"")])
        path.with_name("c.0.0.mcc").write_bytes(stream)
        self.assertEqual(bytes(list(gate.world_rows(self.world, "world"))[0][1]), raw)
        for vector in (
            "4c5a34426c6f636b260400000010000000eace86020c000007",
            "4c5a34426c6f636b260500000005000000f5a1570e100301000c",
            "4c5a34426c6f636b2620000000270000002817d90bb112cd89673ffd3d11ad97420600708664345bbd2cb70b00248fc80b0020a52b",
        ):
            write_region(path, [(0, 2, 4, bytes.fromhex(vector) + end)])
            result = self.cli("extract", self.world)
            self.assertEqual(result.returncode, 2, result)
            self.assertIn(b"LZ4", result.stderr)

    @unittest.skipUnless(
        gate.find_library("lz4") and gate.find_library("xxhash"),
        "optional liblz4/libxxhash not installed",
    )
    def test_lz4_java_compressed_and_raw_blocks(self):
        gate.lz4_functions()
        # Fixed LZ4 block and checksum for b"test"; the LZ4 sequence is four final literals.
        header = struct.Struct("<8sBIII")
        checksum = 0x06A3DC3A
        raw = header.pack(b"LZ4Block", 0x10, 4, 4, checksum) + b"test"
        compressed = header.pack(b"LZ4Block", 0x20, 5, 4, checksum) + b"\x40test"
        end = header.pack(b"LZ4Block", 0x10, 0, 0, 0)
        self.assertEqual(gate.decode_region(4, raw + compressed + end), b"testtest")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            gate.decode_region(4, raw.replace(b"test", b"rest") + end)


if __name__ == "__main__":
    unittest.main()
