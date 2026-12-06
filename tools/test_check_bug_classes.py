"""Seeded sources for the bug-class check. Run with python3 tools/test_check_bug_classes.py."""

import unittest

import check_bug_classes


class BugClasses(unittest.TestCase):
    def test_discarded_try_send_needs_a_reason(self):
        source = ('fn f(to: Sender[()], wake: Sender[()]) {\n'
                  '    let _ = channel.try_send(to, Done)\n'
                  '    // wake-only: a pending wake already wakes the owner\n'
                  '    let _ = channel.try_send(wake, ())\n'
                  '}\n')
        found = list(check_bug_classes.try_send_violations('core/std/x.hirsel', source))
        self.assertEqual(found, [('core/std/x.hirsel', 2, 'try-send-drop', 'channel.try_send(to, Done)')])

    def test_unbounded_read_needs_a_reason(self):
        source = ('fn f(bytes: &[u8]) {\n'
                  '    let a = Group::decode(bytes, &Debit::unlimited());\n'
                  '    // unbounded-ok: decodes the bytes encoded just above\n'
                  '    let b = Group::decode(bytes, &Debit::unlimited());\n'
                  '    let c = read_optional(&path, u64::MAX)?;\n'
                  '}\n')
        found = [line for _, line, _, _ in check_bug_classes.unbounded_violations('crates/x/src/y.rs', source)]
        self.assertEqual(found, [2, 5])


if __name__ == '__main__':
    unittest.main()
