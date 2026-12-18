"""Public API signature drift & cross-module caller blast-radius tests."""

from __future__ import annotations

from pathlib import Path
import unittest

from diffvet_python.analyzer import analyze_request
from diffvet_python.protocol import AnalyzeFileRequest, AnalyzeHunkRequest, AnalyzeRequest

FIXTURE_ROOT = Path(__file__).resolve().parent.parent / "fixtures" / "sample_project"


def _read_fixture(rel: str) -> str:
    return (FIXTURE_ROOT / rel).read_text(encoding="utf-8")


def _analyze_single_edit(
    rel_path: str,
    before: str,
    after: str | None,
    *,
    status: str = "modified",
    added_lines: tuple[int, ...] = (),
    removed_lines: tuple[int, ...] = (),
    new_start: int = 1,
    new_count: int = 30,
    old_start: int = 1,
    old_count: int = 30,
):
    req = AnalyzeRequest(
        protocol_version=1,
        analyzer="python",
        repo_root=str(FIXTURE_ROOT),
        source_label="staged",
        options={"backend": "none", "ruff": False, "caller_impact": True},
        files=(
            AnalyzeFileRequest(
                path=rel_path,
                status=status,
                hunks=(
                    AnalyzeHunkRequest(
                        hunk_id="hunk-api-1",
                        old_start=old_start,
                        old_count=old_count,
                        new_start=new_start,
                        new_count=new_count,
                        added_lines=added_lines,
                        removed_lines=removed_lines,
                    ),
                ),
                before_content=before,
                after_content=after,
            ),
        ),
    )
    return analyze_request(req)


class TestApiBreakingAndCallers(unittest.TestCase):
    def test_renamed_param_and_removed_default_reports_cross_module_callers(self) -> None:
        before = _read_fixture("src/shop/orders.py")
        after = before.replace(
            'def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:',
            "def create_order(cust_id: str, amount_cents: int, currency: str) -> str:",
        )
        res = _analyze_single_edit(
            "src/shop/orders.py",
            before,
            after,
            added_lines=(8,),
            removed_lines=(8,),
            new_start=7,
            new_count=4,
            old_start=7,
            old_count=4,
        )

        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        finding = api_findings[0]
        self.assertEqual(finding.severity, "error")
        self.assertEqual(finding.category, "contract")
        self.assertEqual(finding.hunk_id, "hunk-api-1")
        self.assertIn("renamed", finding.explanation)
        self.assertIn("default value", finding.explanation)

        impact_meta = [m for m in res.metadata if m.kind == "public_api_impact"]
        self.assertEqual(len(impact_meta), 1)
        meta = impact_meta[0]
        self.assertTrue(meta.breaking)
        self.assertEqual(meta.symbol, "shop.orders.create_order")
        # Called in both checkout.py (direct import) and reporting.py (re-exported alias `make_order`)!
        self.assertEqual(meta.caller_count, 2)
        self.assertTrue(any(c.startswith("src/shop/checkout.py:L") for c in meta.callers))
        self.assertTrue(any(c.startswith("src/shop/reporting.py:L") for c in meta.callers))

        # Verify working-tree fixture file on disk was NOT mutated.
        self.assertEqual(_read_fixture("src/shop/orders.py"), before)

    def test_method_signature_break_finds_instance_callers_across_modules(self) -> None:
        before = _read_fixture("src/shop/orders.py")
        after = before.replace(
            "def submit(self, order_id: str, retries: int = 3) -> bool:",
            "def submit(self, order_id: str, retries: int = 1, priority: int = 0) -> bool:",
        )
        res = _analyze_single_edit(
            "src/shop/orders.py",
            before,
            after,
            added_lines=(20,),
            removed_lines=(20,),
            new_start=19,
            new_count=4,
            old_start=19,
            old_count=4,
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        self.assertIn("default value for `retries` changed", api_findings[0].explanation)
        self.assertEqual(api_findings[0].symbol, "shop.orders.OrderService.submit")

        meta = res.metadata[0]
        self.assertEqual(meta.caller_count, 2)
        self.assertTrue(any(c.startswith("src/shop/checkout.py:L") for c in meta.callers))
        self.assertTrue(any(c.startswith("src/shop/reporting.py:L") for c in meta.callers))

    def test_removed_all_export_flagged_with_callers(self) -> None:
        before = _read_fixture("src/shop/orders.py")
        after = before.replace(
            '__all__ = ["OrderService", "create_order", "format_receipt"]',
            '__all__ = ["OrderService", "create_order"]',
        )
        res = _analyze_single_edit(
            "src/shop/orders.py",
            before,
            after,
            added_lines=(5,),
            removed_lines=(5,),
            new_start=4,
            new_count=3,
            old_start=4,
            old_count=3,
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        self.assertIn("format_receipt", api_findings[0].title)
        self.assertIn("__all__", api_findings[0].title)
        self.assertEqual(res.metadata[0].caller_count, 1)
        self.assertTrue(
            any(c.startswith("src/shop/reporting.py:L") for c in res.metadata[0].callers)
        )

    def test_narrowed_param_type_and_widened_return_type_detected(self) -> None:
        before = (
            "from typing import Optional\n\n"
            "def parse_id(raw: int | str) -> int:\n"
            "    return int(raw)\n"
        )
        after = (
            "from typing import Optional\n\n"
            "def parse_id(raw: int) -> Optional[int]:\n"
            "    return int(raw)\n"
        )
        res = _analyze_single_edit(
            "src/shop/parser.py",
            before,
            after,
            added_lines=(3,),
            removed_lines=(3,),
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        self.assertIn("narrowed/changed", api_findings[0].explanation)
        self.assertIn("return type changed", api_findings[0].explanation)

    def test_dataclass_required_field_added_is_breaking(self) -> None:
        before = _read_fixture("src/shop/models.py")
        # Put new required field before defaulted one so it's valid Python dataclass syntax.
        after = before.replace(
            "    email: str\n",
            "    email: str\n    region: str\n",
        )
        res = _analyze_single_edit(
            "src/shop/models.py",
            before,
            after,
            added_lines=(11,),
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        self.assertIn("region", api_findings[0].explanation)

    def test_deleted_module_reports_removed_exports(self) -> None:
        before = _read_fixture("src/shop/orders.py")
        res = _analyze_single_edit(
            "src/shop/orders.py",
            before,
            None,
            status="deleted",
            removed_lines=(8, 12, 16),
            new_start=0,
            new_count=0,
            old_start=1,
            old_count=22,
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        symbols = {f.symbol for f in api_findings}
        self.assertIn("shop.orders.create_order", symbols)
        self.assertIn("shop.orders.OrderService", symbols)
        create_meta = next(
            m for m in res.metadata if m.symbol == "shop.orders.create_order"
        )
        self.assertGreaterEqual(create_meta.caller_count or 0, 2)

    def test_backwards_compatible_and_formatting_only_edits_produce_no_api_break(self) -> None:
        before = (
            "from typing import Optional\n\n"
            "def fetch(user_id: int) -> Optional[str]:\n"
            "    return str(user_id)\n\n"
            "def _private_helper(x: int) -> int:\n"
            "    return x\n"
        )
        # Formatting rewrap, Optional[str] -> str (narrowed return), widened param int -> int | str,
        # added optional param with default, and changed private helper signature.
        after = (
            "def fetch(\n"
            "    user_id: int | str,\n"
            "    timeout: float = 5.0,\n"
            ") -> str:\n"
            "    return str(user_id)\n\n"
            "def _private_helper(y: str) -> str:\n"
            "    return y\n"
        )
        res = _analyze_single_edit(
            "src/shop/compat.py",
            before,
            after,
            added_lines=(1, 2, 3, 4, 7),
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(api_findings, [])

    def test_test_files_do_not_emit_api_breaking_changes_by_default(self) -> None:
        before = "def helper_fixture(x: int) -> int:\n    return x\n"
        after = "def helper_fixture(y: str) -> str:\n    return y\n"
        res = _analyze_single_edit(
            "tests/test_orders.py",
            before,
            after,
            added_lines=(1,),
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(api_findings, [])

    def test_async_flip_and_removed_method_are_breaking(self) -> None:
        before = _read_fixture("src/shop/orders.py")
        after = before.replace(
            'def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:',
            'async def create_order(customer_id: str, amount_cents: int, currency: str = "USD") -> str:',
        ).replace(
            "    def submit(self, order_id: str, retries: int = 3) -> bool:\n"
            "        return bool(order_id) and retries >= 0\n",
            "",
        )
        res = _analyze_single_edit(
            "src/shop/orders.py",
            before,
            after,
            added_lines=(8,),
            removed_lines=(8, 20, 21),
        )
        by_symbol = {
            f.symbol: f
            for f in res.findings
            if f.rule_id == "python.api-breaking-change"
        }
        self.assertIn("shop.orders.create_order", by_symbol)
        self.assertIn("async def", by_symbol["shop.orders.create_order"].explanation)
        self.assertIn("shop.orders.OrderService.submit", by_symbol)
        self.assertIn("Removed public method", by_symbol["shop.orders.OrderService.submit"].title)

    def test_pyi_stub_overload_only_breaking_change_detected_on_second_overload(self) -> None:
        before = (
            "from typing import overload\n\n"
            "@overload\n"
            "def parse(x: int) -> int: ...\n"
            "@overload\n"
            "def parse(x: str, strict: bool = False) -> str: ...\n"
        )
        after = (
            "from typing import overload\n\n"
            "@overload\n"
            "def parse(x: int) -> int: ...\n"
            "@overload\n"
            "def parse(x: str, strict: bool) -> str: ...\n"
        )
        res = _analyze_single_edit(
            "src/shop/stubs.pyi",
            before,
            after,
            added_lines=(6,),
            removed_lines=(6,),
        )
        api_findings = [
            f for f in res.findings if f.rule_id == "python.api-breaking-change"
        ]
        self.assertEqual(len(api_findings), 1)
        self.assertIn("Overload #2", api_findings[0].explanation)
        self.assertIn("default value", api_findings[0].explanation)

        # Adding a 3rd overload is backwards-compatible -> no breaking change.
        after_compat = before + "@overload\ndef parse(x: bytes) -> bytes: ...\n"
        res_compat = _analyze_single_edit(
            "src/shop/stubs.pyi",
            before,
            after_compat,
            added_lines=(7, 8),
        )
        self.assertEqual(
            [f for f in res_compat.findings if f.rule_id == "python.api-breaking-change"],
            [],
        )


if __name__ == "__main__":
    unittest.main()
