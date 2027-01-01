import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import net_capture

BLOCK_EVENT = (7, "block_event", "0000000000000000010203")
BLOCK_UPDATE = (8, "block_update", "000000000000000004")
DELIMITER = (0, "bundle_delimiter", "")
RELATIVE_MOVE = (54, "move_entity_pos", "0702000000000001")
FIRST_SCORE = (112, "set_score", "02236301740a0000")
SECOND_SCORE = (112, "set_score", "02236301740b0000")
PACKETS = [BLOCK_EVENT, BLOCK_UPDATE, DELIMITER, RELATIVE_MOVE, DELIMITER, FIRST_SCORE, SECOND_SCORE]


def clientbound(packets, conn=1):
    return [{"conn": conn, "t": 0.125, "dir": "s2c", "state": "play",
             "id": packet_id, "name": name, "size": len(data) // 2, "data": data}
            for packet_id, name, data in packets]


def write_capture(path, *connections, footer=True, incomplete=None):
    rows = [row for connection in connections for row in connection]
    if footer:
        rows.append({"event": "capture_end", "connections": len(connections), "incomplete": incomplete or {}})
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")


class NetCaptureOrderTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.reference = Path(directory.name) / "a.jsonl"
        self.candidate = Path(directory.name) / "b.jsonl"
        write_capture(self.reference, clientbound(PACKETS))

    def diff(self, packets=None, *args, legacy=False):
        if packets is not None:
            write_capture(self.candidate, clientbound(packets))
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            mode = [] if legacy else ["--order"]
            code = net_capture.main(["diff", str(self.reference), str(self.candidate), *mode, *args])
        return code, output.getvalue()

    def test_identical(self):
        self.assertEqual(self.diff(PACKETS)[0], 0)

    def test_swapped_pair(self):
        code, output = self.diff([BLOCK_UPDATE, BLOCK_EVENT, *PACKETS[2:]])
        self.assertEqual(code, 1)
        self.assertIn("packet 1 play/block_event (id=7)", output)
        self.assertIn("packet 1 play/block_update (id=8)", output)

    def test_relative_move_crosses_bundle_boundary(self):
        code, output = self.diff([*PACKETS[:3], DELIMITER, RELATIVE_MOVE, *PACKETS[5:]])
        self.assertEqual(code, 1)
        self.assertIn("packet 4 play/move_entity_pos (id=54) bundle=member", output)
        self.assertIn("packet 4 play/bundle_delimiter (id=0) bundle=close", output)

    def test_dropped_packet(self):
        code, output = self.diff(PACKETS[:-1])
        self.assertEqual(code, 1)
        self.assertIn("A packet 7 play/set_score (id=112)", output)
        self.assertIn("B <end>", output)

    def test_duplicated_packet(self):
        code, output = self.diff([PACKETS[0], *PACKETS])
        self.assertEqual(code, 1)
        self.assertIn("A packet 2 play/block_update (id=8)", output)
        self.assertIn("B packet 2 play/block_event (id=7)", output)

    def test_extra_packet_in_empty_window(self):
        code, output = self.diff([*PACKETS[:-1], BLOCK_EVENT, SECOND_SCORE],
                                 "--between", f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 1)
        self.assertIn("A <end>", output)
        self.assertIn("B packet 7 play/block_event", output)

    def test_legacy_diff_shows_name_difference_but_returns_success(self):
        code, output = self.diff([BLOCK_UPDATE, *PACKETS[1:]], legacy=True)
        self.assertIsNone(code)
        self.assertIn("-play/block_event", output)
        self.assertIn("+play/block_update", output)

    def test_byte_difference_for_same_packet_id(self):
        prefix = "00" * 30
        a, b = (24, "custom_payload", prefix + "01"), (24, "custom_payload", prefix + "02")
        write_capture(self.reference, clientbound([a]))
        code, output = self.diff([b])
        self.assertEqual(code, 1)
        self.assertIn("First differing payload byte offset: 30", output)

    def test_truncated_capture_at_a_line_boundary(self):
        write_capture(self.candidate, clientbound(PACKETS), footer=False)
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("missing capture footer", output)

    def test_truncated_capture_inside_footer(self):
        write_capture(self.candidate, clientbound(PACKETS))
        self.candidate.write_bytes(self.candidate.read_bytes()[:-5])
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("unterminated JSON line", output)

    def test_mismatched_connection_sets(self):
        write_capture(self.candidate, clientbound(PACKETS), clientbound([BLOCK_EVENT], conn=2))
        code, output = self.diff()
        self.assertEqual(code, 1)
        self.assertIn("Connection 2 missing from A", output)

    def test_differences_on_two_interleaved_connections(self):
        a1, a2 = clientbound([BLOCK_EVENT, BLOCK_UPDATE]), clientbound([FIRST_SCORE, SECOND_SCORE], conn=2)
        b1, b2 = a1[::-1], a2[::-1]
        write_capture(self.reference, [a1[0], a2[0], a1[1]], [a2[1]])
        write_capture(self.candidate, [b2[0], b1[0], b1[1]], [b2[1]])
        code, output = self.diff()
        self.assertEqual(code, 1)
        self.assertEqual(output.count("first clientbound difference"), 2)
        self.assertIn("Connection 2", output)

    def test_unclosed_bundle(self):
        code, output = self.diff(PACKETS[:4])
        self.assertEqual(code, 2)
        self.assertIn("unclosed play bundle", output)

    def test_delimiter_with_payload(self):
        code, output = self.diff([*PACKETS[:2], (0, "bundle_delimiter", "00"), *PACKETS[3:]])
        self.assertEqual(code, 2)
        self.assertIn("bundle delimiter has a payload", output)

    def test_capture_head_cannot_substitute_for_payload(self):
        row, = clientbound([BLOCK_EVENT])
        row["head"] = row.pop("data")
        write_capture(self.candidate, [row])
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("missing full payload", output)

    def test_out_of_range_id(self):
        code, output = self.diff([(2**31, "block_event", BLOCK_EVENT[2])])
        self.assertEqual(code, 2)
        self.assertIn("unknown packet state, id or name", output)

    def test_proxy_stopped_with_an_active_connection(self):
        write_capture(self.candidate, clientbound(PACKETS),
                      incomplete={1: "proxy stopped before both directions reached EOF"})
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("proxy stopped before both directions reached EOF", output)

    def test_window_start_is_ambiguous(self):
        code, output = self.diff([*PACKETS, FIRST_SCORE],
                                 "--between", f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 2)
        self.assertIn("matched 2 packets", output)

    def test_window_end_is_missing(self):
        code, output = self.diff(PACKETS[:-1],
                                 "--between", f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 2)
        self.assertIn("matched 0 packets", output)

    def test_window_rejects_a_bundle_member_as_anchor(self):
        code, output = self.diff(PACKETS,
                                 "--between", f"move_entity_pos:{RELATIVE_MOVE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 2)
        self.assertIn("cuts a bundle", output)

    def test_rejects_unknown_direction(self):
        row, = clientbound([BLOCK_EVENT])
        row["dir"] = "other"
        write_capture(self.candidate, [row])
        self.assertEqual(self.diff()[0], 2)

    def test_separate_windows_can_use_different_in_band_boundaries(self):
        write_capture(self.reference, clientbound([FIRST_SCORE, BLOCK_EVENT, SECOND_SCORE]))
        third_score = (112, "set_score", "02236301740c0000")
        code, output = self.diff(
            [FIRST_SCORE, SECOND_SCORE, BLOCK_EVENT, third_score],
            "--between", f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}",
            "--between-b", f"set_score:{SECOND_SCORE[2]}", f"set_score:{third_score[2]}",
        )
        self.assertEqual(code, 0, output)

    def test_empty_capture_cannot_bypass_anchor_validation(self):
        write_capture(self.reference)
        write_capture(self.candidate)
        code, output = self.diff(None, "--between", "not-an-anchor", "invalid")
        self.assertEqual(code, 2)
        self.assertIn("expected NAME:HEX", output)
        code, output = self.diff(None, "--between",
                                 f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 2)
        self.assertIn("no clientbound connections", output)

    def test_no_clientbound_packets_on_a_connection_is_invalid(self):
        capture = self.named_connection("Watcher", [], conn=1)
        write_capture(self.candidate, capture)
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("connection 1 has no clientbound packets", output)

    def test_old_seal_does_not_prove_duplex_completion(self):
        write_capture(self.candidate, clientbound(PACKETS))
        self.candidate.write_text(self.candidate.read_text().replace('"incomplete": {}', '"active": []'))
        code, output = self.diff()
        self.assertEqual(code, 2)
        self.assertIn("missing duplex completion status", output)

    def test_window_end_before_start_is_invalid(self):
        code, output = self.diff(PACKETS, "--between",
                                 f"set_score:{SECOND_SCORE[2]}", f"set_score:{FIRST_SCORE[2]}")
        self.assertEqual(code, 2)
        self.assertIn("window anchors are out of order", output)

    def test_disconnect_inside_bundle_is_accepted(self):
        # crates/sunrise-client/src/net/play_bundle.rs:63,167 accepts a bundled disconnect.
        packets = [DELIMITER, (32, "disconnect", "080004646f6e65"), DELIMITER]
        write_capture(self.reference, clientbound(packets))
        self.assertEqual(self.diff(packets)[0], 0)

    def test_start_configuration_inside_bundle_is_invalid(self):
        code, output = self.diff([DELIMITER, (120, "start_configuration", ""), DELIMITER])
        self.assertEqual(code, 2)
        self.assertIn("bundle contains a protocol state change", output)

    def test_explicit_ignores_count_each_removed_packet_on_both_sides(self):
        keep_a = (45, "keep_alive", "0000000000000001")
        keep_b = (45, "keep_alive", "0000000000000002")
        batch = (12, "chunk_batch_start", "")
        a = [keep_a, batch, FIRST_SCORE, keep_a, BLOCK_EVENT, SECOND_SCORE]
        b = [FIRST_SCORE, keep_b, BLOCK_EVENT, batch, keep_b, SECOND_SCORE]
        write_capture(self.reference, clientbound(a))
        anchors = ("--between", f"set_score:{FIRST_SCORE[2]}", f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(self.diff(b, *anchors)[0], 1)
        code, output = self.diff(b, *anchors, "--ignore", "keep_alive,chunk_batch_start")
        self.assertEqual(code, 1)
        self.assertIn("Connection 1, ignored keep_alive counts differ: A=1, B=2", output)
        self.assertIn("Ignored keep_alive: A=1, B=2", output)
        self.assertIn("Ignored chunk_batch_start: A=0, B=1", output)
        code, output = self.diff(b, *anchors, "--ignore", "keep_alive,chunk_batch_start", "--allow-unequal-ignored")
        self.assertEqual(code, 0, output)
        self.assertIn("Ignored keep_alive: A=1, B=2", output)

    def test_ignoring_bundle_delimiters_is_invalid(self):
        code, output = self.diff(PACKETS, "--ignore", "bundle_delimiter")
        self.assertEqual(code, 2)
        self.assertIn("bundle_delimiter cannot be ignored", output)

    @staticmethod
    def spawn(encoded_id, uuid):
        return (1, "add_entity", encoded_id + uuid * 16 + "01" + "00" * 29)

    @staticmethod
    def named_connection(name, packets, conn):
        username = name.encode("utf-8")
        data = bytes([len(username)]) + username + bytes(16)
        hello = {"conn": conn, "dir": "c2s", "state": "login", "id": 0, "name": "hello",
                 "size": len(data), "data": data.hex()}
        return [hello, *clientbound(packets, conn)]

    def test_named_connections_can_swap_accept_order(self):
        alice, bob = [BLOCK_EVENT], [BLOCK_UPDATE]
        write_capture(self.reference, self.named_connection("Alice", alice, 1), self.named_connection("Bob", bob, 2))
        write_capture(self.candidate, self.named_connection("Bob", bob, 1), self.named_connection("Alice", alice, 2))
        code, output = self.diff()
        self.assertEqual(code, 0, output)

    def test_different_login_name_is_reported_even_at_same_accept_id(self):
        write_capture(self.reference, self.named_connection("Alice", [BLOCK_EVENT], 1))
        write_capture(self.candidate, self.named_connection("Bob", [BLOCK_EVENT], 1))
        code, output = self.diff()
        self.assertEqual(code, 1)
        self.assertIn("Connection 'Alice' login #1 missing from B", output)
        self.assertIn("Connection 'Bob' login #1 missing from A", output)

    def test_window_distinguishes_retargeted_move_between_existing_entities(self):
        a = [self.spawn("07", "aa"), self.spawn("08", "bb"), FIRST_SCORE, RELATIVE_MOVE, SECOND_SCORE]
        b = [*a[:3], (54, "move_entity_pos", "0802000000000001"), SECOND_SCORE]
        write_capture(self.reference, clientbound(a))
        code, output = self.diff(b, "--between", f"set_score:{FIRST_SCORE[2]}",
                                 f"set_score:{SECOND_SCORE[2]}")
        self.assertEqual(code, 1)
        self.assertIn("payload byte offset: 0", output)

    def test_swapped_spawn_ids_change_the_target_of_the_same_raw_sound(self):
        sound = (118, "sound_entity", "0100073f8000003f8000000000000000000000")
        a = [self.spawn("07", "aa"), self.spawn("08", "bb"), sound]
        b = [self.spawn("08", "aa"), self.spawn("07", "bb"), sound]
        write_capture(self.reference, clientbound(a))
        code, output = self.diff(b)
        self.assertEqual(code, 1)
        self.assertIn("play/add_entity", output)

    def test_unequal_ignore_counts_cannot_cancel_across_connections(self):
        keep = (45, "keep_alive", "0000000000000001")
        write_capture(self.reference, clientbound([BLOCK_EVENT, keep]), clientbound([BLOCK_EVENT], conn=2))
        write_capture(self.candidate, clientbound([BLOCK_EVENT]), clientbound([BLOCK_EVENT, keep], conn=2))
        code, output = self.diff(None, "--ignore", "keep_alive")
        self.assertEqual(code, 1)
        self.assertIn("Ignored keep_alive: A=1, B=1", output)
        self.assertIn("Connection 1, ignored keep_alive counts differ: A=1, B=0", output)
        self.assertIn("Connection 2, ignored keep_alive counts differ: A=0, B=1", output)

    def test_legacy_readers_skip_only_the_seal(self):
        packets = clientbound([BLOCK_EVENT])
        write_capture(self.candidate, packets)
        rows = net_capture.load(self.candidate)
        self.assertIn("connection 1: 1 packets", net_capture.summary(rows))
        self.assertEqual(net_capture.sequence(rows, 1), ["play/block_event"])
        for reader in (net_capture.summary, lambda rows: net_capture.sequence(rows, 1)):
            with self.subTest(reader=reader), self.assertRaisesRegex(KeyError, "conn"):
                reader([*rows, {}])

    @staticmethod
    def add_entity(*, entity_id="ac02", uuid="aa", kind="8101", position="00" * 24,
                   velocity="00", angles="102030", data="ac02"):
        # Layout from crates/sunrise-protocol/src/packets/play.rs:89, buf.rs:816 and ids.rs:139.
        return (1, "add_entity", entity_id + uuid * 16 + kind + position + velocity + angles + data)

    def test_uuid_mask_leaves_variable_width_id_and_every_other_byte_exact(self):
        write_capture(self.reference, clientbound([self.add_entity()]))
        different_uuid = self.add_entity(uuid="bb")
        self.assertEqual(self.diff([different_uuid])[0], 1)
        code, output = self.diff([different_uuid], "--mask", "add_entity.uuid")
        self.assertEqual(code, 0, output)
        self.assertIn("Masked add_entity.uuid: A=1, B=1", output)
        for changed in (self.add_entity(entity_id="07", uuid="bb"), self.add_entity(kind="01", uuid="bb"),
                        self.add_entity(angles="102031", uuid="bb"), self.add_entity(data="ad02", uuid="bb"),
                        self.add_entity(position="3ff0000000000000" + "00" * 16, uuid="bb")):
            with self.subTest(changed=changed):
                self.assertEqual(self.diff([changed], "--mask", "add_entity.uuid")[0], 1)

    def test_velocity_mask_handles_zero_fixed_and_extended_encodings(self):
        packets = [self.add_entity(), self.add_entity(entity_id="07", velocity="010102030405")]
        write_capture(self.reference, clientbound(packets))
        other = [self.add_entity(velocity="0401020304058001"),
                 self.add_entity(entity_id="07", velocity="00")]
        self.assertEqual(self.diff(other)[0], 1)
        code, output = self.diff(other, "--mask", "add_entity.velocity")
        self.assertEqual(code, 0, output)
        self.assertIn("Masked add_entity.velocity: A=2, B=2", output)
        other[0] = self.add_entity(uuid="bb", velocity="0401020304058001")
        self.assertEqual(self.diff(other, "--mask", "add_entity.velocity")[0], 1)
        self.assertEqual(self.diff(other, "--mask", "add_entity.velocity", "--mask", "add_entity.uuid")[0], 0)
        self.assertEqual(self.diff(other, "--mask", "add_entity.velocity,add_entity.uuid")[0], 0)

    def test_mask_refuses_unknown_field_and_malformed_matching_packet(self):
        write_capture(self.reference, clientbound([self.add_entity()]))
        code, output = self.diff([self.add_entity()], "--mask", "add_entity.position")
        self.assertEqual(code, 2)
        self.assertIn("unknown mask", output)
        for broken in ("ac02aa", self.add_entity(velocity="04", angles="", data="")[2], self.add_entity()[2] + "00"):
            with self.subTest(broken=broken):
                code, output = self.diff([(1, "add_entity", broken)], "--mask", "add_entity.uuid")
                self.assertEqual(code, 2)
                self.assertIn("invalid add_entity layout", output)

    def test_all_reports_insert_delete_and_replace_using_masked_alignment(self):
        a = [self.add_entity(), BLOCK_EVENT, FIRST_SCORE, BLOCK_UPDATE, SECOND_SCORE, RELATIVE_MOVE]
        b = [self.add_entity(uuid="bb"), FIRST_SCORE, DELIMITER, DELIMITER, BLOCK_UPDATE, SECOND_SCORE, BLOCK_EVENT]
        write_capture(self.reference, clientbound(a))
        code, output = self.diff(b, "--mask", "add_entity.uuid", "--all")
        self.assertEqual(code, 1)
        self.assertIn("delete A packet 2; B before packet 2", output)
        self.assertIn("insert A before packet 4; B packets 3-4", output)
        self.assertIn("replace A packet 6; B packet 7", output)
        self.assertIn("A packet 6 play/move_entity_pos", output)
        self.assertIn("B packet 7 play/block_event", output)
        self.assertNotIn("play/add_entity", output)
        code, output = self.diff(b, "--mask", "add_entity.uuid")
        self.assertEqual(code, 1)
        self.assertEqual(output.count("first clientbound difference"), 1)
        self.assertNotIn("play/move_entity_pos", output)

    def test_unsealed_requires_opt_in_and_warns_for_each_file(self):
        write_capture(self.reference, clientbound(PACKETS), footer=False)
        write_capture(self.candidate, clientbound(PACKETS), footer=False)
        self.assertEqual(self.diff()[0], 2)
        warnings = io.StringIO()
        with contextlib.redirect_stderr(warnings):
            code, output = self.diff(None, "--allow-unsealed")
        self.assertEqual(code, 0, output)
        for path in (self.reference, self.candidate):
            self.assertIn(f"{path}: completeness is not verified", warnings.getvalue())

    def test_unsealed_opt_in_refuses_partial_line_or_present_incomplete_seal(self):
        write_capture(self.candidate, clientbound(PACKETS), footer=False)
        self.candidate.write_bytes(self.candidate.read_bytes() + b'{"conn":')
        code, output = self.diff(None, "--allow-unsealed")
        self.assertEqual(code, 2)
        self.assertIn("unterminated JSON line", output)
        write_capture(self.candidate, clientbound(PACKETS), incomplete={1: "forced stop"})
        code, output = self.diff(None, "--allow-unsealed")
        self.assertEqual(code, 2)
        self.assertIn("incomplete capture", output)

    def test_unsealed_opt_in_refuses_a_row_cut_after_its_carriage_return(self):
        write_capture(self.candidate, clientbound(PACKETS), footer=False)
        self.candidate.write_bytes(self.candidate.read_bytes().rstrip(b"\n") + b"\r")
        code, output = self.diff(None, "--allow-unsealed")
        self.assertEqual(code, 2)
        self.assertIn("unterminated JSON line", output)

    def test_all_past_the_alignment_bound_reports_by_position(self):
        from tools import net_capture_order
        self.addCleanup(setattr, net_capture_order, "MAX_ALIGNMENT_CELLS", net_capture_order.MAX_ALIGNMENT_CELLS)
        net_capture_order.MAX_ALIGNMENT_CELLS = 3
        a = [FIRST_SCORE, BLOCK_EVENT, BLOCK_EVENT, BLOCK_UPDATE, SECOND_SCORE]
        b = [FIRST_SCORE, BLOCK_UPDATE, BLOCK_EVENT, BLOCK_EVENT, SECOND_SCORE]
        write_capture(self.reference, clientbound(a))
        code, output = self.diff(b, "--all")
        self.assertEqual(code, 1)
        self.assertIn("region too large to align, compared by position: A packets 2-4; B packets 2-4", output)
        self.assertIn("A packet 2 play/block_event", output)
        self.assertIn("B packet 4 play/block_event", output)
        self.assertNotIn("packet 3 play", output)
        self.assertNotIn("set_score", output)

    def test_all_aligns_only_between_the_common_ends(self):
        a = [FIRST_SCORE, BLOCK_EVENT, SECOND_SCORE]
        b = [FIRST_SCORE, BLOCK_EVENT, BLOCK_UPDATE, SECOND_SCORE]
        write_capture(self.reference, clientbound(a))
        code, output = self.diff(b, "--all")
        self.assertEqual(code, 1)
        self.assertIn("insert A before packet 3; B packet 3", output)
        self.assertEqual(output.count("play/"), 1)

    def test_order_cli_runs_in_isolated_mode_from_another_directory_and_as_module(self):
        write_capture(self.candidate, clientbound(PACKETS))
        script = Path(net_capture.__file__).resolve()
        args = ["diff", str(self.reference), str(self.candidate), "--order"]
        for options, cwd in ((["-I", str(script)], self.reference.parent),
                             (["-m", "tools.net_capture"], script.parents[1])):
            with self.subTest(options=options):
                run = subprocess.run([sys.executable, *options, *args], cwd=cwd, capture_output=True,
                                     text=True, timeout=5)
                self.assertEqual(run.returncode, 0, run.stderr)
                self.assertIn("Clientbound order and payloads match", run.stdout)

    def test_rotation_and_motion_masks_preserve_entity_ids_and_other_spawn_fields(self):
        # Layouts from crates/sunrise-protocol/src/packets/play.rs:89,553 and generated ids.rs.
        a = [self.add_entity(), (103, "set_entity_motion", "ac02" + "00")]
        b = [self.add_entity(angles="040506"), (103, "set_entity_motion", "ac02" + "0401020304058001")]
        write_capture(self.reference, clientbound(a))
        self.assertEqual(self.diff(b, "--mask", "add_entity.rotation")[0], 1)
        self.assertEqual(self.diff(b, "--mask", "set_entity_motion.velocity")[0], 1)
        masks = "--mask", "add_entity.rotation,set_entity_motion.velocity"
        code, output = self.diff(b, *masks)
        self.assertEqual(code, 0, output)
        self.assertIn("Masked add_entity.rotation: A=1, B=1", output)
        self.assertIn("Masked set_entity_motion.velocity: A=1, B=1", output)
        for changed in ("0700", "ac02040102030405"):
            code, output = self.diff([b[0], (103, "set_entity_motion", changed)], *masks)
            if changed == "0700":
                self.assertEqual(code, 1, output)
            else:
                self.assertEqual(code, 2)
                self.assertIn("invalid set_entity_motion layout", output)

    def test_masks_still_report_missing_packets_and_count_each_side(self):
        write_capture(self.reference, clientbound([self.add_entity(), self.add_entity()]))
        code, output = self.diff([self.add_entity(uuid="bb")], "--mask", "add_entity.uuid", "--all")
        self.assertEqual(code, 1)
        self.assertIn("Masked add_entity.uuid: A=2, B=1", output)
        self.assertIn("delete A packet 2; B end of compared range", output)

    def test_set_time_game_time_mask_preserves_clock_entries(self):
        # SetTime and ClockState codecs are in crates/sunrise-protocol/src/packets/play.rs:617–626.
        clocks = "0180017f3f0000003f800000"
        a = (115, "set_time", "0000000000000001" + clocks)
        b = (115, "set_time", "0000000000000002" + clocks)
        write_capture(self.reference, clientbound([a]))
        self.assertEqual(self.diff([b])[0], 1)
        code, output = self.diff([b], "--mask", "set_time.game_time")
        self.assertEqual(code, 0, output)
        self.assertIn("Masked set_time.game_time: A=1, B=1", output)
        self.assertEqual(self.diff([b], "--mask", "set_time.clock_values")[0], 1)
        changed_clock = (115, "set_time", "0000000000000002" + clocks.replace("017f", "017e"))
        self.assertEqual(self.diff([changed_clock], "--mask", "set_time.game_time")[0], 1)

    def test_set_time_clock_values_mask_preserves_keys_rates_count_and_game_time(self):
        game_time = "0000000000000001"
        a = (115, "set_time", game_time + "0280017f3f0000003f8000000280010000000040000000")
        b = (115, "set_time", game_time + "02800180013e8000003f80000002" + "ff" * 9 + "010000000040000000")
        write_capture(self.reference, clientbound([a]))
        self.assertEqual(self.diff([b])[0], 1)
        code, output = self.diff([b], "--mask", "set_time.clock_values")
        self.assertEqual(code, 0, output)
        self.assertIn("Masked set_time.clock_values: A=1, B=1", output)
        for old, new in ((game_time, "0000000000000002"), ("0280018001", "0281018001"),
                         ("3f80000002", "0000000002")):
            with self.subTest(old=old):
                changed = (115, "set_time", b[2].replace(old, new, 1))
                self.assertEqual(self.diff([changed], "--mask", "set_time.clock_values")[0], 1)
        self.assertEqual(self.diff([(115, "set_time", game_time + "00")], "--mask", "set_time.clock_values")[0], 1)
        self.assertEqual(self.diff([(115, "set_time", "0000000000000002" + b[2][16:])],
                                   "--mask", "set_time.game_time,set_time.clock_values")[0], 0)

    def test_set_time_masks_refuse_malformed_clock_layout(self):
        game_time = "0000000000000001"
        write_capture(self.reference, clientbound([(115, "set_time", game_time + "00")]))
        invalid = (game_time, game_time + "0000", game_time + "ffffffff0f", game_time + "010180",
                   game_time + "0101" + "80" * 10 + "000000000000000000")
        for mask in ("set_time.game_time", "set_time.clock_values"):
            for data in invalid:
                with self.subTest(mask=mask, data=data):
                    code, output = self.diff([(115, "set_time", data)], "--mask", mask)
                    self.assertEqual(code, 2)
                    self.assertIn("invalid set_time layout", output)

    def test_cli_deep_json_missing_table_and_ascii_all_hunks(self):
        root = self.reference.parent
        nested = root / "nested.jsonl"
        nested.write_text("[" * 1200 + "]" * 1200 + "\n", encoding="utf-8")
        write_capture(self.reference, clientbound([BLOCK_EVENT]))
        with mock.patch("sys.stdout", io.StringIO()) as out:
            code = net_capture.main(["diff", str(nested), str(self.reference), "--order"])
        self.assertEqual(code, 2)
        self.assertIn(f"{nested}:1:", out.getvalue())

        with mock.patch.object(net_capture, "load_names", side_effect=OSError("missing table")):
            with mock.patch("sys.stdout", io.StringIO()) as out:
                code = net_capture.main(["diff", str(self.reference), str(self.reference), "--order"])
        self.assertEqual(code, 2)
        self.assertIn("missing table", out.getvalue())

        a_path, b_path = root / "ascii_a.jsonl", root / "ascii_b.jsonl"
        write_capture(a_path, clientbound([BLOCK_EVENT, BLOCK_EVENT, BLOCK_EVENT]))
        write_capture(b_path, clientbound([BLOCK_EVENT]))
        env = dict(os.environ, PYTHONIOENCODING="ascii")
        proc = subprocess.run(
            [sys.executable, str(Path(net_capture.__file__).resolve()), "diff", str(a_path), str(b_path), "--order", "--all"],
            capture_output=True, text=True, encoding="ascii", env=env, check=False,
        )
        self.assertEqual(proc.returncode, 1, proc.stderr)
        self.assertIn("packets 2-3", proc.stdout)
