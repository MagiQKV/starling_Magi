#!/usr/bin/env python3
"""tools/shader_scenes.py's launch supervisor (Linux): runs one game's command and stops every process it starts.

    shader_scenes_supervise.py STATUS TERM_WAIT KILL_WAIT -- COMMAND...

It makes itself a child subreaper (prctl PR_SET_CHILD_SUBREAPER), so a process of the launch whose parent exits, one
that detached with setsid and a double fork included, is reparented to it and stays in its tree. It starts COMMAND,
reaps every child, and appends JSON lines to STATUS: {"wrapper_pid"} once COMMAND started, {"wrapper_status"} (its
exit code, negative for a signal) once it exited, {"left"} (the pids still alive, null when a child is left that
/proc did not list) when it ends, {"error"} when it could not start COMMAND. It exits by itself once COMMAND exited
and nothing of the launch is left. On SIGTERM it stops the launch: SIGTERM to every process in its tree, a wait of
up to TERM_WAIT seconds, SIGKILL to every one left, a wait of up to KILL_WAIT seconds, then it exits. The launch is
over only once it has no child left (waitpid's ECHILD), never on a /proc scan alone. Each process is signalled
through a pidfd opened while it is in the tree and checked against its start time, so a pid reused by an unrelated
process is never signalled; a system without working pidfds is refused (exit 125) before COMMAND starts. A status
line that can't be written is reported on stderr and the supervision goes on. Standard library only;
tools/shader_scenes.py imports its /proc readers.
"""
import ctypes
import json
import os
from pathlib import Path
import signal
import sys
import time

PROC = Path("/proc")
# linux/prctl.h.
PR_SET_CHILD_SUBREAPER = 36
# How often the supervisor looks again while it waits (reaping, and finding what is left).
POLL = 0.05


def stat_fields(pid, proc=None):
    """(state, parent pid, process group, start time) of a live process, from /proc/<pid>/stat read as bytes (a
    process's name may be any bytes); None when there is none, or only a zombie."""
    proc = PROC if proc is None else proc
    try:
        data = (proc / str(pid) / "stat").read_bytes()
    except OSError:
        return None
    # After "pid (name) ": state, ppid, pgrp, ... and starttime, the 22nd field of the line (proc(5)).
    fields = data[data.rfind(b")") + 2:].split()
    if len(fields) < 20 or fields[0] in (b"Z", b"X"):
        return None
    try:
        return fields[0].decode("ascii"), int(fields[1]), int(fields[2]), int(fields[19])
    except (ValueError, UnicodeDecodeError):
        return None


def live_processes(proc=None):
    """{pid: stat_fields} of every live process /proc lists; empty when there is no /proc."""
    proc = PROC if proc is None else proc
    try:
        names = [entry.name for entry in proc.iterdir()]
    except OSError:
        return {}
    table = {}
    for name in names:
        if name.isdigit():
            fields = stat_fields(int(name), proc)
            if fields:
                table[int(name)] = fields
    return table


def descendants(pid, proc=None, table=None):
    """The live pids under `pid` (itself left out), nearest first, from each process's parent in /proc."""
    table = live_processes(proc) if table is None else table
    children = {}
    for child, fields in table.items():
        children.setdefault(fields[1], []).append(child)
    order, queue, seen = [], sorted(children.get(pid, [])), set()
    while queue:
        current = queue.pop(0)
        if current in seen:
            continue
        seen.add(current)
        order.append(current)
        queue += sorted(children.get(current, []))
    return order


def pidfds_work():
    """Whether this system signals through pidfds (Python 3.9+ on Linux 5.3+, and not refused by a sandbox): the
    supervisor signals no other way."""
    try:
        fd = os.pidfd_open(os.getpid())
    except (AttributeError, OSError):
        return False
    try:
        signal.pidfd_send_signal(fd, 0)
        return True
    except (AttributeError, OSError):
        return False
    finally:
        os.close(fd)


def hold(pid, start, proc=None):
    """A pidfd on the process `pid` that started at `start` (in clock ticks since boot), checked to be that process
    once open; None when it is gone (its pid may already name another process). Another failure to open one (too
    many open files) raises OSError: the caller tries again."""
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return None
    fields = stat_fields(pid, proc)
    if not fields or fields[3] != start:
        os.close(fd)
        return None
    return fd


def send(fd, sig):
    """Sends `sig` to the process a pidfd holds, and to no other (a pidfd never names a reused pid)."""
    try:
        signal.pidfd_send_signal(fd, sig)
    except ProcessLookupError:
        pass


class Supervisor:
    def __init__(self, status, proc=None):
        self.status, self.proc = Path(status), proc
        self.wrapper, self.wrapper_status, self.stopping = None, None, False

    def write(self, **values):
        """Appends a status line. A write that fails (a full disk) is reported on stderr and never stops the
        supervision: the caller reads a missing completion record (`left`) as a stop that did not finish."""
        try:
            with open(self.status, "a") as out:
                out.write(json.dumps(values) + "\n")
        except OSError as error:
            print(f"supervisor: {self.status}: {error}", file=sys.stderr)

    def reap(self):
        """Reaps every child that exited; True once it has none left. As a child subreaper, every live process of
        the launch is a child of the supervisor or under one, so no child means the launch is over (a /proc scan
        can miss a process while it forks or is reparented; this can't)."""
        while True:
            try:
                pid, status = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                return True
            if pid == 0:
                return False
            if pid == self.wrapper:
                self.wrapper_status = os.waitstatus_to_exitcode(status)
                self.write(wrapper_status=self.wrapper_status)

    def tree(self):
        """(pid, start time) of every live process under this supervisor that /proc lists now."""
        table = live_processes(self.proc)
        return [(pid, table[pid][3]) for pid in descendants(os.getpid(), table=table) if pid in table]

    def stop(self, term_wait, kill_wait):
        """SIGTERM then SIGKILL to every process of the tree, each followed by a bounded wait in which the tree is
        looked at again (a process started meanwhile, or one a look missed, is signalled too); the pids left, or
        None when some child is left that /proc did not list."""
        for sig, wait in ((signal.SIGTERM, term_wait), (signal.SIGKILL, kill_wait)):
            sent = set()
            deadline = time.monotonic() + wait
            while True:
                if self.reap():
                    return []
                for identity in self.tree():
                    if identity not in sent:
                        try:
                            fd = hold(*identity, proc=self.proc)
                        except OSError:
                            continue  # 🤖 Agent: not marked sent: tried again at the next look.
                        sent.add(identity)
                        if fd is not None:
                            send(fd, sig)
                            os.close(fd)
                if time.monotonic() >= deadline:
                    break
                time.sleep(POLL)
        if self.reap():
            return []
        return [pid for pid, _ in self.tree()] or None

    def run(self, command, term_wait, kill_wait):
        signal.signal(signal.SIGTERM, lambda *_: setattr(self, "stopping", True))
        if not pidfds_work():
            print("supervisor: this system can't signal through pidfds (Linux 5.3+ and Python 3.9+)", file=sys.stderr)
            self.write(error="no pidfds")
            return 125
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
            print(f"supervisor: prctl(PR_SET_CHILD_SUBREAPER): {os.strerror(ctypes.get_errno())}", file=sys.stderr)
            self.write(error="no child subreaper")
            return 125
        try:
            self.wrapper = os.posix_spawnp(command[0], command, os.environ)
        except OSError as error:
            print(f"supervisor: {command[0]}: {error}", file=sys.stderr)
            self.write(error=str(error))
            return 125
        self.write(wrapper_pid=self.wrapper)
        while not self.stopping:
            if self.reap():
                self.write(left=[])
                return 0
            time.sleep(POLL)
        left = self.stop(term_wait, kill_wait)
        self.write(left=left)
        return 0 if left == [] else 1


def main(argv):
    if len(argv) < 5 or argv[3] != "--":
        print(__doc__.split("\n\n")[1].strip(), file=sys.stderr)
        return 2
    return Supervisor(argv[0]).run(argv[4:], float(argv[1]), float(argv[2]))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
