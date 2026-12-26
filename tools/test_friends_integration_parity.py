#!/usr/bin/env python3
"""Real clients over LAN, direct invitations and a local relay, with a server-thread host.

A Sunrise Extra with no vanilla oracle: named_only in parity_hosts.json, so it runs only when named.
"""
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_friends
from tools.integration_env import suite_lock


if __name__ == '__main__':
    # The official executable: joining a friend is Play with Friends' hook, which sunrise-client's
    # own executable doesn't register (docs/layers.md, "How a Sunrise crate plugs in").
    subprocess.run(['cargo', 'build', '--locked', '--profile', 'fast', '-p', 'sunrise-official', '-p', 'sunrise-client-lib',
                    '-p', 'sunrise-relay', '--bin', 'sunrise-official', '--bin', 'sunrise-ctl',
                    '--bin', 'sunrise-relay', *lab.extras_game()], cwd=lab.ROOT, check=True)
    bins = lab.extras_target() / 'fast'
    sys.argv = [sys.argv[0], '--client', str(bins / 'sunrise-official'),
                '--relay', str(bins / 'sunrise-relay'), '--baseline',
                *(['--offscreen'] if sys.platform == 'darwin' else [])]
    with suite_lock():
        # The wrapper only selects binaries; test_friends isolates each game
        # through integration_env and lab.game_env.
        test_friends.main()
