"""Makes small FAT16 disks for the kernel tests, and checks them afterwards.

Written from the file system's description, and separately from the kernel's
code, so that a mistake in one shows up against the other.
"""
import struct

SECTOR = 512
RESERVED = 1
TABLES = 2
TABLE_SECTORS = 17
FOLDER_ENTRIES = 512
FOLDER_SECTORS = FOLDER_ENTRIES * 32 // SECTOR
CLUSTERS = 4200
FOLDER = RESERVED + TABLES * TABLE_SECTORS
CONTENT = FOLDER + FOLDER_SECTORS
TOTAL = CONTENT + CLUSTERS


def make(files):
    """A disk of 2 MiB with one sector in a cluster. `files`: name to bytes."""
    disk = bytearray(TOTAL * SECTOR)
    struct.pack_into("<3s8sHBHBHHBHHHII", disk, 0, b"\xeb\x3c\x90", b"LUMEN   ", SECTOR, 1, RESERVED, TABLES,
                     FOLDER_ENTRIES, TOTAL, 0xF8, TABLE_SECTORS, 63, 16, 0, 0)
    struct.pack_into("<BBBI11s8s", disk, 36, 0x80, 0, 0x29, 1, b"LUMEN      ", b"FAT16   ")
    disk[510:512] = b"\x55\xaa"
    links = [0xFFF8, 0xFFFF]
    for number, (name, data) in enumerate(files.items()):
        count = -(-len(data) // SECTOR)
        first = len(links) if count else 0
        links += [*range(first + 1, first + count), 0xFFFF] if count else []
        if count:
            at = (CONTENT + first - 2) * SECTOR
            disk[at:at + len(data)] = data
        stem, _, ending = name.upper().partition(".")
        struct.pack_into("<8s3sB14xHI", disk, FOLDER * SECTOR + number * 32,
                         stem.ljust(8).encode(), ending.ljust(3).encode(), 0x20, first, len(data))
    for table in range(TABLES):
        struct.pack_into(f"<{len(links)}H", disk, (RESERVED + table * TABLE_SECTORS) * SECTOR, *links)
    return bytes(disk)


def read(disk):
    """The files on a disk from `make`. Fails if the file system is damaged."""
    tables = [disk[(RESERVED + i * TABLE_SECTORS) * SECTOR:][:TABLE_SECTORS * SECTOR] for i in range(TABLES)]
    assert tables[0] == tables[1], "the copies of the table differ"
    links = struct.unpack(f"<{TABLE_SECTORS * SECTOR // 2}H", tables[0])
    assert links[:2] == (0xFFF8, 0xFFFF), "the start of the table changed"
    files, owner = {}, {}
    for number in range(FOLDER_ENTRIES):
        entry = disk[FOLDER * SECTOR + number * 32:][:32]
        if entry[0] == 0:
            assert not any(disk[FOLDER * SECTOR + number * 32:CONTENT * SECTOR]), "entries after the last one"
            break
        if entry[0] == 0xE5:
            continue
        stem, ending, kind, first, size = struct.unpack("<8s3sB14xHI", entry)
        name = (stem.rstrip() + b"." + ending.rstrip()).rstrip(b".").decode().lower()
        assert kind == 0x20 and name not in files, (name, kind)
        data, cluster = b"", first
        while cluster and cluster < 0xFFF8:
            assert 2 <= cluster < CLUSTERS + 2, f"{name}: cluster {cluster}"
            assert cluster not in owner, f"{name} and {owner[cluster]} share cluster {cluster}"
            owner[cluster] = name
            data += disk[(CONTENT + cluster - 2) * SECTOR:][:SECTOR]
            cluster = links[cluster]
            assert cluster, f"{name}: a free cluster in the file"
        assert -(-size // SECTOR) == len(data) // SECTOR, f"{name}: {size} bytes in {len(data) // SECTOR} clusters"
        files[name] = data[:size]
    lost = [n for n in range(2, CLUSTERS + 2) if links[n] and n not in owner]
    assert not lost, f"{len(lost)} clusters belong to no file, such as {lost[:5]}"
    return files
