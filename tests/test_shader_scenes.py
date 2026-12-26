"""tools/shader_scenes.py and shader_scenes_report.py: the scene file, the commands each view sends, the camera
and pack checks, the capture of one view through a scripted game, the staged pack's identity, the PNG reader and the
exact comparison of base and head (no game is started)."""

import argparse
import contextlib
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest import mock
import zlib

from tools import perf_bench
from tools import shader_scenes as ss
from tools import shader_scenes_report as rp


def scene(**changes):
    data = {
        "format": 1, "seed": 318, "size": [4, 2],
        "views": [{"name": "a", "dimension": "overworld", "pos": [1.5, 64.0, -2.5], "yaw": 90.0, "pitch": 10.0,
                   "time": 6000, "weather": "rain", "setup": ["/setblock 1 64 1 minecraft:torch"]},
                  {"name": "b", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0]}],
    }
    data.update(changes)
    return data


MOVE = ("move", "Player1", (1.5, 64.0, -2.5))
RENDERER = {"gpu": "AMD Radeon RX 7900 XTX (RADV NAVI31)", "vendor": "AMD", "driver": "radv Mesa 25.2.4",
            "device_type": "discrete", "backend": "Vulkan"}


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


def png(width, height, rows, colour=2, filters=None, idat=None):
    """A PNG with these raw rows (bytes per row: width * channels), each with its filter type byte; `idat` replaces
    the compressed stream."""
    filters = filters or [0] * height
    raw = b"".join(bytes([f]) + row for f, row in zip(filters, rows))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, colour, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw) if idat is None else idat) + chunk(b"IEND", b""))


class FakeClock:
    """time.time and time.sleep for code that polls: sleeping only moves the clock."""

    def __init__(self):
        self.t = 1000.0

    def time(self):
        return self.t

    def sleep(self, seconds):
        self.t += seconds


class SceneFileTests(unittest.TestCase):
    def test_the_committed_scene_file_parses(self):
        scenes = ss.load_scenes()
        names = [v["name"] for v in scenes["views"]]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(scenes["size"], [1280, 720])
        # screenshot-sequence refuses to run unless these are off (screenshot_sequence.rs, sequence_refusal).
        self.assertEqual({k: scenes["graphics"][k] for k in ("lodDistance", "taa", "frameGeneration", "shadowCache")},
                         {"lodDistance": "0", "taa": "false", "frameGeneration": "off", "shadowCache": "false"})
        self.assertEqual(scenes["options"]["chunkSectionFadeInTime"], "0.0")

    def test_defaults_are_filled_and_setup_loses_its_slash(self):
        scenes = ss.parse_scenes(scene())
        self.assertEqual((scenes["frames"], scenes["step_ms"]), (64, 50.0))
        self.assertEqual((scenes["settle_seconds"], scenes["move_settle_seconds"]), (2.0, 2.0))
        self.assertEqual(scenes["load_timeout_seconds"], 90.0)
        self.assertEqual(scenes["graphics"], {})
        b = scenes["views"][1]
        self.assertEqual((b["yaw"], b["pitch"], b["time"], b["weather"], b["setup"]), (0.0, 0.0, None, None, []))
        self.assertEqual(scenes["views"][0]["setup"], ["setblock 1 64 1 minecraft:torch"])
        self.assertEqual(ss.parse_scenes(scene(settle_seconds=3))["move_settle_seconds"], 3.0)

    def refused(self, data, field):
        with self.assertRaises(ss.SceneError) as caught:
            ss.parse_scenes(data)
        self.assertIn(field, str(caught.exception))

    def test_refusals_name_the_field(self):
        views = scene()["views"]

        def view(**changes):
            changed = copy.deepcopy(views)
            changed[0].update(changes)
            return scene(views=changed)
        self.refused([], "expected an object")
        self.refused(scene(extra=1), "'extra'")
        self.refused(scene(phase_shots=9), "'phase_shots'")
        self.refused({k: v for k, v in scene().items() if k != "seed"}, "missing 'seed'")
        self.refused(scene(format=2), "format")
        self.refused(scene(format=True), "format")
        self.refused(scene(seed=True), "seed")
        self.refused(scene(seed=2**63), "seed")
        self.refused(scene(size=[1280]), "size")
        self.refused(scene(size=[0, 720]), "size")
        self.refused(scene(size=[8193, 720]), "size")
        self.refused(scene(frames=0), "frames")
        self.refused(scene(frames=10001), "frames")
        self.refused(scene(frames=64.0), "frames")
        self.refused(scene(options={"chatVisibility": "2"}), "chatVisibility")
        self.refused(scene(options={"lang": "fr_fr"}), "lang")
        self.refused(scene(gamerules={"send_command_feedback": "false"}), "send_command_feedback")
        self.refused(scene(step_ms=0), "step_ms")
        self.refused(scene(step_ms=float("inf")), "step_ms")
        self.refused(scene(step_ms="50"), "step_ms")
        self.refused(scene(settle_seconds=-1), "settle_seconds")
        self.refused(scene(views=[]), "views")
        self.refused(scene(views=[views[0], views[0]]), "used twice")
        self.refused(scene(views=[1]), "views[0]")
        self.refused(view(name="../up"), "name")
        self.refused(view(name="A"), "name")
        self.refused(view(dimension="minecraft:overworld"), "dimension")
        self.refused(view(pos=[0, float("nan"), 0]), "pos")
        self.refused(view(pos=[0, 64]), "pos")
        # Where tp may teleport: Level.isInSpawnableBounds of the block the position is in.
        self.refused(view(pos=[30_000_000.0, 64, 0]), "pos")
        self.refused(view(pos=[0, -20_000_000.5, 0]), "pos")
        self.refused(view(pos=[0, 64, -30_000_000.5]), "pos")
        self.assertEqual(ss.parse_scenes(scene(views=[dict(scene()["views"][0], pos=[29_999_999.5, 19_999_999.5,
                                                                                    -30_000_000.0])]))
                         ["views"][0]["pos"], [29_999_999.5, 19_999_999.5, -30_000_000.0])
        # What a wait can take, and the pinned options the game reads back, at the values its reader keeps.
        self.refused(scene(settle_seconds=1e300), "settle_seconds")
        self.refused(scene(load_timeout_seconds=ss.WAIT_LIMIT), "load_timeout_seconds")
        self.refused(scene(options={"fov": "1.1"}), "options.fov")
        self.refused(scene(options={"fov": "wide"}), "options.fov")
        self.refused(scene(options={"fov": "nan"}), "options.fov")
        self.refused(scene(options={"renderDistance": "129"}), "options.renderDistance")
        self.refused(scene(options={"renderDistance": "8.0"}), "options.renderDistance")
        self.refused(scene(options={"simulationDistance": "4"}), "options.simulationDistance")
        self.assertEqual(ss.settings_expected(ss.parse_scenes(scene(options={
            "fov": "-1.0", "renderDistance": "128", "simulationDistance": "5"}))),
            {"render_distance": 128, "simulation_distance": 5, "fov": 30})
        # (degrees - 70) / 40 read back as an int (truncated): 0.0375 is 71.5 degrees, held as 71.
        self.assertEqual(ss.settings_expected(ss.parse_scenes(scene(options={"fov": "0.0375"}))), {"fov": 71})
        self.refused(view(yaw="90"), "yaw")
        self.refused(view(weather="snow"), "weather")
        self.refused(view(time=-1), "time")
        self.refused(view(time=True), "time")
        self.refused(view(setup=["say a\nsay b"]), "setup")
        self.refused(view(setup="say a"), "setup")
        self.refused(view(look=1), "'look'")
        self.refused(scene(options={"fov": 70}), "options")
        self.refused(scene(options={"a:b": "1"}), "options")
        self.refused(scene(graphics={"taa": "false\nhdr:true"}), "graphics")
        self.refused(scene(gamerules={"a b": "1"}), "gamerules")

    def test_the_end_comes_last_and_never_first(self):
        end = {"name": "e", "dimension": "the_end", "pos": [70.5, 90.0, 0.5]}
        a, b = scene()["views"]
        self.assertEqual(len(ss.parse_scenes(scene(views=[a, b, end, dict(end, name="f")]))["views"]), 4)
        self.refused(scene(views=[end, a]), "views[0].dimension")
        self.refused(scene(views=[a, end, b]), "views[2].dimension")

    def test_a_bad_file_is_a_scene_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "s.json"
            path.write_text("{")
            with self.assertRaises(ss.SceneError):
                ss.load_scenes(path)
            with self.assertRaises(ss.SceneError):
                ss.load_scenes(Path(tmp) / "missing.json")

    def test_scene_hash_ignores_key_order_and_sees_values(self):
        a = ss.parse_scenes(scene())
        b = ss.parse_scenes(json.loads(json.dumps(scene()), object_pairs_hook=lambda p: dict(reversed(p))))
        self.assertEqual(rp.scene_hash(a), rp.scene_hash(b))
        self.assertNotEqual(rp.scene_hash(a), rp.scene_hash(ss.parse_scenes(scene(frames=63))))


class CommandTests(unittest.TestCase):
    def test_view_commands_teleport_with_a_decimal_point(self):
        a, b = ss.parse_scenes(scene(views=[
            {"name": "a", "dimension": "overworld", "pos": [1.5, 64, -2], "yaw": 90, "pitch": 10, "time": 6000,
             "weather": "rain", "setup": ["setblock 1 64 1 minecraft:torch"]},
            {"name": "b", "dimension": "the_nether", "pos": [0.00001, 70.0, 3.0]}]))["views"]
        # tp centres a bare integer x or z on its block: 64 and -2 must go out as 64.0 and -2.0; the command reader
        # takes no exponent.
        self.assertEqual(ss.view_commands(a), [
            "execute in minecraft:overworld run tp @a 1.5 64.0 -2.0 90.0 10.0", "time set 6000", "weather rain"])
        self.assertEqual(ss.view_commands(b), ["execute in minecraft:the_nether run tp @a 0.00001 70.0 3.0 0.0 0.0"])
        self.assertEqual(ss.setup_commands(a), ["execute in minecraft:overworld run setblock 1 64 1 minecraft:torch"])

    def test_start_commands_and_options(self):
        scenes = ss.parse_scenes(scene(options={"gamma": "0.5", "fov": "0.0"},
                                       gamerules={"advance_time": "false", "random_tick_speed": "0"}))
        self.assertEqual(ss.start_commands(scenes), [
            "gamerule advance_time false", "gamerule random_tick_speed 0",
            "gamerule advance_time", "gamerule random_tick_speed", "gamemode spectator @a", "tick freeze"])
        self.assertEqual(ss.options_text(scenes["options"], {"version": "5023"}), "version:5023\ngamma:0.5\nfov:0.0\n")

    def test_start_problems_compare_the_queried_rules(self):
        scenes = ss.parse_scenes(scene(gamerules={"advance_time": "false", "random_tick_speed": "0"}))
        self.assertEqual(ss.start_problems(scenes, {"gamerule advance_time": 0, "gamerule random_tick_speed": 0,
                                                    "tick freeze": 1}), [])
        self.assertEqual(ss.start_problems(scenes, {"gamerule advance_time": 1, "tick freeze": None}), [
            "gamerule advance_time is 1, the scene asks for false",
            "gamerule random_tick_speed is None, the scene asks for 0", "tick freeze failed"])

    def test_settle_time(self):
        scenes = ss.parse_scenes(scene(settle_seconds=1, move_settle_seconds=6))
        a, b = scenes["views"]
        self.assertEqual(ss.settle_time(scenes, a, None), 6.0)
        self.assertEqual(ss.settle_time(scenes, dict(a, time=18000), a), 1.0)
        self.assertEqual(ss.settle_time(scenes, b, a), 6.0)
        self.assertEqual(ss.settle_time(scenes, dict(b, settle_seconds=9.0), a), 9.0)


class CameraTests(unittest.TestCase):
    view = ss.parse_scenes(scene())["views"][0]

    def camera(self, **changes):
        camera = {"dimension": "minecraft:overworld", "pos": [1.5, 64.0, -2.5], "yaw": 90.0, "pitch": 10.0,
                  "screen": "playing", "spectator": True, "frozen": True, "day_time": 6000, "raining": True,
                  "thundering": False}
        camera.update(changes)
        return camera

    def test_matching_cameras_have_no_problem(self):
        self.assertEqual(ss.camera_problems(self.view, self.camera()), [])

    def test_the_angles_are_those_the_game_holds_exactly(self):
        # Mth.wrapDegrees on f32s, then the pitch clamp: 270 is held as -90, 180 as -180, 100.5 as 90, 0.1 as the
        # f32 nearest it.
        for yaw, pitch, held in ((270.0, 10.0, (-90.0, 10.0)), (180.0, -100.5, (-180.0, -90.0)),
                                 (-540.0, 450.0, (-180.0, 90.0)), (0.1, 0.0, (0.10000000149011612, 0.0))):
            with self.subTest(yaw=yaw, pitch=pitch):
                view = dict(self.view, yaw=yaw, pitch=pitch)
                self.assertEqual(ss.camera_angles(view), held)
                self.assertEqual(ss.camera_problems(view, self.camera(yaw=held[0], pitch=held[1])), [])
        self.assertEqual(ss.camera_problems(self.view, self.camera(yaw=-270.0)),
                         ["yaw -270.0, view asks for 90.0 (held as 90.0)"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(yaw=90.00001)),
                         ["yaw 90.00001, view asks for 90.0 (held as 90.0)"])

    def test_the_position_is_the_one_sent_exactly(self):
        self.assertEqual(ss.camera_problems(self.view, self.camera(pos=[1.5, 64.0001, -2.5])),
                         ["position [1.5, 64.0001, -2.5], view asks for [1.5, 64.0, -2.5]"])

    def test_each_difference_is_named(self):
        self.assertEqual(ss.camera_problems(self.view, None), ["no camera was read back"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(dimension="minecraft:the_end")),
                         ["dimension minecraft:the_end, view asks for minecraft:overworld"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(pos=[1.5, 64.0, -2.0])),
                         ["position [1.5, 64.0, -2.0], view asks for [1.5, 64.0, -2.5]"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(yaw=91.0, pitch=None)),
                         ["yaw 91.0, view asks for 90.0 (held as 90.0)",
                          "pitch None, view asks for 10.0 (held as 10.0)"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(screen="paused")), ["screen paused is open"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(spectator=False)), ["not in spectator mode"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(frozen=None)),
                         ["the game is not frozen (tick freeze): frozen read back as None"])
        # A day later at the same time of day is another day tick (the moon's phase follows the day).
        self.assertEqual(ss.camera_problems(self.view, self.camera(day_time=30000)), ["time 30000, view asks for 6000"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(day_time=6001)), ["time 6001, view asks for 6000"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(raining=False)),
                         ["weather clear, view asks for rain"])
        self.assertEqual(ss.camera_problems(self.view, self.camera(thundering=True)),
                         ["weather thunder, view asks for rain"])

    def test_settings_and_frozen_read_back(self):
        scenes = ss.parse_scenes(scene(options={"renderDistance": "8", "simulationDistance": "6", "fov": "0.25"}))
        expected = ss.settings_expected(scenes)
        self.assertEqual(expected, {"render_distance": 8, "simulation_distance": 6, "fov": 80})
        self.assertEqual(ss.settings_problems(expected, {"render_distance": 8, "simulation_distance": 6, "fov": 80}),
                         [])
        self.assertEqual(ss.settings_problems(expected, {"render_distance": 12, "simulation_distance": 6, "fov": 80}),
                         ["render_distance 12, the scene pins 8"])
        self.assertEqual(ss.settings_problems(expected, None), ["no drawing settings were read back"])
        self.assertEqual(ss.sunrise_settings({"render_distance": 8}, {"options": {
            "simulationDistance": {"value": 6}, "fov": {"value": 80}}}),
            {"render_distance": 8, "simulation_distance": 6, "fov": 80})
        self.assertIs(ss.sunrise_frozen({"success": True, "chat": ["The game is frozen", "Target tick rate"]}), True)
        self.assertIs(ss.sunrise_frozen({"success": True, "chat": ["The game is running normally"]}), False)
        self.assertIsNone(ss.sunrise_frozen({"success": False, "chat": ["The game is frozen"]}))
        self.assertIsNone(ss.sunrise_frozen({"error": "no game"}))


class PackTests(unittest.TestCase):
    def test_pack_keys(self):
        self.assertEqual(ss.pack_key("none"), "none")
        self.assertEqual(ss.pack_key("/p/BSL_v10.1.8.zip"), "bsl_v10_1_8")
        self.assertEqual(ss.pack_key("/p/Solas Shader V3.9.zip"), "solas_shader_v3_9")
        for bad in ("/p/none.zip", "/p/___.zip"):
            with self.assertRaises(ss.SceneError):
                ss.pack_key(bad)

    def test_packs_sharing_a_folder_name_are_refused(self):
        with contextlib.redirect_stderr(io.StringIO()) as printed:
            self.assertEqual(ss.main(["capture", "--out", "o", "--side", "base", "--bin-dir", "b",
                                      "--pack", "/a/BSL.zip", "--pack", "/b/bsl.zip"]), rp.SETUP_FAILED)
        self.assertIn("share the folder name bsl", printed.getvalue())

    def test_the_recorded_identity_is_the_staged_copys(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            source = tmp / "Pack.zip"
            source.write_bytes(b"one")
            name, digest = ss.stage_pack(source, tmp / "g1")
            staged = tmp / "g1" / "shaderpacks" / "Pack.zip"
            self.assertEqual((name, digest, staged.read_bytes()), ("Pack.zip", rp.sha256_file(staged), b"one"))
            # The source changed after the copy: the identity is still the copy's.
            with mock.patch.object(ss.shutil, "copyfile", side_effect=lambda a, b: (Path(b).write_bytes(b"one"),
                                                                                     Path(a).write_bytes(b"two"))):
                _, again = ss.stage_pack(source, tmp / "g2")
            self.assertEqual(again, digest)
            staged.write_bytes(b"changed")
            self.assertNotEqual(ss.staged_digest(staged), digest)

    def test_the_resources_digest_follows_linked_folders_and_is_taken_again_each_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            shared = tmp / "shared"
            (shared / "minecraft").mkdir(parents=True)
            (shared / "minecraft" / "facts.json").write_text("1")
            resources = tmp / "res"
            resources.mkdir()
            (resources / "sunrise-resources.json").write_text("{}")
            (resources / "assets").symlink_to(shared)
            (shared / "minecraft" / "loop").symlink_to(shared)  # a loop is walked once
            first = ss.resources_digest(resources)
            (shared / "minecraft" / "facts.json").write_text("2")  # a file inside the linked folder
            second = ss.resources_digest(resources)
            self.assertNotEqual(first, second)
            plain = tmp / "plain"
            (plain / "assets" / "minecraft").mkdir(parents=True)
            (plain / "sunrise-resources.json").write_text("{}")
            (plain / "assets" / "minecraft" / "facts.json").write_text("2")
            (plain / "assets" / "minecraft" / "loop").symlink_to(plain / "assets")
            self.assertEqual(second, ss.resources_digest(plain))

    def test_a_folder_the_digest_cant_read_is_a_setup_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            resources = Path(tmp) / "res"
            (resources / "assets").mkdir(parents=True)

            def walk(top, **kwargs):
                kwargs["onerror"](PermissionError(13, "Permission denied", str(resources / "assets")))
                yield from ()
            with mock.patch.object(ss.os, "walk", walk), self.assertRaises(SystemExit) as caught:
                ss.resources_digest(resources)
            self.assertIn("assets can't be read (Permission denied)", str(caught.exception))

    def test_every_path_to_a_linked_folder_is_in_the_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            shared = tmp / "shared"
            shared.mkdir()
            (shared / "facts.json").write_text("1")
            resources = tmp / "res"
            resources.mkdir()
            (resources / "aaa-mirror").symlink_to(shared)  # walked before assets/
            (resources / "assets").symlink_to(shared)
            both = ss.resources_digest(resources)
            (resources / "assets").unlink()
            self.assertNotEqual(ss.resources_digest(resources), both)
            (resources / "assets").symlink_to(shared)
            self.assertEqual(ss.resources_digest(resources), both)
            (resources / "aaa-mirror").unlink()
            self.assertNotEqual(ss.resources_digest(resources), both)

    def test_a_folder_pack_is_hashed_with_what_its_links_point_at(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            outside = tmp / "outside"
            (outside / "lib").mkdir(parents=True)
            (outside / "lib" / "common.glsl").write_text("x")
            pack = tmp / "Pack"
            (pack / "shaders").mkdir(parents=True)
            (pack / "shaders" / "final.fsh").write_text("f")
            (pack / "shaders" / "lib").symlink_to(outside / "lib")
            _, linked = ss.stage_pack(pack, tmp / "g1")
            plain = tmp / "plain" / "Pack"
            (plain / "shaders" / "lib").mkdir(parents=True)
            (plain / "shaders" / "final.fsh").write_text("f")
            (plain / "shaders" / "lib" / "common.glsl").write_text("x")
            self.assertEqual(linked, ss.staged_digest(plain))
            (outside / "lib" / "common.glsl").write_text("y")
            _, changed = ss.stage_pack(pack, tmp / "g2")
            self.assertNotEqual(changed, linked)
            with self.assertRaises(SystemExit):
                ss.stage_pack(tmp / "missing.zip", tmp / "g3")


class PackLogTests(unittest.TestCase):
    def test_pack_events_in_order(self):
        log = "\n".join([
            "[12:00:00] INFO shader pack BSL.zip: 41 programs (gbuffers_basic ...) in 900 ms",
            "[12:00:01] WARN shader pack BSL.zip: composite1: a note",
            "[12:00:02] INFO shader pack Other.zip: 3 programs (a) in 1 ms",
            "[12:00:03] ERROR shader pack BSL.zip: turned off: no gbuffers program compiled",
            "[12:00:04] INFO shader pack BSL.zip: 39 programs (x) in 800 ms",
        ])
        self.assertEqual(ss.pack_events(log, "BSL.zip"),
                         [("programs", 41, None, None), ("off", "no gbuffers program compiled"),
                          ("programs", 39, None, None)])
        self.assertEqual(ss.pack_events(log, "BSL"), [])

    def test_moves_are_read_in_order_with_the_loads(self):
        log = "\n".join(["[1] [Render thread/INFO]: [CHAT] Teleported Player1 to 1.5, 64.0, -2.5",
                         "[2] [Server thread/INFO]: System chat: [Player1: Teleported Player1 to 1.5, 64.0, -2.5]",
                         "[3] INFO shader pack BSL.zip: 41 programs (x) in 9 ms"])
        moved = ("move", "Player1", (1.5, 64.0, -2.5))
        self.assertEqual(ss.pack_events(log, "BSL.zip"), [moved, ("programs", 41, None, None)])
        self.assertEqual(ss.pack_events(log, ""), [moved])
        # Another entity's teleport has its own name; a line of another form is no move.
        log = "\n".join(["[1] [Render thread/INFO]: [CHAT] Teleported Armor Stand to 3.000000, 64.000000, -1.500000",
                         "[2] [Render thread/INFO]: [CHAT] Teleported Player1 to Armor Stand"])
        self.assertEqual(ss.pack_events(log, ""), [("move", "Armor Stand", (3.0, 64.0, -1.5))])

    def watch(self, log):
        clock = FakeClock()
        return ss.PackWatch(lambda: list(log), clock.time, clock.sleep)

    def test_a_load_that_never_comes_or_was_turned_off(self):
        log = [MOVE]
        watch = self.watch(log)
        watch.world_opened()
        watch.move_sent(False, MOVE[2])
        self.assertEqual(watch.before_capture(10)[0], ["the pack never finished loading in this dimension"])
        log += [("off", "no gbuffers program")]
        watch.move_sent(False, MOVE[2])
        log += [MOVE]
        self.assertEqual(watch.before_capture(10)[0], ["the pack was turned off: no gbuffers program"])

    def test_a_move_line_that_never_comes(self):
        watch = self.watch([])
        watch.move_sent(False, MOVE[2])
        self.assertEqual(watch.before_capture(10)[0], ["the teleport's feedback never showed in the log"])

    def test_a_load_during_the_capture(self):
        log = [("programs", 41), MOVE]
        watch = self.watch(log)
        watch.world_opened()
        watch.move_sent(False, MOVE[2])
        self.assertEqual(watch.before_capture(10), ([], []))
        log.append(("programs", 41))
        self.assertEqual(watch.after_capture(), ["1 pack event(s) came during the capture"])

    def test_the_reply_must_name_the_staged_pack(self):
        reply = {"pack": {"kind": "shaders", "name": "/run/game/shaderpacks/BSL.zip"}}
        self.assertEqual(ss.pack_reply_problems(reply, "BSL.zip"), [])
        self.assertEqual(ss.pack_reply_problems(reply, "Other.zip"),
                         [f"the capture drew {reply['pack']}, not Other.zip"])
        self.assertEqual(len(ss.pack_reply_problems({"pack": {"kind": "none", "name": None}}, "BSL.zip")), 1)
        self.assertEqual(ss.pack_reply_problems({"pack": {"kind": "none", "name": None}}, None), [])
        self.assertEqual(ss.pack_reply_problems(reply, None), [f"a pack ran: {reply['pack']}"])
        self.assertEqual(ss.pack_reply_problems({}, None), ["the capture's reply names no pack"])


class BindingTests(unittest.TestCase):
    """A capture tied to the pack build that drew it, from the reply and the log's latest load."""
    nether = ss.parse_scenes(scene())["views"][1]

    def reply(self, dimension, build):
        return {"pack": {"kind": "iris", "name": "/g/shaderpacks/BSL.zip", "dimension": dimension, "build": build}}

    def test_the_reply_and_the_log_name_the_same_build_of_the_views_dimension(self):
        self.assertEqual(ss.binding_problems(self.reply(-1, 2), self.nether, "BSL.zip", ("programs", 8, -1, 2)), [])

    def test_another_build_or_dimension_is_a_problem(self):
        # The log's latest load is a later build than the one that drew (a build logged late): not this capture's.
        self.assertEqual(ss.binding_problems(self.reply(-1, 2), self.nether, "BSL.zip", ("programs", 8, -1, 3)),
                         ["the capture drew build 2 for dimension -1, not the log's latest load (dimension -1, "
                          "build 3)"])
        self.assertEqual(ss.binding_problems(self.reply(0, 1), self.nether, "BSL.zip", ("programs", 9, 0, 1)),
                         ["the capture drew the pack built for dimension 0, not -1"])
        # A log of a build before the lines named them.
        self.assertEqual(ss.binding_problems(self.reply(-1, 2), self.nether, "BSL.zip", ("programs", 8, None, None)),
                         ["the capture drew build 2 for dimension -1, not the log's latest load (none that names "
                          "them)"])

    def test_a_reply_without_them_can_not_be_tied_and_none_names_none(self):
        self.assertEqual(len(ss.binding_problems({"pack": {"kind": "iris", "name": "x"}}, self.nether, "BSL.zip",
                                                 ("programs", 8, -1, 2))), 1)
        self.assertEqual(ss.binding_problems(self.reply(None, None), self.nether, None, None), [])
        self.assertEqual(ss.binding_problems(self.reply(0, 1), self.nether, None, None),
                         [f"a pack build ran: {self.reply(0, 1)['pack']}"])

    def test_the_load_line_carries_its_dimension_and_build(self):
        log = "[1] INFO shader pack BSL.zip: 8 programs (deferred final) in 581 ms, dimension -1, build 3"
        self.assertEqual(ss.pack_events(log, "BSL.zip"), [("programs", 8, -1, 3)])


class ReadinessTests(unittest.TestCase):
    view = ss.parse_scenes(scene())["views"][0]

    @staticmethod
    def status(chunks, pending=0, dimension="minecraft:overworld", pos=(1.5, 64.0, -2.5), working=0):
        return {"dimension": dimension, "player": {"position": list(pos)}, "pending_chunks": pending,
                "screen": "playing", "chunks": chunks, "generated_chunks": chunks, "render_distance": 2,
                "meshed_sections": 0, "streaming": {"meshing": working}}

    def run_statuses(self, statuses, limit, moved=True):
        clock = FakeClock()

        def game(*words, timeout=600):
            elapsed = clock.time() - 1000.0
            return next(s for until, s in statuses if elapsed < until)
        with mock.patch.object(perf_bench, "time", clock):
            return ss.wait_loaded(game, self.view, limit, moved), clock.time() - 1000.0

    def test_an_empty_queue_right_after_the_teleport_is_not_ready(self):
        # view_chunks(2) = 10. Nothing queued and steady counts for 3 s, but only 4 chunks: not loaded yet.
        statuses = [(3.0, self.status(4)), (4.0, self.status(7, pending=3)), (float("inf"), self.status(12))]
        ready, at = self.run_statuses(statuses, 30)
        self.assertTrue(ready)
        self.assertGreaterEqual(at, 5.0)

    def test_at_the_same_place_only_steady_chunks_are_waited_for(self):
        self.assertTrue(self.run_statuses([(float("inf"), self.status(4))], 30, moved=False)[0])
        self.assertFalse(self.run_statuses([(float("inf"), self.status(4))], 30)[0])

    def test_another_dimension_or_position_never_counts(self):
        self.assertFalse(self.run_statuses([(float("inf"), self.status(12, dimension="minecraft:the_nether"))], 10)[0])
        self.assertFalse(self.run_statuses([(float("inf"), self.status(12, pos=(1.5, 64.0, 0.0)))], 10)[0])


class FakeGame:
    """A scripted Sunrise: answers the control commands capture_view sends; screenshot-sequence writes `picture`
    (or replies with the next of `refusals` first)."""

    def __init__(self, view, picture, refusals=(), pack=None, day_after=None, writes=True, clock=None, log=None,
                 loads_on_teleport=(), loads_before_move=(), loaded=True, failing=(), move_line=True,
                 loads_during_capture=(), stops_after_capture=False, stops_at_capture=False, after_refusal=None,
                 loads_on_refusal=()):
        self.view, self.picture, self.refusals, self.writes = view, picture, list(refusals), writes
        self.clock = clock or {}
        # What the game logs (pack_events' events): a teleport logs `loads_before_move` (a load finishing while the
        # move is on its way), then its move line, then `loads_on_teleport`.
        self.log = [] if log is None else log
        self.loads_on_teleport, self.loads_before_move = list(loads_on_teleport), list(loads_before_move)
        # move_line: whether the teleport's feedback shows; loads_during_capture: logged while the sequence draws;
        # stops_after_capture: the game stops answering after this view's picture.
        self.move_line, self.loads_during_capture = move_line, list(loads_during_capture)
        self.stops_after_capture, self.captured = stops_after_capture, False
        self.stops_at_capture = stops_at_capture
        # after_refusal: state fields that change once the first refusal was given (the scene changed under it).
        self.after_refusal, self.refused = after_refusal or {}, False
        self.loads_on_refusal = list(loads_on_refusal)  # logged while a refused attempt ran
        # loaded: the status shows the camera at the view (else 100 blocks off, so it never counts as loaded);
        # failing: commands that fail.
        self.loaded, self.failing = loaded, set(failing)
        self.pack = pack or {"kind": "none", "name": None}
        self.day, self.day_after, self.sent, self.sequences = view["time"] or 0, day_after, [], 0

    def __call__(self, *words, check=True, timeout=600):
        self.sent.append(words)
        if self.stops_after_capture and self.captured:
            raise RuntimeError("sunrise-ctl state: cannot connect")
        if words[0] == "command":
            if " run tp @a " in words[1]:
                # Loads before the move line are the dimension before's; after it, this view's.
                self.log += ([self.built(e, None) for e in self.loads_before_move]
                             + [("move", "Player1", tuple(self.view["pos"]))] * self.move_line
                             + [self.built(e, ss.DIMENSION_IDS[self.view["dimension"]])
                                for e in self.loads_on_teleport])
            if words[1] in self.failing:
                return {"success": False}
            if words[1] == "tick query":
                return {"success": True, "chat": ["The game is frozen"]}
            return {"success": True, "result": 1}
        if words[0] == "status":
            x, y, z = self.view["pos"]
            return ReadinessTests.status(12, pos=(x, y, z) if self.loaded else (x + 100, y, z),
                                         dimension=f"minecraft:{self.view['dimension']}")
        if words[0] == "options-get":
            return {"options": {"simulationDistance": {"value": 8}, "fov": {"value": 70}}}
        if words[0] == "state":
            state = {"dimension": f"minecraft:{self.view['dimension']}", "screen": "playing",
                     "gamemode": "spectator", "player": {"position": self.view["pos"], "yaw": self.view["yaw"],
                                                         "pitch": self.view["pitch"]},
                     "time": {"day_time": self.day}, "weather": {"raining": self.view["weather"] == "rain",
                                                                  "thundering": False}}
            if self.refused:
                state.update(self.after_refusal)
            return state
        if words[0] == "screenshot-sequence":
            self.sequences += 1
            if self.stops_at_capture:
                raise subprocess.TimeoutExpired("sunrise-ctl", 600)
            if self.refusals:
                self.refused = True
                self.log += self.loads_on_refusal
                return {"error": self.refusals.pop(0)}
            if self.writes:
                Path(words[3]).write_bytes(self.picture)
            pack = self.sequence_pack()  # taken when the sequence starts
            self.log += [self.built(e, ss.DIMENSION_IDS[self.view["dimension"]]) for e in self.loads_during_capture]
            self.captured = True
            if self.day_after is not None:
                self.day = self.day_after
            # Frame 8 of a 50 ms clock as the game sends it: 0.35 and 0.05 s, each rounded to an f32.
            return {"ok": True, "size": [4, 2], "frames": words[1], "step_ms": 50.0,
                    "frame": {"counter": words[1], "elapsed": 0.3499999940395355, "delta": 0.05000000074505806},
                    "pack": pack, **self.clock}
        raise AssertionError(words)

    def built(self, event, dimension):
        """A load as the game logs it: a ("programs", N) load gets the dimension it was built for (`dimension`, or
        for a load logged before the move, the last load's) and the next build number."""
        if event[0] != "programs" or len(event) == 4:
            return event
        loads = [e for e in self.log if e[0] == "programs"]
        if dimension is None:
            dimension = loads[-1][2] if loads else 0
        return (*event, dimension, len(loads) + 1)

    def sequence_pack(self):
        """The pack the reply names: the staged one with the latest load's dimension and build (the game's running
        build), or none."""
        loads = [e for e in self.log if e[0] == "programs"]
        if self.pack.get("kind") == "none":
            return dict(self.pack, dimension=None, build=None)
        return dict(self.pack, dimension=loads[-1][2] if loads else None, build=loads[-1][3] if loads else None)

    def command(self, line):
        return self("command", line, check=False).get("success", False)


class CaptureViewTests(unittest.TestCase):
    scenes = ss.parse_scenes(scene(settle_seconds=0, frames=8, options={"renderDistance": "2"}))
    view = scenes["views"][0]
    picture = png(4, 2, [bytes(12), bytes(12)])

    def capture(self, game, staged=None):
        clock = FakeClock()
        watch = ss.PackWatch(lambda: list(game.log), clock.time, clock.sleep)
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(perf_bench, "time", clock), \
                mock.patch.object(ss, "time", clock):
            record, before, ready = ss.capture_view(game, self.scenes, self.view, None, tmp, watch, staged,
                                                    ss.settings_expected(self.scenes), sleep=clock.sleep)
            files = sorted(p.name for p in Path(tmp).iterdir())
        return record, before, ready, files

    def test_a_good_capture_records_the_files_hash_and_the_clock(self):
        game = FakeGame(self.view, self.picture)
        record, before, ready, files = self.capture(game)
        self.assertEqual((record["problems"], before, ready, files), ([], [], True, ["a.png"]))
        self.assertEqual(record["picture"], "a.png")
        self.assertEqual(record["sha256"], hashlib.sha256(self.picture).hexdigest())
        sequence = next(w for w in game.sent if w[0] == "screenshot-sequence")
        self.assertEqual(sequence[1:3], (8, "50.0"))
        # The setup ran in the view's dimension, before the capture.
        setup = game.sent.index(("command", "execute in minecraft:overworld run setblock 1 64 1 minecraft:torch"))
        self.assertLess(setup, game.sent.index(sequence))

    def test_loading_refusals_are_taken_again_and_other_errors_are_not(self):
        loading = "screenshot-sequence needs a loaded world in play, with nothing left to load"
        game = FakeGame(self.view, self.picture, refusals=[loading, loading])
        record, *_ = self.capture(game)
        self.assertEqual((record["problems"], record["attempts"]), ([], 3))
        changed = "screenshot-sequence: the world, settings, shader pack or window size changed while it ran"
        game = FakeGame(self.view, self.picture, refusals=[changed] * 5)
        record, *_ = self.capture(game)
        self.assertEqual((record["attempts"], record["picture"]), (ss.CAPTURE_ATTEMPTS, None))
        self.assertEqual(record["problems"], [f"screenshot-sequence: {changed}"])
        game = FakeGame(self.view, self.picture, refusals=["screenshot-sequence needs SUNRISE_STILL=1"])
        record, *_ = self.capture(game)
        self.assertEqual((record["attempts"], record["sha256"]), (1, None))
        self.assertEqual(record["problems"], ["screenshot-sequence: screenshot-sequence needs SUNRISE_STILL=1"])

    def test_a_shot_taken_again_is_checked_against_the_state_it_was_taken_in(self):
        changed = "screenshot-sequence: the world, settings, shader pack or window size changed while it ran"
        # The scene changed under the first attempt: a screen opened. The second attempt's checks see it.
        record, *_ = self.capture(FakeGame(self.view, self.picture, refusals=[changed],
                                           after_refusal={"screen": "paused"}))
        self.assertEqual((record["attempts"], record["refusals"]), (2, [changed]))
        self.assertEqual(record["problems"], ["screen paused is open"])
        self.assertEqual(record["camera"]["screen"], "paused")

    def test_the_log_is_read_again_before_a_shot_taken_again(self):
        changed = "screenshot-sequence: the world, settings, shader pack or window size changed while it ran"
        # A load logged while the refused attempt ran: the second attempt's read of the log finds it, before the
        # shot, and it is a problem of this view and the one before.
        record, before, *_ = self.capture(FakeGame(self.view, self.picture, refusals=[changed],
                                                   loads_on_refusal=[("programs", 41)]))
        unasked = "1 pack load(s) came that no dimension change asked for"
        self.assertEqual(record["problems"], [unasked])
        self.assertEqual(before, [f"{unasked} after this capture; it may have run during it"])

    def test_another_pack_a_moved_clock_or_no_file_is_a_problem(self):
        record, *_ = self.capture(FakeGame(self.view, self.picture, pack={"kind": "shaders", "name": "/x/Other.zip"}),
                                  staged="BSL.zip")
        other = "{'kind': 'shaders', 'name': '/x/Other.zip', 'dimension': None, 'build': None}"
        self.assertEqual(record["problems"], [f"the capture's reply names no pack dimension and build ({other}): it "
                                              "can't be tied to a build", f"the capture drew {other}, not BSL.zip"])
        record, *_ = self.capture(FakeGame(self.view, self.picture, day_after=6001))
        self.assertEqual(record["problems"], ["the time moved during the capture: 6000 to 6001"])
        record, *_ = self.capture(FakeGame(self.view, self.picture, writes=False))
        self.assertEqual((record["problems"], record["picture"]), (["a.png was not written"], None))

    def test_a_capture_on_another_clock_is_a_problem(self):
        good = {"counter": 8, "elapsed": 0.3499999940395355, "delta": 0.05000000074505806}
        record, *_ = self.capture(FakeGame(self.view, self.picture, clock={"frame": dict(good, counter=7)}))
        self.assertEqual(record["problems"], ["the picture's frame counter is 7, not 8"])
        # 0.35 as an f64, not the f32 the game sends: another clock.
        record, *_ = self.capture(FakeGame(self.view, self.picture, clock={"frame": dict(good, elapsed=0.35)}))
        self.assertEqual(record["problems"], ["the picture's frame elapsed is 0.35, not 0.3499999940395355"])
        record, *_ = self.capture(FakeGame(self.view, self.picture, clock={"frame": dict(good, delta=0.0)}))
        self.assertEqual(record["problems"], ["the picture's frame delta is 0.0, not 0.05000000074505806"])
        record, *_ = self.capture(FakeGame(self.view, self.picture, clock={"frame": {"counter": 8}}))
        self.assertEqual(record["problems"], ["the picture's frame elapsed is None, not 0.3499999940395355",
                                              "the picture's frame delta is None, not 0.05000000074505806"])
        record, *_ = self.capture(FakeGame(self.view, self.picture, clock={"step_ms": 16.5}))
        self.assertEqual(record["problems"],
                         ["the capture drew 8 frames 16.5 ms apart, the scene asks for 8 frames 50.0 ms apart"])
        record, *_ = self.capture(FakeGame(self.view, self.picture,
                                           clock={"frames": 9, "frame": dict(good, counter=9)}))
        self.assertEqual(record["problems"],
                         ["the capture drew 9 frames 50.0 ms apart, the scene asks for 8 frames 50.0 ms apart",
                          "the picture's frame counter is 9, not 8"])


class PackEvidenceThroughCaptureTests(unittest.TestCase):
    """The pack-load evidence of a sequence of views, through run_views and capture_view with one PackWatch over the
    game's log."""
    scenes = ss.parse_scenes(scene(settle_seconds=0, frames=8, options={"renderDistance": "2"},
                                   views=[{"name": "a", "dimension": "overworld", "pos": [1.5, 64.0, -2.5]},
                                          {"name": "b", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0]},
                                          {"name": "c", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0],
                                           "time": 1000}]))
    picture = png(4, 2, [bytes(12), bytes(12)])
    pack = {"kind": "shaders", "name": "/g/shaderpacks/BSL.zip"}
    load = ("programs", 41)

    def views(self, games, scenes=None, staged="BSL.zip", sent=None, views=None):
        """Captures every view in turn, view n with the FakeGame `games[name]` gives (its keyword arguments), all
        logging to one log that starts with the world's load. Returns each view's problems; `sent` (a list) gets
        every command the games were sent, `views` (a dict) the records."""
        scenes = scenes or self.scenes
        log = [(*self.load, 0, 1)] if staged else []
        clock = FakeClock()
        watch = ss.PackWatch(lambda: list(log), clock.time, clock.sleep)
        if staged:
            watch.world_opened()
        current = {}

        def game(*words, **kwargs):
            return current["game"](*words, **kwargs)
        game.command = lambda line: current["game"].command(line)
        real = ss.capture_view

        def capture_view(g, scenes_, view, *args, **kwargs):
            current["game"] = FakeGame(view, self.picture, pack=self.pack if staged else None, log=log,
                                       **games.get(view["name"], {}))
            if sent is not None:
                current["game"].sent = sent
            return real(current["game"], scenes_, view, *args, **kwargs, sleep=clock.sleep)
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(perf_bench, "time", clock), \
                mock.patch.object(ss, "time", clock), mock.patch.object(ss, "capture_view", capture_view), \
                contextlib.redirect_stdout(io.StringIO()):
            views = {} if views is None else views
            ss.run_views(game, scenes, tmp, watch, staged, ss.settings_expected(scenes), "overworld", views)
        return {name: record["problems"] for name, record in views.items()}

    def test_each_load_where_it_belongs(self):
        self.assertEqual(self.views({"b": {"loads_on_teleport": [self.load]}}), {"a": [], "b": [], "c": []})
        self.assertEqual(self.views({}, staged=None), {"a": [], "b": [], "c": []})

    def test_a_load_logged_before_the_moves_line_never_stands_in_for_its_load(self):
        # A reload of the overworld, logged after a's capture but before the client applied the move to the Nether.
        problems = self.views({"b": {"loads_before_move": [self.load]}})
        unasked = "1 pack load(s) came that no dimension change asked for"
        self.assertEqual(problems["a"], [f"{unasked} after this capture; it may have run during it"])
        built = "the capture drew the pack built for dimension 0, not -1"
        self.assertEqual(problems["b"], ["the pack never finished loading in this dimension", unasked, built])
        self.assertEqual(problems["c"], ["the pack never finished loading in this dimension", built])

    def test_a_load_that_timed_out_is_still_awaited_in_that_dimension(self):
        # The overworld's build still runs in the Nether: no capture is tied to a Nether build.
        never = "the pack never finished loading in this dimension"
        built = "the capture drew the pack built for dimension 0, not -1"
        self.assertEqual(self.views({}), {"a": [], "b": [never, built], "c": [never, built]})

    def test_a_move_while_a_load_is_awaited_leaves_the_next_loads_unplaceable(self):
        scenes = ss.parse_scenes(scene(settle_seconds=0, frames=8, options={"renderDistance": "2"},
                                       views=[{"name": "a", "dimension": "overworld", "pos": [1.5, 64.0, -2.5]},
                                              {"name": "b", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0]},
                                              {"name": "c", "dimension": "overworld", "pos": [1.5, 64.0, -2.5]}]))
        problems = self.views({"c": {"loads_on_teleport": [self.load]}}, scenes)
        self.assertEqual(problems["b"], ["the pack never finished loading in this dimension",
                                         "the capture drew the pack built for dimension 0, not -1"])
        self.assertEqual(problems["c"], ["a load of the dimension before was still awaited at the move into this "
                                         "dimension: the loads after it can't be told apart"])

    def test_setup_runs_only_in_a_loaded_view_and_a_missing_setup_breaks_the_views_after(self):
        scenes = ss.parse_scenes(scene(settle_seconds=0, frames=8, options={"renderDistance": "2"},
                                       views=[{"name": "a", "dimension": "overworld", "pos": [1.5, 64.0, -2.5],
                                               "setup": ["setblock 1 64 1 minecraft:torch"]},
                                              {"name": "b", "dimension": "overworld", "pos": [9.5, 64.0, -2.5]}]))
        sent = []
        problems = self.views({"a": {"loaded": False}}, scenes, staged=None, sent=sent)
        setup = "execute in minecraft:overworld run setblock 1 64 1 minecraft:torch"
        self.assertNotIn(("command", setup), sent)  # never sent to the game
        self.assertIn(("command", "execute in minecraft:overworld run tp @a 9.5 64.0 -2.5 0.0 0.0"), sent)
        self.assertEqual(problems["a"], [f"setup not run (the view never loaded): {setup}",
                                         "the view never finished loading"])
        self.assertEqual(problems["b"], ["the setup of view a did not run fully: the world may differ from the other "
                                         "side's"])
        problems = self.views({"a": {"failing": [setup]}}, scenes, staged=None)
        self.assertEqual(problems["a"], [f"command failed: {setup}"])
        self.assertEqual(problems["b"], ["the setup of view a did not run fully: the world may differ from the other "
                                         "side's"])
        sent = []
        self.assertEqual(self.views({}, scenes, staged=None, sent=sent), {"a": [], "b": []})
        self.assertIn(("command", setup), sent)

    four = ss.parse_scenes(scene(settle_seconds=0, frames=8, options={"renderDistance": "2"},
                                 views=[{"name": "a", "dimension": "overworld", "pos": [1.5, 64.0, -2.5]},
                                        {"name": "b", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0]},
                                        {"name": "c", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0],
                                         "time": 1000},
                                        {"name": "d", "dimension": "the_nether", "pos": [0.0, 70.0, 3.0],
                                         "time": 2000}]))

    def test_an_old_build_logged_after_the_move_line_is_always_caught(self):
        # The overworld's build finishes in the frame the move to the Nether is applied: its line comes after the
        # move line, and the Nether's build, started in the same frame, logs a second line.
        old, new = ("programs", 9), ("programs", 8)
        unasked = "1 pack load(s) came that no dimension change asked for"
        problems = self.views({"b": {"loads_on_teleport": [old, new]}})
        self.assertEqual(problems["a"], [f"{unasked} after this capture; it may have run during it"])
        self.assertEqual(problems["b"], [unasked])
        # The Nether's line lands while b draws, or after b's picture (then c finds it).
        problems = self.views({"b": {"loads_on_teleport": [old], "loads_during_capture": [new]}})
        self.assertEqual(problems["b"], ["1 pack event(s) came during the capture"])
        self.assertEqual(problems["c"], [])
        problems = self.views({"b": {"loads_on_teleport": [old]}, "c": {"loads_before_move": [new]}})
        self.assertEqual(problems["b"], [f"{unasked} after this capture; it may have run during it"])
        self.assertEqual(problems["c"], [unasked])

    def test_a_missing_move_line_invalidates_only_its_view(self):
        missing = "the teleport's feedback never showed in the log"
        problems = self.views({"b": {"loads_on_teleport": [self.load]}, "c": {"move_line": False}}, self.four)
        self.assertEqual(problems, {"a": [], "b": [], "c": [missing], "d": []})
        # The line comes late, with d's own: the extra line invalidates d and c.
        late = "1 teleport feedback line(s) of the camera came that no teleport of this view sent"
        problems = self.views({"b": {"loads_on_teleport": [self.load]}, "c": {"move_line": False},
                               "d": {"loads_before_move": [("move", "Player1", (0.0, 70.0, 3.0))]}}, self.four)
        self.assertEqual(problems["c"], [missing, f"{late} after this capture; it may have run during it"])
        self.assertEqual(problems["d"], [late])
        # A move to another dimension without its line: that dimension's loads can't be placed.
        problems = self.views({"b": {"move_line": False, "loads_on_teleport": [self.load]}}, self.four)
        self.assertEqual(problems["b"][0], missing)
        never = "the pack never finished loading in this dimension"
        unplaced = "the move into this dimension showed no feedback line: its loads can't be placed"
        self.assertEqual((problems["c"], problems["d"]), ([never, unplaced], [never, unplaced]))

    def test_another_entitys_teleport_is_not_the_cameras(self):
        stand = ("move", "Armor Stand", (3.0, 64.0, -1.5))
        problems = self.views({"a": {"loads_before_move": [stand], "loads_on_teleport": [stand]},
                               "b": {"loads_on_teleport": [stand, self.load, stand]}})
        self.assertEqual(problems, {"a": [], "b": [], "c": []})
        # The camera's own line at a position no teleport of the view sent is one no teleport explains.
        problems = self.views({"b": {"loads_on_teleport": [self.load, ("move", "Player1", (5.0, 5.0, 5.0))]}})
        late = "1 teleport feedback line(s) of the camera came that no teleport of this view sent"
        self.assertEqual((problems["a"], problems["b"]),
                         ([f"{late} after this capture; it may have run during it"], [late]))

    def test_a_camera_line_at_another_position_never_stands_in_for_the_moves_line(self):
        # Before b's own line: the camera's line at a position b didn't send, and a load. Neither is b's move, so
        # the load can't be the Nether's.
        wrong = ("move", "Player1", (5.0, 5.0, 5.0))
        problems = self.views({"b": {"loads_before_move": [wrong, self.load]}})
        self.assertEqual(problems["b"], ["the pack never finished loading in this dimension",
                                         "1 pack load(s) came that no dimension change asked for",
                                         "1 teleport feedback line(s) of the camera came that no teleport of this "
                                         "view sent",
                                         "the capture drew the pack built for dimension 0, not -1"])

    def test_evidence_against_the_view_before_survives_a_capture_that_stops(self):
        # b's read of the log finds a load nothing asked for, then b's capture times out: a keeps that evidence.
        views = {}
        with self.assertRaises(subprocess.TimeoutExpired):
            self.views({"b": {"loads_before_move": [self.load], "loads_on_teleport": [self.load],
                              "stops_at_capture": True}}, views=views)
        self.assertEqual(views["a"]["problems"], ["1 pack load(s) came that no dimension change asked for after this "
                                                  "capture; it may have run during it"])

    def test_the_views_taken_before_the_game_stops_keep_their_records(self):
        views = {}
        with self.assertRaises(RuntimeError):
            self.views({"b": {"loads_on_teleport": [self.load], "stops_after_capture": True}}, views=views)
        self.assertEqual(list(views), ["a"])
        self.assertEqual(views["a"]["problems"], [])


class PngTests(unittest.TestCase):
    def read(self, data, size):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "p.png"
            path.write_bytes(data)
            return rp.read_png(path, size)

    def test_rgba_with_every_filter_type(self):
        # Row 0 (None) is 10,20,30,255 | 40,50,60,255; each later row's raw bytes, filtered, give these pixels.
        rows = [bytes([10, 20, 30, 255, 40, 50, 60, 255]),
                bytes([11, 22, 33, 255, 40, 50, 60, 0]),
                bytes([1, 2, 3, 0, 2, 4, 6, 0]),
                bytes([6, 12, 18, 0, 22, 32, 42, 0]),
                bytes([1, 1, 1, 0, 1, 1, 1, 0])]
        width, height, channels, data = self.read(png(2, 5, rows, colour=6, filters=[0, 1, 2, 3, 4]), [2, 5])
        self.assertEqual((width, height, channels), (2, 5, 4))
        pixels = [tuple(data[i:i + 4]) for i in range(0, len(data), 4)]
        self.assertEqual(pixels, [
            (10, 20, 30, 255), (40, 50, 60, 255),
            (11, 22, 33, 255), (51, 72, 93, 255),
            (12, 24, 36, 255), (53, 76, 99, 255),
            (12, 24, 36, 127), (54, 82, 109, 191),
            (13, 25, 37, 127), (55, 83, 110, 191)])

    def test_rgb_round_trip(self):
        rgb = bytes(range(24))
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "p.png"
            rp.write_png(path, 4, 2, rgb)
            self.assertEqual(rp.read_png(path, [4, 2]), (4, 2, 3, rgb))

    def test_refusals(self):
        good = png(1, 1, [bytes(3)])
        cases = [
            (b"GIF89a", [1, 1], "not a PNG"),
            (png(2, 1, [bytes(6)]), [4, 2], "2x1, the scene asks for 4x2"),
            (png(2, 1, [bytes(2)], colour=0), [2, 1], "colour type 0"),
            (png(1, 1, [bytes(3)], filters=[7]), [1, 1], "filter type 7"),
            (good[:-12], [1, 1], "no IEND"),
            (good[:20], [1, 1], "runs past the end"),
            (good[:30] + bytes([good[30] ^ 1]) + good[31:], [1, 1], "CRC"),
            (png(1, 1, [bytes(3)], idat=b"not zlib"), [1, 1], "invalid image data"),
            (png(1, 1, [bytes(3)], idat=zlib.compress(b"\x00" + bytes(3))[:-3]), [1, 1], "cut short"),
            (png(1, 1, [bytes(6)], idat=zlib.compress(b"\x00" + bytes(6))), [1, 1], "cut short or longer"),
        ]
        for data, size, message in cases:
            with self.subTest(message=message), self.assertRaisesRegex(rp.PictureError, message):
                self.read(data, size)


class PixelTests(unittest.TestCase):
    def test_equal_pictures_and_one_changed_pixel(self):
        a = (4, 2, 3, bytes(range(24)))
        self.assertIsNone(rp.pixel_diff(a, a))
        changed = bytearray(a[3])
        changed[3 * 6 + 1] += 3  # x 2, y 1, green
        b = (4, 2, 3, bytes(changed))
        self.assertEqual(rp.pixel_diff(a, b), {"pixels": 1, "max_delta": 3, "box": [2, 1, 2, 1]})
        changed[0] += 200  # x 0, y 0, red
        self.assertEqual(rp.pixel_diff(a, (4, 2, 3, bytes(changed))), {"pixels": 2, "max_delta": 200,
                                                                         "box": [0, 0, 2, 1]})
        _, _, diff = rp.diff_rgb(a, b)
        self.assertEqual(diff[3 * 6:3 * 6 + 3], b"\xff\x00\x00")
        self.assertEqual(diff[0:3], bytes(v // 4 for v in a[3][0:3]))

    def test_rgb_against_rgba_compares_alpha_as_opaque(self):
        rgb = (1, 1, 3, bytes([10, 20, 30]))
        self.assertIsNone(rp.pixel_diff(rgb, (1, 1, 4, bytes([10, 20, 30, 255]))))
        self.assertEqual(rp.pixel_diff(rgb, (1, 1, 4, bytes([10, 20, 30, 254]))),
                         {"pixels": 1, "max_delta": 1, "box": [0, 0, 0, 0]})


class ReportTests(unittest.TestCase):
    scenes = ss.parse_scenes(scene())
    pixels = bytes(range(24))

    def make_run(self, out, side, key, pictures, **record):
        """A run folder as run_capture leaves it: each picture written and recorded with its sha256."""
        folder = Path(out) / side / key
        folder.mkdir(parents=True)
        (folder / rp.RUN_MARK).write_text("")
        views = {}
        for view, data in pictures.items():
            path = folder / f"{view}.png"
            rp.write_png(path, 4, 2, data)
            views[view] = {"picture": path.name, "sha256": rp.sha256_file(path), "problems": []}
        full = {"side": side, "pack": key, "pack_sha256": "p", "world_id": "w", "save_sha256": "s",
                "scene_hash": rp.scene_hash(self.scenes), "views": views, "notes": [], "start_problems": [],
                "resources_sha256": "r", "renderer": dict(RENDERER)}
        full.update(record)
        (folder / "run.json").write_text(json.dumps(full))
        return folder

    def both(self, out, head=None, **record):
        self.make_run(out, "base", "none", {"a": self.pixels, "b": self.pixels})
        return self.make_run(out, "head", "none", head or {"a": self.pixels, "b": self.pixels}, **record)

    def compare(self, out, **kwargs):
        return rp.compare(out, self.scenes, jobs=1, **kwargs)

    def rows(self, report, key="none"):
        return {r["view"]: r for r in report["packs"][key]["rows"]}

    def test_equal_runs_are_same(self):
        with tempfile.TemporaryDirectory() as out:
            self.both(out)
            report = self.compare(out)
            self.assertEqual(report["status"], rp.SAME)
            self.assertEqual([r["equal"] for r in self.rows(report).values()], [True, True])

    def test_one_changed_pixel_is_a_difference_with_its_picture(self):
        with tempfile.TemporaryDirectory() as out:
            changed = bytearray(self.pixels)
            changed[5] ^= 1
            self.both(out, head={"a": self.pixels, "b": bytes(changed)})
            report = self.compare(out)
            self.assertEqual(report["status"], rp.DIFFERENT)
            b = self.rows(report)["b"]
            self.assertEqual((b["equal"], b["pixels"], b["max_delta"], b["box"]), (False, 1, 1, [1, 0, 1, 0]))
            self.assertTrue((Path(out) / "report" / b["diff"]).is_file())
            self.assertTrue(self.rows(report)["a"]["equal"])

    def test_a_view_without_a_record_is_invalid_even_with_a_file(self):
        with tempfile.TemporaryDirectory() as out:
            folder = self.both(out)
            record = json.loads((folder / "run.json").read_text())
            del record["views"]["b"]
            (folder / "run.json").write_text(json.dumps(record))
            report = self.compare(out)
            self.assertEqual(report["status"], rp.INVALID)
            b = self.rows(report)["b"]
            self.assertFalse(b["valid"])
            self.assertIn("no record of this view (the capture never finished)", b["head"]["problems"])
            self.assertIn("head: picture b.png has no record; not compared", report["packs"]["none"]["notes"])
            self.assertTrue(self.rows(report)["a"]["equal"])

    def test_a_changed_missing_or_damaged_file_is_invalid(self):
        for change, message in ((lambda p: rp.write_png(p, 4, 2, bytes(24)), "its sha256 changed"),
                                (lambda p: p.unlink(), "b.png is missing")):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as out:
                folder = self.both(out)
                change(folder / "b.png")
                report = self.compare(out)
                self.assertEqual(report["status"], rp.INVALID)
                self.assertTrue(any(message in p for p in self.rows(report)["b"]["head"]["problems"]))
        with tempfile.TemporaryDirectory() as out:
            folder = self.both(out)
            (folder / "b.png").write_bytes(b"\x89PNG\r\n\x1a\nbroken")
            record = json.loads((folder / "run.json").read_text())
            record["views"]["b"]["sha256"] = rp.sha256_file(folder / "b.png")
            (folder / "run.json").write_text(json.dumps(record))
            report = self.compare(out)
            self.assertEqual(report["status"], rp.INVALID)
            self.assertTrue(any("chunk header" in p for p in self.rows(report)["b"]["head"]["problems"]))

    def edit_head(self, out, change):
        folder = self.both(out)
        record = json.loads((folder / "run.json").read_text())
        change(record, folder)
        (folder / "run.json").write_text(json.dumps(record))
        return self.compare(out)

    def test_a_view_record_without_its_checks_or_its_own_picture_is_invalid(self):
        with tempfile.TemporaryDirectory() as out:
            report = self.edit_head(out, lambda record, _: record["views"]["a"].pop("problems"))
            self.assertEqual(report["status"], rp.INVALID)
            self.assertEqual(self.rows(report)["a"]["head"]["problems"], ["the record carries no checks of this view"])
            self.assertTrue(self.rows(report)["b"]["equal"])
        with tempfile.TemporaryDirectory() as out:
            # b's record names a's picture (with a's hash): the file is checked, but it is not b's picture.
            report = self.edit_head(out, lambda record, _: record["views"].update(b=dict(record["views"]["a"])))
            self.assertEqual(report["status"], rp.INVALID)
            self.assertEqual(self.rows(report)["b"]["head"]["problems"],
                             ["the record names no picture b.png with its hash (picture 'a.png')"])

    def test_a_malformed_record_is_invalid_not_a_crash(self):
        for change, problem in ((lambda r, _: r.update(views=None), "views is not an object of view records"),
                                (lambda r, _: r["views"].update(a=[]), "views is not an object of view records"),
                                (lambda r, _: r.pop("start_problems"), "start_problems is not a list of strings"),
                                (lambda r, _: r.update(notes="x"), "notes is not a list of strings")):
            with self.subTest(problem=problem), tempfile.TemporaryDirectory() as out:
                report = self.edit_head(out, change)
                self.assertEqual(report["status"], rp.INVALID)
                path = Path(out) / "head" / "none" / "run.json"
                self.assertEqual(self.rows(report)["a"]["head"]["problems"], [f"{path}: {problem}"])

    def test_a_picture_with_a_second_ihdr_is_invalid(self):
        with tempfile.TemporaryDirectory() as out:
            def second_header(record, folder):
                data = (folder / "a.png").read_bytes()
                header = data[8:8 + 25]  # the IHDR chunk: length, type, 13 bytes, CRC
                (folder / "a.png").write_bytes(data[:33] + header + data[33:])
                record["views"]["a"]["sha256"] = rp.sha256_file(folder / "a.png")
            report = self.edit_head(out, second_header)
            self.assertEqual(report["status"], rp.INVALID)
            path = Path(out) / "head" / "none" / "a.png"
            self.assertEqual(self.rows(report)["a"]["head"]["problems"], [f"{path}: a second IHDR"])

    def test_the_report_names_what_each_side_drew_on(self):
        with tempfile.TemporaryDirectory() as out:
            self.make_run(out, "base", "none", {"a": self.pixels, "b": self.pixels}, binary_sha256="b" * 64)
            self.make_run(out, "head", "none", {"a": self.pixels, "b": self.pixels}, binary_sha256="c" * 64,
                          env={"SUNRISE_PACK_PLAN": "on", "A": "1"})
            report = self.compare(out)
            notes = report["packs"]["none"]["notes"]
            self.assertIn("base drawn on: build bbbbbbbbbbbb, --env none; AMD Radeon RX 7900 XTX (RADV NAVI31) (AMD, "
                          "discrete), driver radv Mesa 25.2.4, backend Vulkan; resources r", notes)
            self.assertIn("head drawn on: build cccccccccccc, --env A=1, SUNRISE_PACK_PLAN=on; AMD Radeon RX 7900 XTX "
                          "(RADV NAVI31) (AMD, discrete), driver radv Mesa 25.2.4, backend Vulkan; resources r", notes)
            self.assertIn("SUNRISE_PACK_PLAN=on", (Path(out) / "report" / "report.md").read_text())

    def test_an_unreadable_picture_is_invalid_and_the_other_views_still_compare(self):
        with tempfile.TemporaryDirectory() as out:
            folder = self.both(out)
            with mock.patch.object(rp, "sha256_file", side_effect=lambda p, real=rp.sha256_file: (
                    (_ for _ in ()).throw(PermissionError(13, "Permission denied")) if Path(p).name == "a.png"
                    and Path(p).parent == folder else real(p))):
                report = self.compare(out)
            self.assertEqual(report["status"], rp.INVALID)
            self.assertEqual(self.rows(report)["a"]["head"]["problems"], ["a.png can't be read ([Errno 13] "
                                                                          "Permission denied)"])
            self.assertTrue(self.rows(report)["b"]["equal"])

    def test_the_exact_reader_takes_the_frame_identity_formats(self):
        from tools import png_exact
        # A 16-bit RGB picture (the game's HDR PNG) and an 8-bit grey one, each 2x1.
        for depth, colour, row in ((16, 2, bytes(range(12))), (8, 0, b"\x07\x09")):
            with self.subTest(depth=depth, colour=colour), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "p.png"
                header = struct.pack(">IIBBBBB", 2, 1, depth, colour, 0, 0, 0)
                path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                                 + chunk(b"IDAT", zlib.compress(b"\0" + row)) + chunk(b"IEND", b""))
                width, height, bpp, raw, kind = png_exact.decode(path)
                self.assertEqual((width, height, bpp, kind), (2, 1, len(row) // 2, (depth, colour)))
                self.assertEqual(png_exact.unfilter(width, height, bpp, raw), [bytearray(row)])

    def test_bytes_after_iend_or_after_the_compressed_stream_are_refused(self):
        rows = [bytes(12), bytes(12)]
        whole = png(4, 2, rows)
        stream = zlib.compress(b"".join(b"\0" + r for r in rows))
        for data, problem in ((whole + b"x", "1 bytes after IEND"),
                              (whole + chunk(b"tEXt", b"a\0b"), "15 bytes after IEND"),
                              (png(4, 2, rows, idat=stream + b"\0\0"),
                               "bytes after the image data's compressed stream"),
                              (png(4, 2, rows, idat=stream + zlib.compress(b"more")),
                               "bytes after the image data's compressed stream")):
            with self.subTest(problem=problem), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "p.png"
                path.write_bytes(data)
                with self.assertRaises(rp.PictureError) as caught:
                    rp.check_png(path, [4, 2])
                self.assertEqual(str(caught.exception), f"{path}: {problem}")

    def test_malformed_identity_picture_or_pack_fields_are_invalid_with_exit_two(self):
        cases = ((lambda r, _: r.update(world_id=[]), "a", "records no valid world_id"),
                 (lambda r, _: r["views"]["a"].update(picture=[]), "a", "names no picture a.png"),
                 (lambda r, _: r.update(pack=5), "a", "pack is not a name"),
                 (lambda r, _: r.update(renderer={"gpu": []}), "a", "records no valid renderer"))
        for change, view, problem in cases:
            with self.subTest(problem=problem), tempfile.TemporaryDirectory() as out:
                scene_file = Path(out) / "scenes.json"
                scene_file.write_text(json.dumps(scene()))
                self.edit_head(out, change)
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    status = ss.main(["compare", "--scenes", str(scene_file), "--out", out, "--jobs", "1"])
                report = json.loads((Path(out) / "report" / "report.json").read_text())
                row = {r["view"]: r for r in report["packs"]["none"]["rows"]}[view]
                self.assertEqual(status, rp.INVALID)
                self.assertTrue(any(problem in p for p in row["problems"] + row["head"]["problems"]), row)
                self.assertTrue((Path(out) / "report" / "index.html").is_file())

    def test_a_lone_surrogate_in_a_record_is_invalid_with_exit_two(self):
        with tempfile.TemporaryDirectory() as out:
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            folder = self.both(out)
            text = (folder / "run.json").read_text().replace('"gpu": "AMD', '"gpu": "\\ud800AMD', 1)
            (folder / "run.json").write_text(text)
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                status = ss.main(["compare", "--scenes", str(scene_file), "--out", out, "--jobs", "1"])
            self.assertEqual(status, rp.INVALID)
            report = json.loads((Path(out) / "report" / "report.json").read_text())
            self.assertEqual(report["packs"]["none"]["rows"][0]["head"]["problems"],
                             [f"{folder / 'run.json'}: a string in it is not text (a lone surrogate)"])

    def test_an_explicit_pack_list_is_the_whole_scope(self):
        with tempfile.TemporaryDirectory() as out:
            self.both(out)
            changed = bytearray(self.pixels)
            changed[0] ^= 1
            self.make_run(out, "base", "bsl", {"a": self.pixels, "b": self.pixels})
            self.make_run(out, "head", "bsl", {"a": bytes(changed), "b": self.pixels})
            self.make_run(out, "base", "solas", {"a": self.pixels, "b": self.pixels})  # one side only
            report = self.compare(out, packs=["none"])
            self.assertEqual((list(report["packs"]), report["status"]), (["none"], rp.SAME))
            report = self.compare(out)  # compare on its own: every run folder
            self.assertEqual((sorted(report["packs"]), report["status"]), (["bsl", "none", "solas"], rp.INVALID))

    def test_a_recorded_problem_or_start_problem_is_invalid(self):
        with tempfile.TemporaryDirectory() as out:
            folder = self.both(out)
            record = json.loads((folder / "run.json").read_text())
            record["views"]["a"]["problems"] = ["the view never finished loading"]
            (folder / "run.json").write_text(json.dumps(record))
            report = self.compare(out)
            self.assertEqual(self.rows(report)["a"]["head"]["problems"], ["the view never finished loading"])
            self.assertFalse(self.rows(report)["a"]["valid"])
            self.assertTrue(self.rows(report)["b"]["valid"])
            record["start_problems"] = ["tick freeze failed"]
            (folder / "run.json").write_text(json.dumps(record))
            report = self.compare(out)
            self.assertFalse(self.rows(report)["b"]["valid"])

    def test_pairs_of_other_worlds_scenes_or_packs_are_invalid(self):
        for change, message in (({"world_id": "w2"}, "different worlds"), ({"pack_sha256": "q"}, "different pack"),
                                ({"scene_hash": "s"}, "different scene"),
                                ({"world_id": None}, "records no valid world_id"),
                                ({"save_sha256": "t"}, "different saves"),
                                ({"resources_sha256": "q"}, "different prepared resources"),
                                ({"renderer": dict(RENDERER, backend="Gl")}, "different renderers"),
                                ({"renderer": dict(RENDERER, driver="radv 25.3")}, "different renderers"),
                                ({"renderer": dict(RENDERER, gpu="llvmpipe")}, "different renderers"),
                                ({"renderer": None}, "records no valid renderer"),
                                ({"resources_sha256": None}, "records no valid resources_sha256")):
            with self.subTest(message=message), tempfile.TemporaryDirectory() as out:
                self.both(out, **change)
                report = self.compare(out)
                self.assertEqual(report["status"], rp.INVALID)
                self.assertTrue(any(message in p for p in self.rows(report)["a"]["problems"]))
        with tempfile.TemporaryDirectory() as out:
            self.make_run(out, "base", "none", {"a": self.pixels, "b": self.pixels}, scene_hash="old")
            self.make_run(out, "head", "none", {"a": self.pixels, "b": self.pixels}, scene_hash="old")
            report = self.compare(out)
            self.assertIn("base was taken for another scene definition than this scene file",
                          self.rows(report)["a"]["problems"])

    def test_a_pack_on_one_side_or_none_at_all_is_invalid(self):
        with tempfile.TemporaryDirectory() as out:
            self.make_run(out, "base", "none", {"a": self.pixels, "b": self.pixels})
            report = self.compare(out, packs=["none", "bsl"])
            self.assertEqual(report["status"], rp.INVALID)
            self.assertEqual(self.rows(report)["a"]["head"]["problems"], ["no run of this pack"])
            self.assertEqual(self.rows(report, "bsl")["a"]["base"]["problems"], ["no run of this pack"])
        with tempfile.TemporaryDirectory() as out:
            self.assertEqual(self.compare(out)["status"], rp.INVALID)

    def test_the_report_folder_is_replaced_only_when_this_tool_made_it(self):
        with tempfile.TemporaryDirectory() as out:
            changed = bytearray(self.pixels)
            changed[0] ^= 1
            self.both(out, head={"a": bytes(changed), "b": self.pixels})
            self.compare(out)
            diff = Path(out) / "report" / "diff" / "none" / "a.png"
            self.assertTrue(diff.exists())
            rp.write_png(Path(out) / "head" / "none" / "a.png", 4, 2, self.pixels)
            folder = Path(out) / "head" / "none"
            record = json.loads((folder / "run.json").read_text())
            record["views"]["a"]["sha256"] = rp.sha256_file(folder / "a.png")
            (folder / "run.json").write_text(json.dumps(record))
            self.assertEqual(self.compare(out)["status"], rp.SAME)
            self.assertFalse(diff.exists())  # an old difference picture never outlives the comparison
            (Path(out) / "report" / rp.REPORT_MARK).unlink()
            with self.assertRaises(SystemExit):
                self.compare(out)

    def test_cli_compare_exit_status(self):
        with tempfile.TemporaryDirectory() as out:
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            self.both(out)
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(ss.main(["compare", "--scenes", str(scene_file), "--out", out, "--jobs", "1"]),
                                 rp.SAME)
            os.unlink(Path(out) / "head" / "none" / "run.json")
            with contextlib.redirect_stdout(io.StringIO()) as printed:
                self.assertEqual(ss.main(["compare", "--scenes", str(scene_file), "--out", out, "--jobs", "1"]),
                                 rp.INVALID)
            self.assertIn("a: invalid: head: the run has no run.json", printed.getvalue())


class CliTests(unittest.TestCase):
    def test_check_prints_each_views_commands_and_refuses_a_bad_file(self):
        with tempfile.TemporaryDirectory() as out:
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                self.assertEqual(ss.main(["check", "--scenes", str(scene_file)]), 0)
            self.assertEqual(printed.getvalue().splitlines(), [
                "a", "  execute in minecraft:overworld run tp @a 1.5 64.0 -2.5 90.0 10.0", "  time set 6000",
                "  weather rain", "  execute in minecraft:overworld run setblock 1 64 1 minecraft:torch",
                "b", "  execute in minecraft:the_nether run tp @a 0.0 70.0 3.0 0.0 0.0"])
            scene_file.write_text(json.dumps(scene(format=2)))
            with contextlib.redirect_stderr(io.StringIO()) as printed:
                self.assertEqual(ss.main(["check", "--scenes", str(scene_file)]), rp.SETUP_FAILED)
            self.assertIn("format: 2 is not 1", printed.getvalue())

    def test_the_documented_relative_paths_become_absolute(self):
        with tempfile.TemporaryDirectory() as tmp:
            args = ss.parser().parse_args(["run", "--out", "OUT", "--pack", "PACKS/BSL_v10.1.8.zip", "--pack", "none",
                                           "--base-bin-dir", "b", "--head-bin-dir", "h", "--resources", "res",
                                           "--head-env", "SUNRISE_PACK_PLAN=off"])
            ss.absolute_paths(args, tmp)
            root = Path(tmp).resolve()
            self.assertEqual(Path(args.out), root / "OUT")
            self.assertEqual(args.pack, [str(root / "PACKS/BSL_v10.1.8.zip"), "none"])
            self.assertEqual((Path(args.base_bin_dir), Path(args.head_bin_dir), Path(args.resources)),
                             (root / "b", root / "h", root / "res"))
            self.assertEqual(ss.env_pairs(args.head_env), {"SUNRISE_PACK_PLAN": "off"})
            self.assertTrue(Path(args.scenes).is_absolute())

    def test_env_values(self):
        self.assertEqual(ss.env_pairs(["A=1", "B_2=x=y", "C="]), {"A": "1", "B_2": "x=y", "C": ""})
        for bad in ("A", "=1", "1A=2", "A-B=1", "XDG_DATA_HOME=/home/me/.local/share", "SUNRISE_HOME=/x",
                    "SUNRISE_STILL=0", "PERF_BENCH_TRACE=/tmp/t.jsonl", "SUNRISE_SHADER_PACK=x.zip",
                    "WAYLAND_DISPLAY=wayland-1", "SUNRISE_LAUNCHER_HOME=/x"):
            with self.subTest(bad=bad), self.assertRaises(SystemExit):
                ss.env_pairs([bad])

    def test_the_game_environment(self):
        inherited = {"SUNRISE_SHADER_PACK": "x.zip", "WAYLAND_DISPLAY": "wayland-1", "PERF_BENCH_TRACE": "/t.jsonl",
                     "XDG_DATA_HOME": "/home/me/.local/share", "SUNRISE_HOME": "/home/me/.sunrise"}
        with tempfile.TemporaryDirectory() as tmp, mock.patch.dict(os.environ, inherited):
            # Even an extra value past env_pairs' refusal can't replace a scratch folder or the frozen scene.
            env = ss.game_environment(Path(tmp), {"SUNRISE_PACK_PLAN": "off", "XDG_STATE_HOME": "/home/me/state",
                                                  "SUNRISE_STILL": "0"})
            self.assertEqual((env["SUNRISE_STILL"], env["SUNRISE_PACK_PLAN"]), ("1", "off"))
            for key in ("SUNRISE_SHADER_PACK", "WAYLAND_DISPLAY", "PERF_BENCH_TRACE"):
                self.assertNotIn(key, env)
            for key in ("SUNRISE_HOME", "SUNRISE_LAUNCHER_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                        "XDG_CACHE_HOME", "XDG_STATE_HOME"):
                self.assertTrue(Path(env[key]).is_relative_to(Path(tmp)), key)

    def test_readiness_writes_no_inherited_trace(self):
        view = ss.parse_scenes(scene())["views"][0]
        clock = FakeClock()
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(perf_bench, "time", clock), \
                mock.patch.object(perf_bench, "TRACE", str(Path(tmp) / "trace.jsonl")):
            ready = ss.wait_loaded(lambda *words, timeout=600: ReadinessTests.status(12), view, 30)
            self.assertTrue(ready)
            self.assertEqual(list(Path(tmp).iterdir()), [])

    def test_run_folders_are_only_replaced_when_this_tool_made_them(self):
        with tempfile.TemporaryDirectory() as out:
            folder = ss.fresh_folder(out, Path(out) / "base" / "none", False)
            (folder / "a.png").write_bytes(b"x")
            with self.assertRaises(SystemExit):
                ss.fresh_folder(out, folder, False)
            again = ss.fresh_folder(out, folder, True)
            self.assertFalse((again / "a.png").exists())
            (again / rp.RUN_MARK).unlink()
            with self.assertRaises(SystemExit):
                ss.fresh_folder(out, folder, True)

    @staticmethod
    def build(tmp):
        """A build folder with stand-ins for both programs (only their files are hashed here)."""
        bins = Path(tmp) / "bin"
        bins.mkdir()
        for name in ("sunrise-client", "sunrise-ctl"):
            (bins / name).write_bytes(name.encode())
        return bins

    @staticmethod
    def save(folder, level=b"level"):
        (folder / "region").mkdir(parents=True)
        (folder / "level.dat").write_bytes(level)
        (folder / "region" / "r.0.0.mca").write_bytes(b"chunks")
        (folder / "session.lock").write_bytes(b"lock")  # never published or hashed
        return folder

    def test_a_published_world_is_staged_only_while_it_is_the_save_it_recorded(self):
        scenes = ss.parse_scenes(scene())
        with tempfile.TemporaryDirectory() as out, contextlib.redirect_stdout(io.StringIO()):
            ss.publish_world(out, self.save(Path(out) / "made"), scenes, self.build(out))
            generation = ss.world_generation(out)
            identity = ss.copy_world(out, Path(out) / "g1", scenes)
            self.assertEqual(identity, {"world_id": generation["world_id"], "save_sha256": generation["save_sha256"],
                                        "scene_hash": rp.scene_hash(scenes)})
            self.assertFalse((Path(out) / "g1" / "saves" / ss.WORLD / "session.lock").exists())
            (generation["save"] / "region" / "r.0.0.mca").write_bytes(b"edited")
            with self.assertRaises(SystemExit) as caught:
                ss.copy_world(out, Path(out) / "g2", scenes)
            self.assertIn("is not the save", str(caught.exception))
            other = ss.parse_scenes(scene(seed=1))
            with self.assertRaises(SystemExit) as caught:
                ss.copy_world(out, Path(out) / "g3", other)
            self.assertIn("another scene definition", str(caught.exception))

    def test_a_failed_generation_keeps_the_published_world(self):
        scenes = ss.parse_scenes(scene())

        class NoGame:
            def __init__(self, *args):
                self.proc = None

            def __enter__(self):
                raise RuntimeError("Sunrise did not open its control socket")

            def __exit__(self, *_):
                return False
        with tempfile.TemporaryDirectory() as out, contextlib.redirect_stdout(io.StringIO()):
            bins = self.build(out)
            ss.publish_world(out, self.save(Path(out) / "made"), scenes, bins)
            before = (Path(out) / "world" / "current.json").read_text()
            resources = Path(out) / "res"
            resources.mkdir()
            (resources / "sunrise-resources.json").write_text(json.dumps({"data_version": 5023}))
            args = argparse.Namespace(out=out, replace=True, resources=str(resources), display="current")
            with mock.patch.object(ss, "Game", NoGame), self.assertRaises(SystemExit) as caught:
                ss.run_world(args, scenes, bins)
            self.assertIn("world not published", str(caught.exception))
            self.assertEqual((Path(out) / "world" / "current.json").read_text(), before)
            self.assertEqual(ss.copy_world(out, Path(out) / "g", scenes)["world_id"], json.loads(before)["world_id"])

    def test_world_replace_recovers_from_a_pointer_that_cant_be_read(self):
        scenes = ss.parse_scenes(scene())
        with tempfile.TemporaryDirectory() as out, contextlib.redirect_stdout(io.StringIO()):
            bins = self.build(out)
            ss.publish_world(out, self.save(Path(out) / "made"), scenes, bins)
            (Path(out) / "world" / "current.json").write_text('{"world_')
            resources = Path(out) / "res"
            resources.mkdir()
            (resources / "sunrise-resources.json").write_text(json.dumps({"data_version": 5023}))
            args = argparse.Namespace(out=out, replace=False, resources=str(resources), display="current")

            class SavedGame:
                """A game that saves the world and quits with status 0 at the first view."""
                def __init__(self, args_, scenes_, folder, *rest):
                    self.folder, self.proc = Path(folder), mock.Mock(returncode=0)

                def exit_status(self):
                    return 0

                def __enter__(self):
                    CliTests.save(self.folder / "game" / "saves" / ss.WORLD)
                    view = scenes["views"][0]
                    return FakeGame(view, b"", loaded=True)

                def __exit__(self, *_):
                    return False
            with mock.patch.object(ss, "Game", SavedGame), self.assertRaises(SystemExit) as caught:
                ss.run_world(args, scenes, bins)
            self.assertIn("can't be read", str(caught.exception))
            args.replace = True
            with mock.patch.object(ss, "Game", SavedGame), mock.patch.object(ss, "wait_loaded", lambda *a, **k: True):
                ss.run_world(args, scenes, bins)
            self.assertTrue((ss.world_generation(out)["save"] / "level.dat").exists())

    def test_a_world_of_the_earlier_layout_is_refused_not_taken_as_absent(self):
        scenes = ss.parse_scenes(scene())
        with tempfile.TemporaryDirectory() as out:
            world = Path(out) / "world"
            self.save(world / ss.WORLD)
            (world / rp.RUN_MARK).write_text("")
            (world / "generation.json").write_text(json.dumps({"world_id": "w", "scene_hash": rp.scene_hash(scenes)}))
            with self.assertRaises(SystemExit) as caught:
                ss.copy_world(out, Path(out) / "g", scenes)
            self.assertIn("earlier version of this tool", str(caught.exception))
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            bins = self.build(out)
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as printed:
                status = ss.main(["run", "--scenes", str(scene_file), "--out", out, "--base-bin-dir", str(bins),
                                  "--head-bin-dir", str(bins), "--resources", out])
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("earlier version of this tool", printed.getvalue())

    def test_a_failed_publication_leaves_the_previous_world_published(self):
        scenes = ss.parse_scenes(scene())
        with tempfile.TemporaryDirectory() as out, contextlib.redirect_stdout(io.StringIO()):
            bins = self.build(out)
            ss.publish_world(out, self.save(Path(out) / "made"), scenes, bins)
            first = ss.world_generation(out)
            with mock.patch.object(ss.os, "replace", side_effect=OSError("disk full")), \
                    self.assertRaises(OSError):
                ss.publish_world(out, self.save(Path(out) / "made2", b"other"), scenes, bins)
            self.assertEqual(ss.world_generation(out)["world_id"], first["world_id"])
            self.assertEqual(ss.copy_world(out, Path(out) / "g1", scenes)["save_sha256"], first["save_sha256"])
            ss.publish_world(out, self.save(Path(out) / "made3", b"third"), scenes, bins)
            third = ss.world_generation(out)
            self.assertNotEqual(third["world_id"], first["world_id"])
            # The generation before stays whole, for a capture that was copying it.
            self.assertEqual(ss.staged_digest(first["save"]), first["save_sha256"])

    def test_the_options_version_comes_from_the_prepared_resources_alone(self):
        scenes = ss.parse_scenes(scene(options={"renderDistance": "8"}))
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch("tools.lab.version_info", side_effect=AssertionError("the client jar was opened")):
            resources = Path(tmp) / "res"
            resources.mkdir()
            (resources / "sunrise-resources.json").write_text(json.dumps({"data_version": 5023, "minecraft": "26.3"}))
            ss.prepare_game_dir(scenes, Path(tmp) / "game", resources)
            self.assertEqual((Path(tmp) / "game" / "options.txt").read_text(),
                             "version:5023\nrenderDistance:8\nchatVisibility:0\nlang:en_us\n")
            (resources / "sunrise-resources.json").write_text(json.dumps({"minecraft": "26.3"}))
            with self.assertRaises(SystemExit):
                ss.prepare_game_dir(scenes, Path(tmp) / "game2", resources)


class ExitStatusTests(unittest.TestCase):
    def run_main(self, argv):
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as printed:
            return ss.main(argv), printed.getvalue()

    def test_setup_and_usage_failures_are_not_differences(self):
        with tempfile.TemporaryDirectory() as out:
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            status, printed = self.run_main(["compare", "--scenes", str(scene_file)])  # no --out
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("--out", printed)
            status, printed = self.run_main(["run", "--scenes", str(scene_file), "--out", out, "--base-bin-dir", "b",
                                             "--head-bin-dir", "h", "--pack", str(Path(out) / "Missing.zip")])
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("Missing.zip not found", printed)
            status, printed = self.run_main(["capture", "--scenes", str(scene_file), "--out", out, "--side", "base",
                                             "--bin-dir", "b", "--resources", out])
            self.assertEqual((status, printed.strip()), (rp.SETUP_FAILED, "no --pack given"))
            (Path(out) / "report").mkdir()  # a folder this tool didn't make
            status, printed = self.run_main(["compare", "--scenes", str(scene_file), "--out", out])
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("was not made by this tool", printed)

    def test_filesystem_and_metadata_failures_are_setup_failures(self):
        with tempfile.TemporaryDirectory() as tmp:
            scene_file = Path(tmp) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            a_file = Path(tmp) / "a-file"
            a_file.write_text("x")
            status, printed = self.run_main(["compare", "--scenes", str(scene_file), "--out", str(a_file)])
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("not a folder this tool can write in", printed)
            out = Path(tmp) / "out"
            resources = Path(tmp) / "res"
            resources.mkdir()
            (resources / "sunrise-resources.json").write_text(json.dumps({"data_version": 5023}))
            pack = Path(tmp) / "BSL.zip"
            pack.write_bytes(b"zip")
            capture = ["capture", "--scenes", str(scene_file), "--out", str(out), "--side", "base", "--bin-dir",
                       str(CliTests.build(tmp)), "--resources", str(resources), "--pack", str(pack)]
            (out / "world").mkdir(parents=True)
            (out / "world" / "current.json").write_text('{"world_id": "0123')  # cut short
            status, printed = self.run_main(capture)
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("the published world can't be read", printed)
            (out / "world" / "current.json").write_text(json.dumps({"world_id": "0" * 32}))  # no such generation
            status, printed = self.run_main(capture + ["--replace"])
            self.assertEqual(status, rp.SETUP_FAILED)
            self.assertIn("the published world can't be read", printed)

    def test_a_valid_difference_is_exit_one(self):
        with tempfile.TemporaryDirectory() as out:
            scene_file = Path(out) / "scenes.json"
            scene_file.write_text(json.dumps(scene()))
            maker = ReportTests()
            changed = bytearray(maker.pixels)
            changed[0] ^= 1
            maker.both(out, head={"a": bytes(changed), "b": maker.pixels})
            self.assertEqual(self.run_main(["compare", "--scenes", str(scene_file), "--out", out, "--jobs", "1"])[0],
                             rp.DIFFERENT)


class GameCleanupTests(unittest.TestCase):
    scenes = ss.parse_scenes(scene())

    def game(self, tmp):
        args = argparse.Namespace(resources=tmp, display="headless")
        return ss.Game(args, self.scenes, Path(tmp) / "run", CliTests.build(tmp), {}, [])

    def test_a_start_that_fails_removes_its_socket_folder(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = self.game(tmp)
            self.assertTrue(game.sock_dir.is_dir())
            with mock.patch.object(ss, "start_game", side_effect=SystemExit("--display headless needs gamescope")), \
                    self.assertRaises(SystemExit):
                game.__enter__()
            self.assertFalse(game.sock_dir.exists())

    def test_a_reply_that_is_not_json_is_an_error_reply(self):
        def ctl(stdout):
            return mock.Mock(return_value=mock.Mock(communicate=mock.Mock(return_value=(stdout, ""))))
        with mock.patch.object(ss.subprocess, "Popen", ctl('{"ok": tru\n')):
            reply = ss.Sunrise("ctl", "sock", {})("quit", check=False)
        self.assertTrue(reply["error"].startswith("a reply that is not JSON"))
        with mock.patch.object(ss.subprocess, "Popen", ctl('{"a": 1}\n[1]\n')):
            self.assertEqual(ss.Sunrise("ctl", "sock", {})("quit", check=False), {"a": 1})

    def test_the_game_is_stopped_whatever_its_quit_does(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = self.game(tmp)
            game.proc = mock.Mock(pid=1, poll=mock.Mock(return_value=None))
            stopped = []
            game.ctl = mock.Mock(side_effect=ValueError("a quit that broke"))
            with mock.patch.object(ss, "stop_game", side_effect=lambda proc, *_: stopped.append(proc)), \
                    self.assertRaises(ValueError):
                game.__exit__(None, None, None)
            self.assertEqual(stopped, [game.proc])
            self.assertFalse(game.sock_dir.exists())


class ProcessTests(unittest.TestCase):
    def test_each_process_is_named_with_what_it_was_doing(self):
        self.assertEqual(ss.describe_processes({"gamescope": {"pid": 10, "status": None},
                                                "sunrise-client": {"pid": 11, "state": "gone"}}),
                         "gamescope (pid 10): running; sunrise-client (pid 11): gone")
        self.assertEqual(ss.describe_processes({"gamescope": {"pid": 10, "status": 0},
                                                "sunrise-client": {"pid": None}}),
                         "gamescope (pid 10): exited, status 0; sunrise-client: pid unknown")
        self.assertEqual(ss.describe_processes({"sunrise-client": {"pid": 12, "status": -9}}),
                         "sunrise-client (pid 12): exited, status -9")

    def test_the_game_is_found_under_its_wrapper_and_its_state_read(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp) / "proc"
            client = Path(tmp) / "bin" / "sunrise-client"
            client.parent.mkdir()
            client.write_bytes(b"")
            other = Path(tmp) / "bin" / "gamescope"
            other.write_bytes(b"")
            for pid, exe, parent, state in ((10, other, 1, "S"), (11, other, 10, "S"), (12, client, 10, "S"),
                                            (13, client, 10, "Z")):
                (proc / str(pid)).mkdir(parents=True)
                (proc / str(pid) / "exe").symlink_to(exe)
                # proc(5)'s stat line: pid, (name), state, ppid, pgrp, then 16 more fields to starttime.
                (proc / str(pid) / "stat").write_text(
                    f"{pid} (name with ) in it) {state} {parent} 10 " + " ".join(["0"] * 16) + " 500")
            self.assertEqual(ss.find_descendant(10, client, proc), 12)
            self.assertIsNone(ss.find_descendant(11, client, proc))
            self.assertEqual([ss.pid_state(pid, proc) for pid in (12, 13, 99)], ["running", "gone", "gone"])

if __name__ == "__main__":
    unittest.main()
