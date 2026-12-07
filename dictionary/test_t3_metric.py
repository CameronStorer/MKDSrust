"""Regression tests for the generated-source dependency audit."""
import csv
from pathlib import Path
import tempfile
import unittest
from t3_metric import analyze, summary


class ReadableAuditTests(unittest.TestCase):
    def audit(self, functions, names=('pure', 'polled', 'borrowed', 'lifted')):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'direct' / 'src').mkdir(parents=True)
            with (root / 'tiers.csv').open('w', newline='', encoding='utf-8') as handle:
                writer = csv.writer(handle)
                writer.writerow(('name', 'part', 'segment', 'entry'))
                for name in names:
                    writer.writerow((name, 'code_sys_math_1', 'arm9', '0x02000000'))
            (root / 'direct' / 'src' / 'lib.rs').write_text(functions, encoding='utf-8')
            return analyze(root)

    def test_poll_macro_dependencies_and_helpers(self):
        rows, areas = self.audit('''pub fn pure(c: &mut Cpu, m: &mut Bus) -> u32 {
    // c and m, braces { } do not make this dependent.
    let message = "c m { escaped \\\" }";
    7
}
pub fn polled() {
    macro_rules! poll { () => { m.slice_end(c); } }
    poll!();
}
pub fn borrowed() { consume(&mut m); }
pub fn __poll_flat_pure() { c.r[0] = m.read(); }
pub fn helper() { 0 }
''')
        by_name = {row['name']: row for row in rows}
        self.assertTrue(by_name['pure']['t3b'])
        self.assertFalse(by_name['polled']['t3a'])
        self.assertEqual(by_name['borrowed']['remaining'], 'memory')
        self.assertFalse(by_name['lifted']['direct'])
        self.assertEqual(summary(rows), dict(functions=4, direct=3, t3a=2, t3b=1))
        self.assertEqual(areas['code_sys_math'], [4, 3, 2, 1])

    def test_next_function_comments_do_not_leak(self):
        rows, _ = self.audit('''pub fn pure() { 1 }
/// calls c and m
pub fn polled() { c.r[0] = 1; }
''')
        self.assertTrue(rows[0]['t3b'])
        self.assertFalse(rows[1]['t3a'])

    def test_duplicate_and_incomplete_functions_fail(self):
        with self.assertRaisesRegex(ValueError, 'duplicate direct'):
            self.audit('pub fn pure() {}\npub fn pure() {}')
        with self.assertRaisesRegex(ValueError, 'unclosed'):
            self.audit('pub fn pure() {')


if __name__ == '__main__':
    unittest.main()
