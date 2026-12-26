#!/usr/bin/env python3
"""What a volume supports, for the storage matrix's step summary.

    storage_probe.py NAME FOLDER

prints one Markdown table row for NAME: each operation kei relies on,
tried in FOLDER the way kei does it. The results explain the volume's
expected failures; nothing here decides whether the run passes. Linux only.
"""

import ctypes
import os
import sys
import time

CAPTURED = 1_700_000_000
RENAME_NOREPLACE = 1
RENAME_EXCHANGE = 2
COLUMNS = [
    "no-replace rename",
    "swap",
    "symlink",
    "hard link",
    "chmod 444 kept",
    "capture time kept, kei's order",
    "time set after writing kept",
    "published file writable",
]

libc = ctypes.CDLL(None, use_errno=True)


def renameat2(source: str, target: str, flags: int) -> None:
    at_fdcwd = -100
    if libc.renameat2(at_fdcwd, source.encode(), at_fdcwd, target.encode(), flags) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def outcome(probe) -> str:
    try:
        return probe()
    except OSError as error:
        return f"no ({errno_name(error)})"


def errno_name(error: OSError) -> str:
    import errno

    return errno.errorcode.get(error.errno, str(error.errno))


def write(path: str, data: bytes = b"probe") -> None:
    with open(path, "wb") as file:
        file.write(data)


def mtime_kept(path: str) -> str:
    seen = os.stat(path).st_mtime
    return "yes" if abs(seen - CAPTURED) < 2 else f"no ({seen:.0f})"


def probes(folder: str) -> dict[str, str]:
    def path(name: str) -> str:
        return os.path.join(folder, name)

    def no_replace() -> str:
        write(path("a"))
        write(path("b"))
        try:
            renameat2(path("a"), path("b"), RENAME_NOREPLACE)
        except OSError as error:
            return "yes" if errno_name(error) == "EEXIST" else f"no ({errno_name(error)})"
        return "no (replaced the file)"

    def swap() -> str:
        write(path("c"))
        write(path("d"))
        renameat2(path("c"), path("d"), RENAME_EXCHANGE)
        return "yes"

    def symlink() -> str:
        os.symlink(path("a"), path("link"))
        return "yes"

    def hard_link() -> str:
        os.link(path("a"), path("hard"))
        return "yes"

    def read_only() -> str:
        write(path("ro"))
        os.chmod(path("ro"), 0o444)
        mode = os.stat(path("ro")).st_mode & 0o777
        os.chmod(path("ro"), 0o644)
        restored = os.stat(path("ro")).st_mode & 0o777
        kept = "yes" if mode & 0o222 == 0 else f"no ({mode:o})"
        return kept if restored & 0o200 else f"{kept}; writable again: no ({restored:o})"

    # kei's order (src/download/file/transfer.rs and core_io.rs): write the
    # temporary file and flush it, keep its write handle open, set the time
    # through a read-only handle, publish it, read it back, close the write
    # handle, set the time again through a read-only handle, then sync the
    # folder. When the time is not kept at the end, says at which step it was
    # first lost.
    def time_in_keis_order() -> str:
        part, final = path("t1.part"), path("t1")
        lost = []

        def after(step: str, where: str) -> None:
            seen = os.stat(where).st_mtime
            if not lost and abs(seen - CAPTURED) >= 2:
                lost.append(f"no (lost by {step}: {seen:.0f})")

        writer = os.open(part, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
        os.write(writer, b"probe" * 1000)
        os.fdatasync(writer)
        reader = os.open(part, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        os.utime(reader, (CAPTURED, CAPTURED))
        os.close(reader)
        after("setting it", part)
        try:
            renameat2(part, final, RENAME_NOREPLACE)
        except OSError:
            os.link(part, final)
            os.unlink(part)
        after("publishing", final)
        check = os.open(final, os.O_RDONLY)
        os.read(check, 1 << 16)
        after("reading it back", final)
        os.close(writer)
        reader = os.open(final, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        os.utime(reader, (CAPTURED, CAPTURED))
        os.close(reader)
        after("closing the writer and setting it again", final)
        directory = os.open(folder, os.O_RDONLY)
        os.fsync(directory)
        os.close(directory)
        os.close(check)
        after("syncing the folder", final)
        time.sleep(1)
        after("a second later", final)
        kept = abs(os.stat(final).st_mtime - CAPTURED) < 2
        return "yes" if kept else (lost[0] if lost else "no")

    def time_after_writing() -> str:
        writer = os.open(path("t2.part"), os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o644)
        os.write(writer, b"probe" * 1000)
        os.fdatasync(writer)
        os.close(writer)
        os.utime(path("t2.part"), (CAPTURED, CAPTURED))
        time.sleep(1)
        return mtime_kept(path("t2.part"))

    def published_writable() -> str:
        write(path("p.part"))
        try:
            renameat2(path("p.part"), path("p"), RENAME_NOREPLACE)
        except OSError:
            os.link(path("p.part"), path("p"))
            os.unlink(path("p.part"))
        write(path("p"), b"edited")
        return "yes"

    return {
        "no-replace rename": outcome(no_replace),
        "swap": outcome(swap),
        "symlink": outcome(symlink),
        "hard link": outcome(hard_link),
        "chmod 444 kept": outcome(read_only),
        "capture time kept, kei's order": outcome(time_in_keis_order),
        "time set after writing kept": outcome(time_after_writing),
        "published file writable": outcome(published_writable),
    }


def main(argv: list[str]) -> int:
    if len(argv) == 2 and argv[1] == "header":
        print("| Volume | " + " | ".join(COLUMNS) + " |")
        print("|---" * (len(COLUMNS) + 1) + "|")
        return 0
    if len(argv) != 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    name, parent = argv[1], argv[2]
    folder = os.path.join(parent, f".kei-storage-probe-{os.getpid()}")
    os.mkdir(folder)
    try:
        found = probes(folder)
    finally:
        for entry in os.listdir(folder):
            full = os.path.join(folder, entry)
            if not os.path.islink(full):
                os.chmod(full, 0o644)
            os.unlink(full)
        os.rmdir(folder)
    print(f"| {name} | " + " | ".join(found[column] for column in COLUMNS) + " |")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
