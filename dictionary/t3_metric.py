"""Audit generated readable Rust; body-use counts are not a portability proof.

Usage: python dictionary/t3_metric.py <build>/source [--json report.json]
       [--remaining remaining.csv]

Includes macro bodies: loop polls still depend on CPU/memory even when ordinary
statements do not. Flat-dispatch copies and unknown helpers are not game functions.
"""
import argparse
import collections
import csv
import json
from pathlib import Path
import re

OUT = ('code_arm7', 'code_net')
FUNCTION = re.compile(r'^pub fn (\w+)\(', re.M)
# Generated Rust uses ordinary quoted strings and comments (no raw strings).
NON_CODE = re.compile(r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"', re.S)


def analyze(src):
    src = Path(src)
    with (src / 'tiers.csv').open(encoding='utf-8', newline='') as handle:
        entries = list(csv.DictReader(handle))
    records = {}
    for entry in entries:
        name = entry['name']
        if name in records:
            raise ValueError(f'duplicate function in tiers.csv: {name}')
        part = re.sub(r'_\d+$', '', entry['part'])
        records[name] = dict(name=name, part=part, segment=entry['segment'],
                             entry=entry['entry'], in_scope=part not in OUT,
                             direct=False, t3a=False, t3b=False,
                             remaining='no direct variant')
    text = (src / 'direct' / 'src' / 'lib.rs').read_text(encoding='utf-8')
    # Preserve positions to match braces without counting quoted/comment braces.
    code = NON_CODE.sub(lambda m: ''.join('\n' if c == '\n' else ' ' for c in m[0]), text)
    seen = set()
    for match in FUNCTION.finditer(code):
        name = match[1]
        if name.startswith('__poll_flat_') or name not in records:
            continue
        if name in seen:
            raise ValueError(f'duplicate direct function: {name}')
        seen.add(name)
        start = code.index('{', match.end())
        depth, end = 1, start + 1
        while depth and end < len(code):
            depth += (code[end] == '{') - (code[end] == '}')
            end += 1
        if depth:
            raise ValueError(f'unclosed function: {name}')
        body = code[start + 1:end - 1]
        cpu = bool(re.search(r'\bc\b', body))
        memory = bool(re.search(r'\bm\b', body))
        records[name].update(direct=True, t3a=not cpu, t3b=not cpu and not memory,
                             remaining='CPU and memory' if cpu and memory else
                             'CPU' if cpu else 'memory' if memory else '')
    area = collections.defaultdict(lambda: [0, 0, 0, 0])
    for row in records.values():
        counts = area[row['part']]
        for index, value in enumerate((1, row['direct'], row['t3a'], row['t3b'])):
            counts[index] += int(value)
    return list(records.values()), dict(area)


def summary(rows):
    return dict(functions=len(rows), **{key: sum(r[key] for r in rows)
                                       for key in ('direct', 't3a', 't3b')})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('--json', type=Path)
    parser.add_argument('--remaining', type=Path)
    args = parser.parse_args()
    rows, area = analyze(args.source)
    for title, selected in [('functions', rows), ('in scope (no ARM7, no online)',
                            [r for r in rows if r['in_scope']])]:
        counts = summary(selected)
        total = counts['functions']
        parts = [f'{key} {counts[key]} ({counts[key] / total if total else 0:.1%})'
                 for key in ('direct', 't3a', 't3b')]
        print(f'{title} {total}: ' + ', '.join(parts))
    for part, (total, direct, t3a, t3b) in sorted(area.items(), key=lambda item: -item[1][0]):
        print(f'  {part:18} direct {direct:5}  T3a {t3a:5}  T3b {t3b:5}  / {total}')
    if args.json:
        report = dict(source=str(args.source.resolve()),
                      method='Conservative generated body dependency audit, including macro definitions; not a portability or equivalence proof.',
                      totals=summary(rows), in_scope=summary([r for r in rows if r['in_scope']]),
                      areas=area, functions=rows)
        args.json.write_text(json.dumps(report, indent=2) + '\n', encoding='utf-8')
    if args.remaining:
        with args.remaining.open('w', encoding='utf-8', newline='') as handle:
            writer = csv.DictWriter(handle, fieldnames=['name', 'part', 'segment', 'entry',
                                    'in_scope', 'direct', 't3a', 't3b', 'remaining'])
            writer.writeheader()
            writer.writerows(r for r in rows if r['in_scope'] and not r['t3b'])


if __name__ == '__main__':
    main()
