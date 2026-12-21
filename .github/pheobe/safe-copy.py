#!/usr/bin/env python3
"""Copy ONE regular file out of a tree the model could write to, as data.

    safe-copy.py <abs-src> <dst> <max-bytes> [<required-prefix>]

Walks every component of <abs-src> with O_NOFOLLOW (so no directory or file on
the way may be a symlink), requires the last one to be a regular file (not a
FIFO, device or socket), refuses it when larger than <max-bytes>, and writes the
bytes to <dst> (created fresh, mode 0644, never followed). Exit 0 = copied, 1 = refused.
"""
import os
import stat
import sys

src, dst, cap = sys.argv[1], sys.argv[2], int(sys.argv[3])
prefix = sys.argv[4] if len(sys.argv) > 4 else ""


def refuse(why):
    print("safe-copy: refused: " + why, file=sys.stderr)
    sys.exit(1)


if not os.path.isabs(src):
    refuse("source must be an absolute path")
# lexical only (pheobe reports paths like /srv/x/work/../work-1): the normalised path is what gets
# walked, component by component, without following any symlink
src = os.path.normpath(src)
if prefix and not src.startswith(prefix):
    refuse("source is not under " + prefix)
parts = [p for p in src.split("/") if p]
fd = os.open("/", os.O_RDONLY | os.O_DIRECTORY)
try:
    for i, name in enumerate(parts):
        last = i == len(parts) - 1
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC | (0 if last else os.O_DIRECTORY)
        try:
            nfd = os.open(name, flags, dir_fd=fd)
        except OSError as e:
            refuse("%s: %s" % (name, e.strerror))
        os.close(fd)
        fd = nfd
    st = os.fstat(fd)
    if not stat.S_ISREG(st.st_mode):
        refuse("not a regular file")
    if st.st_size > cap:
        refuse("larger than %d bytes" % cap)
    data = os.read(fd, cap + 1)
    while len(data) <= cap:
        more = os.read(fd, 65536)
        if not more:
            break
        data += more
    if len(data) > cap:
        refuse("larger than %d bytes" % cap)
finally:
    os.close(fd)
try:
    os.unlink(dst)
except FileNotFoundError:
    pass
out = os.open(dst, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)
with os.fdopen(out, "wb") as f:
    f.write(data)
print("safe-copy: copied %d bytes" % len(data), file=sys.stderr)
