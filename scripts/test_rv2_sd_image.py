#!/usr/bin/env python3
"""Host unit tests for the standalone Orange Pi RV2 SD image builder."""

import importlib.util
import os
import struct
import tempfile
import unittest
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
spec = importlib.util.spec_from_file_location("rv2_sd_image", os.path.join(HERE, "rv2_sd_image.py"))
rv2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rv2)

MANIFEST = os.path.join(ROOT, "nix/hardware/boards/orangepi-rv2-extents.manifest")


class Rv2SdImageTests(unittest.TestCase):
    def test_manifest_has_expected_extents_and_gpt_names(self):
        m = rv2.parse_manifest(MANIFEST)
        r = m["by_name"]
        self.assertEqual(r["bootinfo"]["start"], 0)
        self.assertEqual(r["bootinfo"]["length"], 0x50)
        self.assertEqual(r["opensbi"]["start"], 0x100000)
        self.assertEqual(r["opensbi"]["length"], 0x80000)
        self.assertEqual(r["uboot"]["start"], 0x180000)
        self.assertEqual(r["9fat"]["start"], 0x400000)
        self.assertEqual(r["gen-0000"]["start"], 0x8400000)
        self.assertEqual(r["r9nvram"]["length"], 0x400000)
        self.assertEqual(r["9fat"]["gpt"], "bootfs")

    def test_fat32_layout_and_boot_sector(self):
        files = {
            "Image.itb": b"fit-data" * 100,
            "boot/spacemit/k1-orangepi-rv2.dtb": b"dtb-data",
            "env_k1-x.txt": b"product_name=k1-orangepi-rv2\n",
        }
        image, stats = rv2.build_fat32(64 * rv2.MIB, files, "R9RV2BOOT")
        self.assertGreater(stats["clusters"], 65525)
        self.assertEqual(image[82:90], b"FAT32   ")
        self.assertEqual(image[71:78], b"R9RV2BO")
        self.assertEqual(image[510:512], b"\x55\xaa")
        self.assertIn(b"fit-data" * 100, image)
        self.assertIn(b"dtb-data", image)
        self.assertIn("env_k1-x.txt".encode("utf-16le")[:2], image)

    def test_gpt_headers_and_crc(self):
        entries = [
            {"name": "fsbl", "start": 0x20000, "length": 0x40000},
            {"name": "opensbi", "start": 0x100000, "length": 0x80000},
            {"name": "uboot", "start": 0x180000, "length": 0x200000},
            {"name": "bootfs", "start": 0x400000, "length": 0x8000000},
        ]
        total = 256 * rv2.MIB
        gpt = rv2.build_gpt(total, entries)
        hdr = gpt["primary_header"]
        self.assertEqual(hdr[:8], b"EFI PART")
        crc = struct.unpack_from("<I", hdr, 16)[0]
        self.assertEqual(crc, zlib.crc32(hdr[:16] + b"\0\0\0\0" + hdr[20:92]) & 0xFFFFFFFF)
        self.assertEqual(struct.unpack_from("<I", hdr, 80)[0], 128)
        self.assertEqual(struct.unpack_from("<I", hdr, 84)[0], 128)
        self.assertEqual(struct.unpack_from("<Q", hdr, 24)[0], 1)
        self.assertEqual(struct.unpack_from("<Q", hdr, 32)[0], total // 512 - 1)
        entries_crc = zlib.crc32(gpt["entries"]) & 0xFFFFFFFF
        self.assertEqual(struct.unpack_from("<I", hdr, 88)[0], entries_crc)
        for index, entry in enumerate(entries):
            at = index * 128
            first = struct.unpack_from("<Q", gpt["entries"], at + 32)[0]
            last = struct.unpack_from("<Q", gpt["entries"], at + 40)[0]
            self.assertEqual(first, entry["start"] // 512)
            self.assertEqual(last, (entry["start"] + entry["length"]) // 512 - 1)
            name = gpt["entries"][at + 56:at + 128].decode("utf-16le").rstrip("\0")
            self.assertEqual(name, entry["name"])

    def test_manifest_rejects_overlap(self):
        with open(MANIFEST, encoding="utf-8") as fh:
            text = fh.read()
        broken = text.replace(
            "region env           0x060000  0x010000",
            "region env           0x050000  0x010000",
        )
        with tempfile.NamedTemporaryFile("w", suffix=".manifest", delete=False) as fh:
            fh.write(broken)
            path = fh.name
        try:
            with self.assertRaises(SystemExit):
                rv2.parse_manifest(path)
        finally:
            os.unlink(path)


if __name__ == "__main__":
    unittest.main()
