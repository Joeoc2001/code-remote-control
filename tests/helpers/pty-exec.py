import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios

pid, master = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])

signal.signal(signal.SIGTERM, signal.SIG_IGN)
stdin_open = control_open = True
while True:
    sources = [master] + ([0] if stdin_open else []) + ([3] if control_open else [])
    ready, _, _ = select.select(sources, [], [])
    if 3 in ready:
        line = os.read(3, 64).decode().split()
        if line:
            fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", int(line[-2]), int(line[-1]), 0, 0))
        else:
            control_open = False
    if 0 in ready:
        data = os.read(0, 65536)
        if data:
            os.write(master, data)
        else:
            stdin_open = False
    if master in ready:
        try:
            data = os.read(master, 65536)
        except OSError:
            break
        if not data:
            break
        os.write(1, data)
_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status) & 0xFF)
