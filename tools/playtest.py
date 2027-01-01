#!/usr/bin/env python3
"""Client for the interactive playtest driver (NDS_INTERACTIVE=1) of any nds-core game binary.

    from playtest import Game
    with Game("target/release/toh-recomp", "/var/tmp/x/data") as g:
        g.run(600)
        g.press("START", 120)
        g.shot("/var/tmp/x/title.png")
        g.snap("title"); g.run(60); g.restore("title")
        g.write_log("/var/tmp/x/title.log")     # replay later: Game.replay(path)

Only inputs, pokes and snapshot restores shape the log, so replaying it from the same data
directory (same save file) reaches the same machine state. Game-specific addresses and routes
belong in the game repository.
"""

import array
import os
import subprocess
import time

KEYS = {
    "A": 1, "B": 2, "SELECT": 4, "START": 8, "RIGHT": 16, "LEFT": 32,
    "UP": 64, "DOWN": 128, "R": 256, "L": 512, "X": 1024, "Y": 2048,
}
MAIN_RAM = 0x02000000
MAIN_RAM_LEN = 0x400000
TYPECODES = {1: "B", 2: "H", 4: "I"}


def keymask(keys):
    """`"A"`, `"UP+LEFT"`, `("B", "R")` or a raw mask."""
    if isinstance(keys, int):
        return keys
    if isinstance(keys, str):
        keys = keys.split("+") if keys else ()
    mask = 0
    for k in keys:
        mask |= KEYS[k]
    return mask


class Game:
    def __init__(self, exe, data_dir, args=("--headless", "1"), env=None):
        self.proc = subprocess.Popen(
            [exe, "--data-dir", data_dir, *args],
            env=dict(os.environ, NDS_INTERACTIVE="1", **(env or {})),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
        )
        self.frame = 0
        self.log = []
        self._snaps = {}
        self._prefix = f"pt{self.proc.pid}_"

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def cmd(self, line):
        """Sends one driver command and returns its one-line answer."""
        out = self._send(line)
        if out.startswith("?"):
            raise RuntimeError(f"{line!r}: {out}")
        return out

    def _send(self, line):
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()
        out = self.proc.stdout.readline()
        if not out:
            raise RuntimeError(f"game exited during {line!r}")
        return out.rstrip("\n")

    def run(self, frames=1, keys=0, touch=None):
        line = f"run {frames} {keymask(keys)}"
        if touch:
            line += f" {touch[0]} {touch[1]}"
        self.frame = int(self.cmd(line).split()[-1])
        self.log.append(line)

    def press(self, keys, settle=30, hold=6):
        self.run(hold, keys)
        self.run(settle)

    def shot(self, path):
        """Writes both screens as a PNG; returns the path."""
        self.cmd(f"shot {path}")
        return path

    def peek(self, addr, length):
        return bytes.fromhex(self.cmd(f"peek {addr} {length}"))

    def words(self, addr, count, width=4, signed=False):
        code = TYPECODES[width]
        return array.array(code.lower() if signed else code, self.peek(addr, width * count)).tolist()

    def poke(self, addr, value, width=4):
        line = f"poke {addr} {value} {width}"
        self.cmd(line)
        self.log.append(line)

    def find(self, value, width=4, among=None):
        """Addresses in main RAM holding `value`; `among` narrows a previous result."""
        mem = array.array(TYPECODES[width], self.peek(MAIN_RAM, MAIN_RAM_LEN))
        if among is None:
            return [MAIN_RAM + i * width for i, v in enumerate(mem) if v == value]
        return [a for a in among if mem[(a - MAIN_RAM) // width] == value]

    def snap(self, name):
        """In-memory snapshot of the machine (Unix: the driver forks)."""
        self.cmd(f"snap {self._prefix}{name}")
        self._snaps[name] = (self.frame, list(self.log))

    def restore(self, name):
        frame, log = self._snaps[name]
        line = f"restore {self._prefix}{name}"
        # The process holding a snapshot may not be listening yet right after `snap`.
        for _ in range(200):
            out = self._send(line)
            if not out.startswith("?"):
                break
            time.sleep(0.005)
        else:
            raise RuntimeError(f"{line!r}: {out}")
        self.frame, self.log = frame, list(log)

    def drop(self, name):
        """Frees a snapshot: ends the process holding it."""
        if self._snaps.pop(name, None) is None:
            return
        path = f"/tmp/nds_snap_{self._prefix}{name}"
        for _ in range(200):
            try:
                fd = os.open(path, os.O_WRONLY | os.O_NONBLOCK)
                break
            except OSError:
                time.sleep(0.005)
        else:
            return
        os.write(fd, b"k")
        os.close(fd)
        os.unlink(path)

    def save(self, path):
        """Writes the save chip if the game changed it."""
        self.cmd(f"save {path}")

    def write_log(self, path):
        with open(path, "w") as f:
            f.write("".join(line + "\n" for line in self.log))

    def replay(self, path, each=None):
        """Replays a log; `each(game)` is called after every input line."""
        with open(path) as f:
            for line in f.read().splitlines():
                out = self.cmd(line)
                self.log.append(line)
                if line.startswith("run "):
                    self.frame = int(out.split()[-1])
                    if each:
                        each(self)

    def close(self):
        """Ends the game and the processes holding its snapshots."""
        for name in list(self._snaps):
            self.drop(name)
        if self.proc.poll() is None:
            self.proc.stdin.write("quit\n")
            self.proc.stdin.close()
            self.proc.wait(30)
