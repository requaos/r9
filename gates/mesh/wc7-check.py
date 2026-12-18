#!/usr/bin/env python3
"""Check the three paired WC-7 probe captures without echoing serial contents."""

import argparse
import re
from pathlib import Path


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def samples(log, pattern):
    return [tuple(map(int, match)) for match in re.findall(pattern, log)]


def check(root):
    baseline = None
    for mode, name in enumerate(('raw', 'sparse', 'lz4'), 1):
        path = root / name
        a, b = [(path / f'node-{node}.log').read_text(errors='replace') for node in 'ab']
        for log, role in ((a, 'server'), (b, 'client')):
            require(log.count(f'mesh: rekey {role} generation=1\n') == 2,
                    f'{name}: missing {role} rekey on one transport')
        require('mesh: mount retry' not in b and 'mesh: mount did not complete' not in b
                and '\nMOUNT-OK\n' in b and 'wc7: rebound ok' in b
                and b.count('wc7: fixture ok') == 2 and 'hello from std on r9:' in b
                and 'ringtest ok' in b, f'{name}: incomplete mount, reconnect or exec')
        server = samples(a, r'wc7: frames=(\d+) bytes=(\d+) zeros=(\d+) lz4=(\d+) '
                            r'service=(\d+) allocs=(\d+) requested=(\d+)')
        client = samples(b, r'wc7: mode=(\d+) rhello=(\d+) read=(\d+) p95=(\d+) max=(\d+) '
                            r'allocs=(\d+) requested=(\d+)')
        require(len(server) == 4 and len(client) == 2, f'{name}: missing samples')
        for i, (selected, size, ticks, p95, worst, calls, requested) in enumerate(client):
            fixture, executable = server[2*i:2*i+2]
            require(selected == mode and size > 0 and ticks > 0 and worst >= p95,
                    f'{name}: invalid client report')
            require(fixture[:4] == ((26, 33281, 0, 0), (26, 16961, 4, 0),
                                    (26, 12907, 4, 1))[mode-1], f'{name}: fixture layout mismatch')
            frames, wire, zeros, compressed, service, allocs, total = executable
            raw = size + 204 * ((size + 4095) // 4096 + 3)  # OPEN, EOF and FIN
            require(frames * 102 == raw - size, f'{name}: wrong frame count')
            if baseline is None:
                baseline = size
            require(size == baseline and (mode == 3 or not compressed)
                    and (mode != 1 or (wire == raw and not zeros))
                    and (mode != 3 or (wire < raw and compressed > 0)),
                    f'{name}: unexpected stream representation')
            if i:
                require(executable[:4] == server[1][:4], f'{name}: layout changed on reconnect')
            print(name, i, size, wire, service, ticks, p95, worst, allocs, total, calls, requested)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path, help='directory containing raw, sparse and lz4 captures')
    print('mode link logical wire service read p95 max server_allocs server_bytes client_allocs client_bytes')
    check(parser.parse_args().root)
