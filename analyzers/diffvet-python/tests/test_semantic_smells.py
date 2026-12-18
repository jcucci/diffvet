"""Hunk-scoped semantic smell tests: type/None hazards, swallowed exceptions, unused symbols."""

from __future__ import annotations

from pathlib import Path
import unittest

from diffvet_python.analyzer import analyze_request
from diffvet_python.protocol import AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest

FIXTURE_ROOT = Path(__file__).resolve().parent.parent / "fixtures" / "sample_project"


def _analyze_code(
    rel_path: str,
    after: str,
    *,
    added_lines: tuple[int, ...],
    before: str = "",
    hunk_start: int = 1,
    hunk_count: int = 100,
    options: dict | None = None,
):
    opts = {"backend": "none", "ruff": False, "hunk_scoped": True, "strict_optional": True}
    if options:
        opts.update(options)
    req = AnalyzeRequest(
        protocol_version=1,
        analyzer="python",
        repo_root=str(FIXTURE_ROOT),
        source_label="working tree",
        options=opts,
        files=(
            AnalyzeFileRequest(
                path=rel_path,
                status="modified" if before else "added",
                hunks=(
                    AnalyzeHunkRequest(
                        hunk_id="hunk-smell-1",
                        old_start=hunk_start,
                        old_count=hunk_count if before else 0,
                        new_start=hunk_start,
                        new_count=hunk_count,
                        added_lines=added_lines,
                    ),
                ),
                before_content=before or None,
                after_content=after,
            ),
        ),
    )
    return analyze_request(req)


class TestSemanticSmells(unittest.TestCase):
    def test_optional_none_dereference_local_and_cross_module(self) -> None:
        code = (
            "from shop.models import Customer, find_customer\n"
            "\n"
            "def unsafe_direct(customer_id: str) -> str:\n"
            "    customer = find_customer(customer_id)\n"
            "    return customer.email\n"
            "\n"
            "def unsafe_param(customer: Customer | None) -> str:\n"
            "    return customer.email\n"
            "\n"
            "def safe_early_return(customer_id: str) -> str:\n"
            "    customer = find_customer(customer_id)\n"
            "    if customer is None:\n"
            "        return ''\n"
            "    return customer.email\n"
            "\n"
            "def safe_guarded_branch(customer: Customer | None) -> str:\n"
            "    if customer is not None:\n"
            "        return customer.email\n"
            "    return ''\n"
            "\n"
            "def safe_ternary(customer: Customer | None) -> str:\n"
            "    return customer.email if customer is not None else ''\n"
            "\n"
            "def safe_or_guard(a: Customer | None, b: Customer | None) -> str:\n"
            "    if a is None or b is None:\n"
            "        return ''\n"
            "    return a.email + b.email\n"
            "\n"
            "def safe_isinstance_guard(raw: dict[str, str] | None) -> str:\n"
            "    if not isinstance(raw, dict):\n"
            "        return ''\n"
            "    return raw.get('k', '')\n"
        )
        res = _analyze_code(
            "src/shop/notifications.py",
            code,
            added_lines=tuple(range(1, 40)),
        )
        union_attrs = [f for f in res.findings if f.rule_id == "python.union-attr"]
        flagged_lines = [f.line_start for f in union_attrs]
        self.assertEqual(flagged_lines, [5, 8])
        self.assertTrue(all(f.severity == "error" for f in union_attrs))

    def test_hunk_scoping_suppresses_preexisting_none_hazard_outside_hunk(self) -> None:
        code = (
            "from shop.models import find_customer\n"
            "\n"
            "def untouched_legacy(uid: str) -> str:\n"
            "    c = find_customer(uid)\n"
            "    return c.email\n"
            "\n"
            "def newly_added(uid: str) -> str:\n"
            "    c = find_customer(uid)\n"
            "    return c.email\n"
        )
        # Only lines 7-9 are in the changed hunk.
        res = _analyze_code(
            "src/shop/notifications.py",
            code,
            before=code,
            added_lines=(7, 8, 9),
            hunk_start=7,
            hunk_count=3,
        )
        union_attrs = [f for f in res.findings if f.rule_id == "python.union-attr"]
        self.assertEqual([f.line_start for f in union_attrs], [9])

    def test_arg_type_return_value_and_missing_attribute_hazards(self) -> None:
        code = (
            "from shop.models import Customer\n"
            "from shop.orders import create_order\n"
            "\n"
            "def bad_calls() -> str:\n"
            "    create_order('c1', 'not_an_int')\n"
            "    create_order('c1')\n"
            "    create_order('c1', 100, bogus=True)\n"
            "    c = Customer('c1', 'a@b.com')\n"
            "    _ = c.nonexistent_field\n"
            "    return None\n"
            "\n"
            "def good_numeric_subtyping() -> float:\n"
            "    return 42\n"
        )
        res = _analyze_code(
            "src/shop/bad_client.py",
            code,
            added_lines=tuple(range(1, 15)),
        )
        by_line = {(f.line_start, f.rule_id): f for f in res.findings}
        self.assertIn((5, "python.arg-type"), by_line)
        self.assertIn((6, "python.arg-type"), by_line)
        self.assertIn((7, "python.arg-type"), by_line)
        self.assertIn((9, "python.type-hazard"), by_line)
        self.assertIn((10, "python.return-value"), by_line)
        # `int` returned for `float` is valid; line 13 must NOT be flagged.
        self.assertFalse(any(f.line_start == 13 for f in res.findings))

    def test_swallowed_exception_resolves_local_and_imported_aliases_and_subclasses(self) -> None:
        code = (
            "import logging\n"
            "from shop.errors import AppError, BroadErrors, PaymentDeclinedError\n"
            "\n"
            "logger = logging.getLogger(__name__)\n"
            "LocalCatchAll = Exception\n"
            "\n"
            "def swallow_imported_alias() -> dict[str, str]:\n"
            "    try:\n"
            "        return {'ok': '1'}\n"
            "    except AppError:\n"
            "        return {}\n"
            "\n"
            "def swallow_tuple_alias() -> None:\n"
            "    try:\n"
            "        pass\n"
            "    except BroadErrors:\n"
            "        pass\n"
            "\n"
            "def swallow_local_alias() -> list[str]:\n"
            "    try:\n"
            "        return ['a']\n"
            "    except LocalCatchAll:\n"
            "        return []\n"
            "\n"
            "def swallow_project_subclass() -> bool:\n"
            "    try:\n"
            "        return True\n"
            "    except PaymentDeclinedError:\n"
            "        return False\n"
            "\n"
            "def properly_logged() -> bool:\n"
            "    try:\n"
            "        return True\n"
            "    except AppError:\n"
            "        logger.exception('failed')\n"
            "        return False\n"
            "\n"
            "def properly_reraised() -> bool:\n"
            "    try:\n"
            "        return True\n"
            "    except PaymentDeclinedError:\n"
            "        raise\n"
            "\n"
            "def narrow_stdlib_lookup(d: dict[str, str]) -> str | None:\n"
            "    try:\n"
            "        return d['k']\n"
            "    except KeyError:\n"
            "        return None\n"
        )
        res = _analyze_code(
            "src/shop/handlers.py",
            code,
            added_lines=tuple(range(1, 50)),
        )
        swallowed = [f for f in res.findings if f.rule_id == "python.swallowed-exception"]
        flagged_lines = [f.line_start for f in swallowed]
        self.assertEqual(flagged_lines, [10, 16, 22, 28])
        # Verify semantic chain appears in explanation
        self.assertIn("Exception", swallowed[0].explanation)
        self.assertIn("BillingError", swallowed[3].explanation)

    def test_unused_private_helpers_dead_locals_and_unreachable_branches(self) -> None:
        code = (
            "from __future__ import annotations\n"
            "import json\n"
            "from typing import TYPE_CHECKING\n"
            "\n"
            "if TYPE_CHECKING:\n"
            "    from shop.models import Customer\n"
            "\n"
            "def _preexisting_dead() -> int:\n"
            "    return 0\n"
            "\n"
            "def _newly_added_unused_helper() -> int:\n"
            "    return 1\n"
            "\n"
            "def _used_helper() -> int:\n"
            "    return 2\n"
            "\n"
            "def process(flag: bool) -> int:\n"
            "    stale_local = 99\n"
            "    _ignored = 100\n"
            "    if False:\n"
            "        return -1\n"
            "    result = _used_helper()\n"
            "    return result\n"
            "    unreachable_after_return = 5\n"
        )
        # Lines 2, 11-24 are added; line 8 (`_preexisting_dead`) is NOT added.
        res = _analyze_code(
            "src/shop/cleanup.py",
            code,
            before=code,
            added_lines=(2, *range(11, 25)),
            hunk_start=1,
            hunk_count=25,
        )
        unused = [f for f in res.findings if f.rule_id == "python.unused-symbol"]
        titles_by_line = {f.line_start: f.title for f in unused}

        self.assertIn(2, titles_by_line)  # unused import `json`
        self.assertNotIn(1, titles_by_line)  # `__future__` allowed
        self.assertNotIn(6, titles_by_line)  # `TYPE_CHECKING` allowed
        self.assertNotIn(8, titles_by_line)  # pre-existing helper outside added lines
        self.assertIn(11, titles_by_line)  # `_newly_added_unused_helper`
        self.assertNotIn(14, titles_by_line)  # `_used_helper` is called
        self.assertIn(18, titles_by_line)  # `stale_local`
        self.assertNotIn(19, titles_by_line)  # `_ignored` starts with `_`
        self.assertIn(21, titles_by_line)  # `if False:` unreachable branch
        self.assertIn(24, titles_by_line)  # statement after `return`

    def test_nested_generator_does_not_suppress_outer_return_check_and_match_works(self) -> None:
        code = (
            "def outer(code: int) -> str:\n"
            "    def _inner_gen():\n"
            "        yield 1\n"
            "    match code:\n"
            "        case 1:\n"
            "            dead_in_case = 123\n"
            "            return None\n"
            "            after_case_ret = 456\n"
            "        case _:\n"
            "            return 'ok'\n"
            "    return str(list(_inner_gen()))\n"
        )
        res = _analyze_code(
            "src/shop/match_demo.py",
            code,
            added_lines=tuple(range(1, 12)),
        )
        by_line_rule = {(f.line_start, f.rule_id) for f in res.findings}
        self.assertIn((7, "python.return-value"), by_line_rule)
        self.assertIn((6, "python.unused-symbol"), by_line_rule)
        self.assertIn((8, "python.unused-symbol"), by_line_rule)

    def test_dead_local_reassignment_on_added_line_is_caught(self) -> None:
        code = (
            "def f() -> int:\n"
            "    stale = 1\n"
            "    stale = 2\n"
            "    return 0\n"
        )
        # Only line 3 (reassignment) is added; line 2 was pre-existing.
        res = _analyze_code(
            "src/shop/reassign.py",
            code,
            before=code,
            added_lines=(3,),
            hunk_start=3,
            hunk_count=1,
        )
        unused = [f for f in res.findings if f.rule_id == "python.unused-symbol"]
        self.assertEqual([f.line_start for f in unused], [3])


if __name__ == "__main__":
    unittest.main()
