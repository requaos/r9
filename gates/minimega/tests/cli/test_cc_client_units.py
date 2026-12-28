#!/usr/bin/env python3
"""Unit pins for the native cc host client parsing and CLI quoting."""

from __future__ import annotations

import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO))

from gates.minimega.runner.cc.client import (  # noqa: E402
    parse_client_table,
    parse_command_table,
    parse_process_table,
    parse_vm_table,
)
from gates.minimega.runner.venue import (  # noqa: E402
    VenueConfig,
    minicli_join,
    minicli_quote,
)


class CcParsingTests(unittest.TestCase):
    def test_vm_table_parses_columns(self) -> None:
        text = (
            "name | uuid | state | cc_active\n"
            "cpu01 | 1111 | RUNNING | true\n"
            "fossil01 | 2222 | BUILDING | false\n"
        )
        table = parse_vm_table(text)
        self.assertEqual(table["cpu01"], {"uuid": "1111", "state": "RUNNING", "cc_active": "true"})
        self.assertEqual(table["fossil01"]["state"], "BUILDING")

    def test_command_table_parses_prefix_id_and_responses(self) -> None:
        text = (
            "host | id | prefix | command | responses | issued | background | once | sent | received\n"
            "h | 7 | mm-cpu01-0001 | [/bin/echo hi] | 1 | 1 | false | false | [] | []\n"
            "h | 8 | mm-cpu01-0002 | [/bin/sleep 60] | 0 | 1 | true | false | [] | []\n"
        )
        rows = parse_command_table(text)
        self.assertEqual([row["id"] for row in rows], ["7", "8"])
        self.assertEqual(rows[0]["responses"], "1")
        self.assertEqual(rows[1]["background"], "true")

    def test_client_and_process_tables(self) -> None:
        clients = parse_client_table(
            "uuid | hostname | arch | os | ip | mac | capabilities\n"
            "abc | cpu01 | aarch64 | plan9 | [] | [] | \n"
        )
        self.assertEqual(clients[0]["uuid"], "abc")
        procs = parse_process_table(
            "name | uuid | pid | command\ncpu01 | abc | 42 | /bin/sleep 60\n"
        )
        self.assertEqual(procs[0].pid, 42)
        self.assertEqual(procs[0].command, "/bin/sleep 60")

    def test_minicli_quoting_matches_pinned_lexer(self) -> None:
        self.assertEqual(minicli_quote("plain"), "plain")
        self.assertEqual(minicli_quote("two words"), '"two words"')
        self.assertEqual(minicli_quote('say "hi"'), '"say \\"hi\\""')
        self.assertEqual(minicli_quote("a#b"), '"a#b"')
        self.assertEqual(minicli_join(["/bin/echo", "hi there"]), '/bin/echo "hi there"')

    def test_minimega_script_passes_tokens_separately(self) -> None:
        from gates.minimega.runner.venue import Venue

        venue = Venue(VenueConfig(kind="local", minimega="/opt/minimega/bin/minimega"))
        script = venue.minimega_script(["cc", "exec", "/bin/echo", "hi there"], namespace="mm-x")
        self.assertIn("-e namespace mm-x cc exec /bin/echo 'hi there'", script)
        self.assertNotIn('"cc exec', script)

    def test_cleanup_namespace_refuses_global_and_foreign_names(self) -> None:
        from gates.minimega.runner.venue import Venue, VenueError

        venue = Venue(VenueConfig(kind="local"))
        for name in ("minimega", "default", "all", "other-ns", "mm-", "../x"):
            with self.assertRaises(VenueError):
                venue.cleanup_namespace(name)


if __name__ == "__main__":
    unittest.main(verbosity=2)
