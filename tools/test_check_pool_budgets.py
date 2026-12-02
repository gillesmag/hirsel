"""Seeded sources for the pool budget check. Run with python3 tools/test_check_pool_budgets.py."""

import unittest

import check_pool_budgets


REQUESTS = {'board_peer_build': {'cpu_count': 2, 'memory_kb': 5046272}}


def rules(source):
    return sorted((rule, name) for _, rule, name in check_pool_budgets.source_violations(source, REQUESTS))


class PoolBudgets(unittest.TestCase):
    def test_literal_and_undeclared_budgets_are_red(self):
        # 147f2959 refreshed action-sizes.json, the (2, 5046272) row went away, and
        # board_kits.bzl's literal budget stopped configuring (perf dispatches 1624, 1625).
        red = {
            'board kit literal': ('_BUILD = budget_constraint("pool_2_5046272")', [('literal-budget', 'pool_2_5046272')]),
            'label': ('exec_compatible_with = ["//tools/buck2:pool_4_4194304"]', [('literal-budget', 'pool_4_4194304')]),
            'class': ('x = "root//tools/buck2:pool_1_3735552_fast"', [('literal-budget', 'pool_1_3735552')]),
            'test budget': ('budget_constraint("pool_test_2_2097152")', [('literal-budget', 'pool_test_2_2097152')]),
            'generator': ("exec_compatible_with=Raw('[special_budget(\"board_gone\")]')", [('undeclared-request', 'board_gone')]),
            'product': ('_product_rule(attrs, "toolchain_gone")', [('undeclared-request', 'toolchain_gone')]),
            'subscript': ("SPECIAL_REQUESTS['clippy']", [('undeclared-request', 'clippy')]),
        }
        for name, (source, expected) in red.items():
            with self.subTest(name):
                self.assertEqual(rules(source), expected)

    def test_generated_budgets_are_green(self):
        green = [
            '_BUILD = special_budget("board_peer_build")',
            'request = SPECIAL_REQUESTS.get("board_" + name.replace("-", "_"))',
            'exec_compatible_with = [default_budget(), budget_constraint("host")]',
            'budget_constraint(pool_budget_name(*compile_request("dev", name)))',
            'name = "pool_{}_{}".format(cpu, memory_kb)',
        ]
        for source in green:
            with self.subTest(source):
                self.assertEqual(rules(source), [])


if __name__ == '__main__':
    unittest.main()
