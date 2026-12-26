"""The phone installs what the desktop's mod host installs before the engine starts.

On the desktop, sunrise-mod-host's `main_with` (crates/sunrise-mod-host/src/loading.rs) installs the engine's
seal, the mods' instrumentation, the engine platform socket and the render points before `entry::start`. Android
starts the engine from sunrise-android instead (android_lib.rs `install_platform`, run by `android::main` right
before its `start`). Sync 7 shipped an APK without them: it stopped at start, "engine platform socket is not
installed". A sync that adds an install to `main_with` fails here until the phone does it too.

The phone's `start` (android_lib.rs) loads the code as `main_with` does, through the host's `load_code` and
`code_runtime`: on 64-bit Android Wasmtime compiles wasm mods to the phone's code, on 32-bit it runs them on
Pulley, its interpreter.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOST = ROOT / "crates/sunrise-mod-host/src/loading.rs"
ANDROID_LIB = ROOT / "crates/sunrise-client/src/android_lib.rs"
ANDROID = ROOT / "crates/sunrise-client/src/android.rs"
ANDROID_START = ROOT / "crates/sunrise-client/src/android_start.rs"
HOST_STARLING = ROOT / "crates/sunrise-mod-host/src/loading/starling.rs"
# What the host installs that `install_platform` leaves out: the wasm runtime, which the phone's `start` loads
# through `load_code`, the installed native libraries' runtime (the phone's mods are compiled into the game), and
# the built-in mods' selection, which the phone's `start` does through the host's `select_builtins` (below).
DESKTOP_ONLY = {"sunrise_mod_wasm", "Runtime::load", "install_required_builtins"}
# Matched by the pattern but not an install: the launch's side, read for the built-ins.
NOT_INSTALLS = {"installation_side"}


def function(text: str, name: str) -> str:
    """The body of the first `fn name`, braces included."""
    start = text.index("{", text.index(f"fn {name}("))
    depth, i = 0, start
    while True:
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return text[start : i + 1]
        i += 1


def installs(body: str) -> list[str]:
    """Each `install_*`, `initialize()` or `install()` call, by its last two path segments."""
    calls = re.findall(r"((?:\w+::)*(?:install\w*|initialize))\s*\(", body)
    # The phone calls the host's own `install_platform` by its path; the host calls it bare.
    return [
        "::".join(call.split("::")[-2:]).removeprefix("sunrise_mod_host::")
        for call in calls
        if not any(skip in call for skip in DESKTOP_ONLY)
        and call.split("::")[-1] not in {"install_parts", *NOT_INSTALLS}
    ]


class AndroidPlatformInstall(unittest.TestCase):
    def test_android_installs_what_the_mod_host_installs_in_its_order(self):
        host = installs(function(HOST.read_text(encoding="utf-8"), "main_with").split("entry::start")[0])
        phone = installs(function(ANDROID_LIB.read_text(encoding="utf-8"), "install_platform"))
        self.assertTrue(host, "main_with installs nothing before entry::start: read loading.rs again")
        self.assertEqual(phone, host)

    def test_android_main_runs_the_installs_before_the_engine_starts(self):
        # sunrise-client-lib's main runs the platform's installs, then the start android_start.rs gives it.
        main = function(ANDROID.read_text(encoding="utf-8"), "main")
        self.assertIn("(hooks.platform)()", main)
        self.assertLess(main.index("(hooks.platform)()"), main.index("(hooks.start)()"))
        self.assertIn("start(crate::entry::prepare())", function(ANDROID_START.read_text(encoding="utf-8"), "main"))
        self.assertIn("android::main(app, install_platform, start)", ANDROID_LIB.read_text(encoding="utf-8"))

    def test_android_selects_the_built_in_mods_as_the_mod_host_does(self):
        # main_with marks the required built-ins (install_required_builtins) before the engine starts; the
        # phone's start does it in the host's select_builtins, before entry::start.
        self.assertIn("install_required_builtins(", function(HOST.read_text(encoding="utf-8"), "main_with"))
        self.assertIn("install_required_builtins(", function(HOST_STARLING.read_text(encoding="utf-8"), "select_builtins"))
        lib = ANDROID_LIB.read_text(encoding="utf-8")
        self.assertIn("sunrise_mod_host::select_builtins(", function(lib, "native_libraries"))
        start = function(lib, "start")
        self.assertLess(start.index("native_libraries("), start.index("entry::start("))

    def test_android_starts_with_the_code_the_mod_host_loads(self):
        lib = ANDROID_LIB.read_text(encoding="utf-8")
        start = function(lib, "start")
        self.assertIn("entry::start(", start)
        self.assertIn("sunrise_mod_host::load_code(", start)
        main_with = function(HOST.read_text(encoding="utf-8"), "main_with")
        self.assertIn("load_code(", main_with)


if __name__ == "__main__":
    unittest.main()
