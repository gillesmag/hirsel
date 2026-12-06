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
                  '    let a = Group::decode(bytes, &DecodeBudget::built().debit());\n'
                  '    // unbounded-ok: decodes the bytes encoded just above\n'
                  '    let b = Group::decode(bytes, &DecodeBudget::built().debit());\n'
                  '    let c = read_optional(&path, u64::MAX)?;\n'
                  '    let d = Group::decode(bytes, &limits::local_budget().debit());\n'
                  '    let e = Group::decode(bytes, &DecodeBudget::fixture().debit());\n'
                  '}\n')
        found = [line for _, line, _, _ in check_bug_classes.unbounded_violations('crates/x/src/y.rs', source)]
        self.assertEqual(found, [2, 5, 6, 7])

    def test_each_budget_stands_only_on_its_listed_paths(self):
        source = ('pub(crate) fn local_budget() -> DecodeBudget {\n'
                  '    budget(&local_admission_limits(), None)\n'
                  '}\n'
                  'fn f(bytes: &[u8]) {\n'
                  '    let a = Group::decode(bytes, &limits::local_budget().debit());\n'
                  '    let b = Group::decode(bytes, &DecodeBudget::built().debit());\n'
                  '    let c = Group::decode(bytes, &DecodeBudget::fixture().debit());\n'
                  '}\n')
        found = [line for _, line, _, _ in check_bug_classes.unbounded_violations(
            'crates/hirsel-core-driver/src/place_members.rs', source)]
        self.assertEqual(found, [6, 7])

    def test_place_never_waits_on_a_child_inbox(self):
        source = ('fn f(seed: PlaceLoopSeed) {\n'
                  '    // wake-only: the child reads the order cell every turn\n'
                  '    let _ = channel.try_send(head_to, HeadWake)\n'
                  '    let _ = channel.send(serve_to, ServeWake) // channel.send(head_to, x)\n'
                  '    result.unwrap(channel.send(\n'
                  '        seed.head_to,\n'
                  '        CheckHeadIdle,\n'
                  '    ))\n'
                  '}\n')
        found = [(line, key) for _, line, _, key in check_bug_classes.child_send_violations('p.hirsel', source)]
        self.assertEqual(found, [(4, 'channel.send(serve_to'), (5, 'channel.send(head_to')])

    def test_sigpipe_is_set_only_in_a_child_before_exec(self):
        source = ('fn run() {\n'
                  '    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };\n'
                  '    unsafe {\n'
                  '        command.pre_exec(|| {\n'
                  '            libc::signal(libc::SIGPIPE, libc::SIG_DFL);\n'
                  '            Ok(())\n'
                  '        });\n'
                  '    }\n'
                  '}\n')
        found = [(line, key) for _, line, _, key in check_bug_classes.sigpipe_violations('crates/x/src/y.rs', source)]
        self.assertEqual(found, [(2, 'libc::signal(libc::SIGPIPE, libc::SIG_DFL)')])


if __name__ == '__main__':
    unittest.main()
