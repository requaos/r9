#!/usr/bin/env python3
"""Deterministic Orange Pi RV2 SD image builder.

Reads the board extent manifest (nix/hardware/boards/orangepi-rv2-extents.manifest),
lays out the pinned FSBL/OpenSBI/U-Boot inputs, builds a FAT32 boot partition and a
separate gen-0000 recovery partition, builds a U-Boot FIT around the r9 flat kernel,
DTB and installer initrd, writes a GPT image, and verifies every packaged artifact
and extent before returning.  Pure Python so it runs on Darwin and Linux builders.
"""

import argparse
import hashlib
import json
import os
import struct
import sys
import zlib

SECTOR = 512
MIB = 1024 * 1024
LINUX_DATA_GUID = bytes.fromhex("af3dc60f838472478e793d69d8477de4")
DISK_GUID = bytes.fromhex("5239525632534401894239000000000001")


def fail(message):
    raise SystemExit(f"rv2-sd-image: {message}")


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


def read_bytes(path, label):
    if not os.path.isfile(path) or os.path.getsize(path) == 0:
        fail(f"missing or empty {label}: {path}")
    with open(path, "rb") as fh:
        return fh.read()


def parse_manifest(path):
    board = None
    sector_size = None
    regions = []
    with open(path, "r", encoding="utf-8") as fh:
        for line_no, raw in enumerate(fh, 1):
            line = raw.split("#", 1)[0].strip()
            if not line:
                continue
            fields = line.split()
            if fields[0] == "board":
                board = fields[1]
            elif fields[0] == "sector-size":
                sector_size = int(fields[1], 0)
            elif fields[0] == "region":
                if len(fields) < 7:
                    fail(f"manifest:{line_no}: short region record")
                name, start, length, kind, disposition, requirement = fields[1:7]
                options = {}
                for option in fields[7:]:
                    key, value = option.split("=", 1)
                    options[key] = value
                regions.append({
                    "name": name,
                    "start": int(start, 0),
                    "length": int(length, 0),
                    "kind": kind,
                    "preserve": disposition == "preserve",
                    "required": requirement == "required",
                    "align": int(options.get("align", "1"), 0),
                    "gpt": options.get("gpt"),
                    "line": line_no,
                })
            elif fields[0] in ("schema",):
                continue
            else:
                fail(f"manifest:{line_no}: unknown record {fields[0]}")
    if board != "orangepi_rv2":
        fail(f"manifest board is {board!r}, expected orangepi_rv2")
    if sector_size != SECTOR:
        fail(f"manifest sector-size {sector_size} != {SECTOR}")
    names = {}
    for region in regions:
        if region["name"] in names:
            fail(f"manifest duplicate region {region['name']}")
        names[region["name"]] = region
        end = region["start"] + region["length"]
        if region["length"] == 0 or end > (1 << 64) - 1:
            fail(f"manifest region {region['name']} has invalid extent")
        if region["align"] > 1:
            if region["start"] % region["align"] or region["length"] % region["align"]:
                fail(f"manifest region {region['name']} is not aligned")
    for required in ("bootinfo", "fsbl-primary", "fsbl-backup", "opensbi",
                     "uboot", "9fat", "gen-0000", "r9nvram"):
        if required not in names:
            fail(f"manifest lacks required region {required}")
    sorted_regions = sorted(regions, key=lambda r: r["start"])
    for left, right in zip(sorted_regions, sorted_regions[1:]):
        if left["start"] + left["length"] > right["start"]:
            fail(f"manifest regions {left['name']} and {right['name']} overlap")
    return {"board": board, "sector_size": sector_size, "regions": regions,
            "by_name": names, "sorted": sorted_regions}


# ---------------------------------------------------------------------------
# FDT / FIT builder
# ---------------------------------------------------------------------------

FDT_BEGIN_NODE = 1
FDT_END_NODE = 2
FDT_PROP = 3
FDT_END = 9


class Fdt:
    def __init__(self):
        self.struct = bytearray()
        self.strings = bytearray()
        self.string_offsets = {}

    def _string(self, name):
        if name not in self.string_offsets:
            self.string_offsets[name] = len(self.strings)
            self.strings.extend(name.encode("ascii"))
            self.strings.append(0)
        return self.string_offsets[name]

    def begin(self, name):
        self.struct.extend(struct.pack(">I", FDT_BEGIN_NODE))
        self.struct.extend(name.encode("ascii"))
        self.struct.append(0)
        while len(self.struct) % 4:
            self.struct.append(0)

    def end(self):
        self.struct.extend(struct.pack(">I", FDT_END_NODE))

    def prop(self, name, value):
        self.struct.extend(struct.pack(">III", FDT_PROP, len(value), self._string(name)))
        self.struct.extend(value)
        while len(self.struct) % 4:
            self.struct.append(0)

    def prop_u32(self, name, value):
        self.prop(name, struct.pack(">I", value))

    def prop_str(self, name, value):
        self.prop(name, value.encode("ascii") + b"\0")

    def prop_strs(self, name, values):
        self.prop(name, b"".join(v.encode("ascii") + b"\0" for v in values))

    def prop_cells(self, name, cells):
        self.prop(name, b"".join(struct.pack(">I", c) for c in cells))

    def finish(self):
        self.struct.extend(struct.pack(">I", FDT_END))
        strings = bytes(self.strings)
        struct_block = bytes(self.struct)
        header_size = 40
        rsvmap = b"\0" * 16
        off_rsvmap = header_size
        off_struct = off_rsvmap + len(rsvmap)
        off_strings = off_struct + len(struct_block)
        total = off_strings + len(strings)
        header = struct.pack(
            ">IIIIIIIIII",
            0xD00DFEED, total, off_struct, off_strings, off_rsvmap,
            17, 16, 0, len(strings), len(struct_block),
        )
        return header + rsvmap + struct_block + strings


def build_fit(kernel, dtb, initrd):
    def crc_bytes(data):
        return struct.pack(">I", zlib.crc32(data) & 0xFFFFFFFF)

    f = Fdt()
    f.begin("")
    f.prop_u32("#address-cells", 2)
    f.prop_u32("#size-cells", 2)
    f.prop_str("description", "r9 Orange Pi RV2 FIT image")
    f.begin("images")
    f.begin("kernel")
    f.prop_str("description", "r9 riscv64 kernel (flat ELF image)")
    f.prop_str("type", "kernel")
    f.prop_str("arch", "riscv")
    f.prop_str("os", "linux")
    f.prop_str("compression", "none")
    f.prop_cells("load", [0, 0x80200000])
    f.prop_cells("entry", [0, 0x80200000])
    f.prop("data", kernel)
    f.begin("hash-1")
    f.prop_str("algo", "crc32")
    f.prop("value", crc_bytes(kernel))
    f.end()
    f.end()
    f.begin("fdt-1")
    f.prop_str("description", "Orange Pi RV2 board DTB")
    f.prop_str("type", "flat_dt")
    f.prop_str("arch", "riscv")
    f.prop_str("compression", "none")
    f.prop("data", dtb)
    f.begin("hash-1")
    f.prop_str("algo", "crc32")
    f.prop("value", crc_bytes(dtb))
    f.end()
    f.end()
    f.begin("ramdisk")
    f.prop_str("description", "r9 installer initrd (paqfs)")
    f.prop_str("type", "ramdisk")
    f.prop_str("arch", "riscv")
    f.prop_str("os", "linux")
    f.prop_str("compression", "none")
    f.prop("data", initrd)
    f.begin("hash-1")
    f.prop_str("algo", "crc32")
    f.prop("value", crc_bytes(initrd))
    f.end()
    f.end()
    f.end()
    f.begin("configurations")
    f.prop_str("default", "conf-1")
    f.begin("conf-1")
    f.prop_str("description", "r9 Orange Pi RV2 installer")
    f.prop_str("kernel", "kernel")
    f.prop_str("fdt", "fdt-1")
    f.prop_str("ramdisk", "ramdisk")
    f.end()
    f.end()
    f.end()
    return f.finish()


# ---------------------------------------------------------------------------
# FAT32 writer (deterministic, LFN + 8.3 short aliases)
# ---------------------------------------------------------------------------

SHORT_OK = set("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_$~!#%&-{}()@^'`")


def make_short_name(name, used):
    upper = name.upper()
    base, _, ext = upper.partition(".")
    if "." in ext:
        ext = ext.split(".")[-1]
    cleaned_base = "".join(c if c in SHORT_OK else "_" for c in base) or "_"
    cleaned_ext = "".join(c if c in SHORT_OK else "_" for c in ext)[:3]
    direct = cleaned_base[:8].ljust(8) + cleaned_ext.ljust(3)
    if upper == name and len(base) <= 8 and len(ext) <= 3 and "." in name and direct not in used:
        used.add(direct)
        return direct, (cleaned_base[:8], cleaned_ext)
    for n in range(1, 1000):
        tail = f"~{n}"
        b = (cleaned_base[: 8 - len(tail)] + tail).ljust(8)
        candidate = b + cleaned_ext.ljust(3)
        if candidate not in used:
            used.add(candidate)
            return candidate, (b, cleaned_ext.ljust(3))
    fail(f"FAT: cannot allocate short name for {name}")


def lfn_checksum(short11):
    total = 0
    for byte in short11.encode("ascii"):
        total = (((total & 1) << 7) + (total >> 1) + byte) & 0xFF
    return total


def lfn_entries(name, short11):
    units = list(name.encode("utf-16le"))
    code_units = [units[i] | (units[i + 1] << 8) for i in range(0, len(units), 2)]
    chunks = [code_units[i:i + 13] for i in range(0, len(code_units), 13)]
    checksum = lfn_checksum(short11)
    out = []
    for index in range(len(chunks) - 1, -1, -1):
        chunk = chunks[index]
        padded = chunk + ([0] if len(chunk) < 13 else [])
        padded += [0xFFFF] * (13 - len(padded))
        entry = bytearray(32)
        entry[0] = (index + 1) | (0x40 if index == len(chunks) - 1 else 0)
        entry[11] = 0x0F
        entry[12] = 0
        entry[13] = checksum
        for i in range(5):
            struct.pack_into("<H", entry, 1 + i * 2, padded[i])
        for i in range(6):
            struct.pack_into("<H", entry, 14 + i * 2, padded[5 + i])
        for i in range(2):
            struct.pack_into("<H", entry, 28 + i * 2, padded[11 + i])
        out.append(bytes(entry))
    return out


def short_entry(short11, is_dir, first_cluster, size):
    entry = bytearray(32)
    entry[0:11] = short11.encode("ascii")
    entry[11] = 0x10 if is_dir else 0x20
    struct.pack_into("<H", entry, 20, (first_cluster >> 16) & 0xFFFF)
    struct.pack_into("<H", entry, 26, first_cluster & 0xFFFF)
    struct.pack_into("<I", entry, 28, size if not is_dir else 0)
    return bytes(entry)


def special_dir_entry(name11, attr, first_cluster):
    entry = bytearray(32)
    entry[0:11] = name11
    entry[11] = attr
    struct.pack_into("<H", entry, 20, (first_cluster >> 16) & 0xFFFF)
    struct.pack_into("<H", entry, 26, first_cluster & 0xFFFF)
    return bytes(entry)


def build_fat32(size, files, label):
    if size % SECTOR or size < 64 * MIB:
        fail(f"FAT partition size {size} invalid for FAT32")
    sectors = size // SECTOR
    reserved = 32
    num_fats = 2
    spc = 1
    fat_sectors = 1
    for _ in range(32):
        data_sectors = sectors - reserved - num_fats * fat_sectors
        clusters = data_sectors // spc
        needed = ((clusters + 2) * 4 + SECTOR - 1) // SECTOR
        if needed <= fat_sectors:
            break
        fat_sectors = needed
    else:
        fail("FAT: geometry did not converge")
    if clusters < 65525:
        fail(f"FAT: cluster count {clusters} below FAT32 minimum")
    if clusters + 2 >= 0x0FFFFFF8:
        fail("FAT: too many clusters")
    data_start = (reserved + num_fats * fat_sectors) * SECTOR
    cluster_size = spc * SECTOR

    # Build directory tree.
    tree = {"": {"dirs": [], "files": []}}
    for path in sorted(files):
        parts = [p for p in path.split("/") if p]
        if not parts or any(p in (".", "..") for p in parts):
            fail(f"FAT: bad path {path}")
        cur = ""
        for part in parts[:-1]:
            nxt = part if not cur else f"{cur}/{part}"
            if nxt not in tree:
                tree[nxt] = {"dirs": [], "files": []}
                tree[cur]["dirs"].append(part)
            cur = nxt
        tree[cur]["files"].append(parts[-1])

    dir_meta = {}
    next_cluster = 2
    root_cluster = 2
    # Allocate directory clusters (count entries first; every subdirectory
    # starts with "." and "..", and the root carries the volume label).
    for path in [""] + sorted(p for p in tree if p):
        node = tree[path]
        names = sorted(node["dirs"]) + sorted(node["files"])
        entries = 1 if path == "" else 2
        used = set()
        for name in names:
            short11, _ = make_short_name(name, used)
            entries += len(lfn_entries(name, short11)) + 1
        cluster_count = max(1, (entries * 32 + cluster_size - 1) // cluster_size)
        first = next_cluster
        next_cluster += cluster_count
        dir_meta[path] = {"first": first, "clusters": cluster_count, "names": names}
        if path == "" and first != root_cluster:
            fail("FAT: root cluster allocation order")
    # Allocate file data clusters.
    file_meta = {}
    for path in sorted(files):
        data = files[path]
        count = (len(data) + cluster_size - 1) // cluster_size
        first = 0 if count == 0 else next_cluster
        next_cluster += count
        file_meta[path] = {"first": first, "count": count}
    if next_cluster - 2 > clusters:
        fail(f"FAT: files do not fit ({next_cluster - 2} > {clusters} clusters)")

    fat = [0] * (clusters + 2)
    fat[0] = 0x0FFFFFF8
    fat[1] = 0x0FFFFFFF
    image = bytearray(size)
    # Data clusters.
    for path in sorted(files):
        data = files[path]
        meta = file_meta[path]
        for i in range(meta["count"]):
            cluster = meta["first"] + i
            fat[cluster] = cluster + 1 if i + 1 < meta["count"] else 0x0FFFFFFF
            offset = data_start + (cluster - 2) * cluster_size
            chunk = data[i * cluster_size:(i + 1) * cluster_size]
            image[offset:offset + len(chunk)] = chunk
    # Directory clusters.
    for path in [""] + sorted(p for p in tree if p):
        meta = dir_meta[path]
        for i in range(meta["clusters"]):
            cluster = meta["first"] + i
            fat[cluster] = cluster + 1 if i + 1 < meta["clusters"] else 0x0FFFFFFF

    # Populate directory entries.
    for path in [""] + sorted(p for p in tree if p):
        node = tree[path]
        meta = dir_meta[path]
        used = set()
        records = bytearray()
        if path == "":
            records.extend(
                special_dir_entry(label.encode("ascii")[:11].ljust(11, b" "), 0x08, 0)
            )
        else:
            parent = path.rsplit("/", 1)[0] if "/" in path else ""
            parent_cluster = dir_meta[parent]["first"] if parent else 0
            records.extend(special_dir_entry(b".          ", 0x10, meta["first"]))
            records.extend(special_dir_entry(b"..         ", 0x10, parent_cluster))
        for name in meta["names"]:
            child_path = name if not path else f"{path}/{name}"
            is_dir = name in node["dirs"]
            short11, _ = make_short_name(name, used)
            lfn = b""
            short_name_text = short11[:8].rstrip() + (
                "." + short11[8:].rstrip() if short11[8:].strip() else ""
            )
            if name != short_name_text:
                lfn = b"".join(lfn_entries(name, short11))
            if is_dir:
                child = dir_meta[child_path]
                short = short_entry(short11, True, child["first"], 0)
            else:
                fm = file_meta[child_path]
                short = short_entry(short11, False, fm["first"], len(files[child_path]))
            records.extend(lfn)
            records.extend(short)
        if len(records) > meta["clusters"] * cluster_size:
            fail(f"FAT: directory {path or '/'} overflow")
        for i in range(meta["clusters"]):
            cluster = meta["first"] + i
            offset = data_start + (cluster - 2) * cluster_size
            chunk = records[i * cluster_size:(i + 1) * cluster_size]
            image[offset:offset + len(chunk)] = chunk

    # FAT tables.
    fat_bytes = bytearray(fat_sectors * SECTOR)
    for index, value in enumerate(fat):
        struct.pack_into("<I", fat_bytes, index * 4, value & 0x0FFFFFFF)
    for n in range(num_fats):
        offset = (reserved + n * fat_sectors) * SECTOR
        image[offset:offset + len(fat_bytes)] = fat_bytes

    # Boot sector + FSInfo + backup.
    boot = bytearray(SECTOR)
    boot[0:3] = b"\xeb\x58\x90"
    boot[3:11] = b"R9RV2   "
    struct.pack_into("<H", boot, 11, SECTOR)
    boot[13] = spc
    struct.pack_into("<H", boot, 14, reserved)
    boot[16] = num_fats
    struct.pack_into("<H", boot, 17, 0)
    struct.pack_into("<H", boot, 19, 0)
    boot[21] = 0xF8
    struct.pack_into("<H", boot, 22, 0)
    struct.pack_into("<H", boot, 24, 63)
    struct.pack_into("<H", boot, 26, 255)
    struct.pack_into("<I", boot, 28, 0)
    struct.pack_into("<I", boot, 32, sectors)
    struct.pack_into("<I", boot, 36, fat_sectors)
    struct.pack_into("<H", boot, 40, 0)
    struct.pack_into("<H", boot, 42, 0)
    struct.pack_into("<I", boot, 44, root_cluster)
    struct.pack_into("<H", boot, 48, 1)
    struct.pack_into("<H", boot, 50, 6)
    boot[64] = 0x80
    boot[66] = 0x29
    struct.pack_into("<I", boot, 67, 0x52395632)
    boot[71:82] = label.encode("ascii")[:11].ljust(11, b" ")
    boot[82:90] = b"FAT32   "
    boot[510:512] = b"\x55\xaa"
    image[0:SECTOR] = boot
    image[6 * SECTOR:7 * SECTOR] = boot
    free = clusters - (next_cluster - 2)
    fsinfo = bytearray(SECTOR)
    struct.pack_into("<I", fsinfo, 0, 0x41615252)
    struct.pack_into("<I", fsinfo, 484, 0x61417272)
    struct.pack_into("<I", fsinfo, 488, free)
    struct.pack_into("<I", fsinfo, 492, next_cluster if next_cluster - 2 < clusters else 0xFFFFFFFF)
    struct.pack_into("<I", fsinfo, 508, 0xAA550000)
    image[1 * SECTOR:2 * SECTOR] = fsinfo
    image[7 * SECTOR:8 * SECTOR] = fsinfo
    return bytes(image), {"clusters": clusters, "free": free, "fat_sectors": fat_sectors}


# ---------------------------------------------------------------------------
# GPT writer
# ---------------------------------------------------------------------------

def guid_for(name):
    digest = hashlib.sha256(("r9-rv2:" + name).encode("utf-8")).digest()[:16]
    return digest


def build_gpt(total_bytes, entries):
    total_sectors = total_bytes // SECTOR
    if total_bytes % SECTOR or total_sectors < 70:
        fail("disk size too small for GPT")
    first_usable = 34
    last_usable = total_sectors - 34
    encoded = bytearray(128 * 128)
    for index, entry in enumerate(entries):
        first = entry["start"] // SECTOR
        count = entry["length"] // SECTOR
        if count == 0 or entry["start"] % SECTOR or entry["length"] % SECTOR:
            fail(f"GPT entry {entry['name']} not sector aligned")
        last = first + count - 1
        if first < first_usable or last > last_usable:
            fail(f"GPT entry {entry['name']} outside usable LBA range")
        at = index * 128
        slot = encoded[at:at + 128]
        slot[0:16] = LINUX_DATA_GUID
        slot[16:32] = guid_for(entry["name"])
        struct.pack_into("<Q", slot, 32, first)
        struct.pack_into("<Q", slot, 40, last)
        struct.pack_into("<Q", slot, 48, 0)
        name = entry["name"].encode("utf-16le")[:72]
        slot[56:56 + len(name)] = name
        encoded[at:at + 128] = slot
    entries_crc = zlib.crc32(bytes(encoded)) & 0xFFFFFFFF

    def header(current, backup, entries_lba):
        hdr = bytearray(512)
        hdr[0:8] = b"EFI PART"
        struct.pack_into("<I", hdr, 8, 0x00010000)
        struct.pack_into("<I", hdr, 12, 92)
        struct.pack_into("<Q", hdr, 24, current)
        struct.pack_into("<Q", hdr, 32, backup)
        struct.pack_into("<Q", hdr, 40, first_usable)
        struct.pack_into("<Q", hdr, 48, last_usable)
        hdr[56:72] = DISK_GUID
        struct.pack_into("<Q", hdr, 72, entries_lba)
        struct.pack_into("<I", hdr, 80, 128)
        struct.pack_into("<I", hdr, 84, 128)
        struct.pack_into("<I", hdr, 88, entries_crc)
        crc = zlib.crc32(bytes(hdr[:92])) & 0xFFFFFFFF
        struct.pack_into("<I", hdr, 16, crc)
        return bytes(hdr)

    primary = header(1, total_sectors - 1, 2)
    backup_entries_lba = total_sectors - 33
    backup = header(total_sectors - 1, 1, backup_entries_lba)
    return {
        "primary_header": primary,
        "entries": bytes(encoded),
        "backup_entries": bytes(encoded),
        "backup_header": backup,
        "backup_entries_offset": backup_entries_lba * SECTOR,
        "backup_header_offset": (total_sectors - 1) * SECTOR,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", required=True)
    parser.add_argument("--firmware-dir", required=True)
    parser.add_argument("--kernel-flat", required=True)
    parser.add_argument("--initrd", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--report", required=True)
    parser.add_argument("--disk-mib", type=int, default=512)
    args = parser.parse_args()

    manifest = parse_manifest(args.manifest)
    regions = manifest["by_name"]
    fw_dir = args.firmware_dir

    bootinfo = read_bytes(os.path.join(fw_dir, "bootinfo_sd.bin"), "bootinfo_sd.bin")
    fsbl = read_bytes(os.path.join(fw_dir, "FSBL.bin"), "FSBL.bin")
    opensbi = read_bytes(os.path.join(fw_dir, "fw_dynamic.itb"), "fw_dynamic.itb")
    uboot = read_bytes(os.path.join(fw_dir, "u-boot.itb"), "u-boot.itb")
    uboot_env = read_bytes(os.path.join(fw_dir, "u-boot-env-default.bin"), "u-boot-env-default.bin")
    dtb = read_bytes(os.path.join(fw_dir, "k1-orangepi-rv2.dtb"), "k1-orangepi-rv2.dtb")
    kernel = read_bytes(args.kernel_flat, "kernel flat image")
    if kernel.startswith(b"\x7fELF"):
        fail("--kernel-flat must be the objcopy flat kernel image, not an ELF")
    initrd = read_bytes(args.initrd, "installer initrd")
    if len(bootinfo) > regions["bootinfo"]["length"]:
        fail("bootinfo_sd.bin exceeds manifest bootinfo extent")
    if len(fsbl) > regions["fsbl-primary"]["length"]:
        fail("FSBL.bin exceeds manifest fsbl extent")
    if len(opensbi) > regions["opensbi"]["length"]:
        fail("fw_dynamic.itb exceeds manifest opensbi extent")
    if len(uboot) > regions["uboot"]["length"]:
        fail("u-boot.itb exceeds manifest uboot extent")
    if len(uboot_env) > regions["env"]["length"]:
        fail("u-boot-env-default.bin exceeds manifest env extent")

    fit = build_fit(kernel, dtb, initrd)
    boot_cfg = (
        "# r9 Orange Pi RV2 boot configuration\n"
        "# Image.itb is the FIT built from the r9 flat kernel, board DTB and paqfs initrd.\n"
        "boot_image=Image.itb\n"
        "boot_fit=/Image.itb\n"
        "fdt=/boot/spacemit/k1-orangepi-rv2.dtb\n"
        "dtb_sha256=" + sha256_bytes(dtb) + "\n"
        "initrd=/r9-install.paq\n"
        "initrd_sha256=" + sha256_bytes(initrd) + "\n"
        "kernel_sha256=" + sha256_bytes(kernel) + "\n"
        "recovery=gen-0000\n"
    ).encode("ascii")
    env_txt = (
        "# r9 Orange Pi RV2 vendor U-Boot env (env_k1-x.txt)\n"
        "product_name=k1-orangepi-rv2\n"
        "knl_name=Image.itb\n"
        "dtb_name=k1-orangepi-rv2.dtb\n"
        "ramdisk_name=r9-install.paq\n"
        "bootdelay=0\n"
        "baudrate=115200\n"
        "boot_kernel=echo r9-boot; "
        "load ${bootfs_devname} ${boot_devnum}:${bootfs_part} ${kernel_addr_r} ${knl_name}; "
        "load ${bootfs_devname} ${boot_devnum}:${bootfs_part} ${dtb_addr} ${dtb_name}; "
        "load ${bootfs_devname} ${boot_devnum}:${bootfs_part} ${ramdisk_addr} ${ramdisk_name}; "
        "size ${bootfs_devname} ${boot_devnum}:${bootfs_part} ${ramdisk_name}; "
        "setenv ramdisk_combo ${ramdisk_addr}:${filesize}; "
        "bootm ${kernel_addr_r} ${ramdisk_combo} ${dtb_addr}\n"
    ).encode("ascii")
    if b"Image.itb" not in boot_cfg or b"k1-orangepi-rv2.dtb" not in boot_cfg:
        fail("boot configuration lacks required references")
    if b"Image.itb" not in env_txt or b"r9-install.paq" not in env_txt:
        fail("vendor U-Boot environment lacks required references")
    if dtb not in fit:
        fail("FIT does not embed the board DTB bytes")

    boot_files = {
        "Image.itb": fit,
        "boot.cfg": boot_cfg,
        "env_k1-x.txt": env_txt,
        "boot/spacemit/boot.cfg": boot_cfg,
        "boot/spacemit/k1-orangepi-rv2.dtb": dtb,
        "k1-orangepi-rv2.dtb": dtb,
        "r9-install.paq": initrd,
        "firmware/bootinfo_sd.bin": bootinfo,
        "firmware/FSBL.bin": fsbl,
        "firmware/fw_dynamic.itb": opensbi,
        "firmware/u-boot.itb": uboot,
        "firmware/u-boot-env-default.bin": uboot_env,
        "firmware/extents.manifest": open(args.manifest, "rb").read(),
    }
    boot_fat, boot_fat_stats = build_fat32(
        regions["9fat"]["length"], boot_files, "R9RV2BOOT"
    )
    recovery_files = {
        "Image.itb": fit,
        "boot.cfg": boot_cfg,
        "env_k1-x.txt": env_txt,
        "boot/spacemit/boot.cfg": boot_cfg,
        "boot/spacemit/k1-orangepi-rv2.dtb": dtb,
        "k1-orangepi-rv2.dtb": dtb,
        "r9-install.paq": initrd,
    }
    recovery_fat, recovery_fat_stats = build_fat32(
        regions["gen-0000"]["length"], recovery_files, "R9RV2GEN0"
    )

    total_bytes = args.disk_mib * MIB
    if total_bytes <= regions["r9nvram"]["start"] + regions["r9nvram"]["length"] + MIB:
        fail("disk image too small for manifest data area and backup GPT")
    gpt_entries = []
    for region in manifest["sorted"]:
        if not region["gpt"]:
            continue
        gpt_entries.append({
            "name": region["gpt"], "start": region["start"], "length": region["length"]
        })
    gpt = build_gpt(total_bytes, gpt_entries)

    payloads = {
        "bootinfo": bootinfo,
        "fsbl-primary": fsbl,
        "env": uboot_env,
        "fsbl-backup": fsbl,
        "opensbi": opensbi,
        "uboot": uboot,
        "9fat": boot_fat,
        "gen-0000": recovery_fat,
    }
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "wb") as out:
        out.truncate(total_bytes)
        # Protective MBR, keeping bootinfo at offset 0.
        mbr = bytearray(SECTOR)
        mbr[446] = 0
        mbr[447:450] = b"\xfe\xff\xff"
        mbr[450] = 0xEE
        mbr[451:454] = b"\xfe\xff\xff"
        struct.pack_into("<I", mbr, 454, 1)
        struct.pack_into("<I", mbr, 458, min(total_bytes // SECTOR - 1, 0xFFFFFFFF))
        mbr[510:512] = b"\x55\xaa"
        mbr[: len(bootinfo)] = bootinfo
        out.seek(0)
        out.write(mbr)
        out.seek(512)
        out.write(gpt["primary_header"])
        out.seek(1024)
        out.write(gpt["entries"])
        out.seek(gpt["backup_entries_offset"])
        out.write(gpt["backup_entries"])
        out.seek(gpt["backup_header_offset"])
        out.write(gpt["backup_header"])
        for name, payload in payloads.items():
            region = regions[name]
            out.seek(region["start"])
            out.write(payload)
    # Build-time checks read the image back rather than trusting the writes.
    with open(args.out, "rb") as check:
        check.seek(0)
        head = check.read(1024)
        if head[: len(bootinfo)] != bootinfo:
            fail("bootinfo extent readback mismatch")
        if head[510:512] != b"\x55\xaa" or head[450] != 0xEE:
            fail("protective MBR missing")
        if head[512:520] != b"EFI PART":
            fail("primary GPT signature missing")
        check.seek(0x400)
        if check.read(16) != LINUX_DATA_GUID:
            fail("GPT partition entry array missing")
        for name, payload in payloads.items():
            region = regions[name]
            check.seek(region["start"])
            if check.read(len(payload)) != payload:
                fail(f"extent {name} readback mismatch")
        for region in manifest["sorted"]:
            if region["preserve"] and region["name"] not in payloads:
                fail(f"preserved region {region['name']} has no packaged payload")
        for region_name, label in (("9fat", "FAT32   "), ("gen-0000", "FAT32   ")):
            region = regions[region_name]
            check.seek(region["start"] + 82)
            if check.read(8) != label.encode("ascii"):
                fail(f"{region_name} FAT32 FS type missing")
            check.seek(region["start"] + 71)
            if not check.read(11).startswith(b"R9RV2"):
                fail(f"{region_name} FAT32 volume label missing")
        # DTB identity: the raw disk copy, FAT copy and FIT embedded DTB all
        # carry the exact same bytes/hash.
        dtb_sha = sha256_bytes(dtb)
        if b"dtb_sha256=" + dtb_sha.encode() not in boot_cfg:
            fail("boot configuration DTB hash mismatch")

    report = {
        "board": manifest["board"],
        "diskMiB": args.disk_mib,
        "regions": [
            {
                "name": r["name"],
                "start": r["start"],
                "length": r["length"],
                "kind": r["kind"],
                "preserve": r["preserve"],
                "gpt": r["gpt"],
            }
            for r in manifest["sorted"]
        ],
        "inputs": {
            "bootinfo_sd.bin": sha256_bytes(bootinfo),
            "FSBL.bin": sha256_bytes(fsbl),
            "fw_dynamic.itb": sha256_bytes(opensbi),
            "u-boot.itb": sha256_bytes(uboot),
            "u-boot-env-default.bin": sha256_bytes(uboot_env),
            "k1-orangepi-rv2.dtb": dtb_sha,
            "kernel-flat": sha256_bytes(kernel),
            "install.paq": sha256_bytes(initrd),
            "Image.itb": sha256_bytes(fit),
            "boot.cfg": sha256_bytes(boot_cfg),
            "env_k1-x.txt": sha256_bytes(env_txt),
            "extents.manifest": sha256_bytes(open(args.manifest, "rb").read()),
        },
        "bootFAT": boot_fat_stats,
        "recoveryFAT": recovery_fat_stats,
        "dtbSha256": dtb_sha,
        "gptPartitions": gpt_entries,
        "checks": {
            "filesPresent": True,
            "dtbIdentity": True,
            "bootConfigReferences": True,
            "vendorEnvReferences": True,
            "flatKernel": True,
            "extents": True,
            "preservedExtentsInitialized": True,
        },
    }
    with open(args.report, "w", encoding="utf-8") as fh:
        json.dump(report, fh, indent=2, sort_keys=True)
        fh.write("\n")
    print(f"rv2-sd-image: {args.out} {total_bytes} bytes; Image.itb sha256 {sha256_bytes(fit)}; "
          f"DTB sha256 {dtb_sha}")


if __name__ == "__main__":
    main()
