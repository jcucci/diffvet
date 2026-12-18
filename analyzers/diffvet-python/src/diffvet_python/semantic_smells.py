"""Built-in review-focused Python semantic smells (hunk-scoped AST + cross-module index).

Always runs regardless of whether an external type checker (`ty`/`pyright`/`mypy`) is
installed, providing:
1. Type & Optional/None hazards (`python.union-attr`, `python.arg-type`,
   `python.return-value`, `python.type-hazard`)
2. Semantic swallowed exceptions (`python.swallowed-exception`) resolving exception aliases
   and project exception subclasses across modules
3. Newly introduced unused private helpers, dead local variables, unused imports, and
   unreachable branches (`python.unused-symbol`)
"""

from __future__ import annotations

import ast
from collections.abc import Callable
from dataclasses import dataclass

from diffvet_python.hunks import HunkSpanIndex
from diffvet_python.protocol import AnalyzerOptions, SidecarFinding, format_rule_id
from diffvet_python.workspace_index import (
    ClassSummary,
    FunctionSummary,
    ModuleInfo,
    WorkspaceIndex,
    annotation_to_str,
)

_PRIMITIVE_TYPES = frozenset(
    {"int", "str", "float", "bool", "bytes", "list", "dict", "set", "tuple", "None"}
)
_TRY_STAR_TYPE: type[ast.stmt] | None = getattr(ast, "TryStar", None)

_LOG_RECEIVER_NAMES = frozenset({"logger", "logging", "log", "structlog", "sentry_sdk"})
_LOG_METHOD_NAMES = frozenset(
    {
        "debug",
        "info",
        "warning",
        "warn",
        "error",
        "exception",
        "critical",
        "fatal",
        "capture_exception",
        "capture_message",
        "report_error",
        "record_exception",
        "print_exc",
        "format_exc",
    }
)


def detect_semantic_smells(
    rel_path: str,
    tree: ast.Module,
    hunks: HunkSpanIndex,
    index: WorkspaceIndex,
    options: AnalyzerOptions,
    rule_prefix: str,
) -> list[SidecarFinding]:
    """Run all built-in Python semantic smell passes for a single changed file."""
    findings: list[SidecarFinding] = []
    findings.extend(
        _detect_type_hazards(rel_path, tree, hunks, index, options, rule_prefix)
    )
    findings.extend(
        _detect_swallowed_exceptions(rel_path, tree, hunks, index, options, rule_prefix)
    )
    findings.extend(
        _detect_unused_symbols(rel_path, tree, hunks, options, rule_prefix)
    )
    return findings


# ===========================================================================
# 1. Type & Optional/None Hazards (`union-attr`, `arg-type`, `return-value`, `type-hazard`)
# ===========================================================================


@dataclass(frozen=True)
class _TypeVal:
    """Lightweight inferred type for a variable or expression."""

    members: frozenset[str]  # e.g. {"User", "None"} or {"int"}

    @property
    def is_nullable(self) -> bool:
        return "None" in self.members

    @property
    def is_only_none(self) -> bool:
        return self.members == frozenset({"None"})

    @property
    def is_any(self) -> bool:
        return not self.members or "Any" in self.members

    def without_none(self) -> _TypeVal:
        return _TypeVal(frozenset(m for m in self.members if m != "None"))

    def format(self) -> str:
        if not self.members:
            return "Any"
        ordered = sorted(self.members, key=lambda m: (m == "None", m))
        return " | ".join(ordered)


_ANY_TYPE = _TypeVal(frozenset({"Any"}))
_NONE_TYPE = _TypeVal(frozenset({"None"}))


def _parse_type_str(type_str: str | None) -> _TypeVal:
    if not type_str:
        return _ANY_TYPE
    cleaned = type_str.strip()
    if not cleaned:
        return _ANY_TYPE
    try:
        expr = ast.parse(cleaned, mode="eval").body
    except SyntaxError:
        return _TypeVal(frozenset({cleaned}))
    return _TypeVal(frozenset(_extract_type_members(expr)))


def _extract_type_members(node: ast.expr) -> set[str]:
    if isinstance(node, ast.Constant):
        if node.value is None:
            return {"None"}
        if isinstance(node.value, str):
            try:
                parsed = ast.parse(node.value, mode="eval").body
                return _extract_type_members(parsed)
            except SyntaxError:
                return {node.value.strip()}
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        return _extract_type_members(node.left) | _extract_type_members(node.right)
    if isinstance(node, ast.Subscript):
        base = _dotted_name(node.value) or ""
        short = base.rsplit(".", 1)[-1]
        if short == "Optional":
            return _extract_type_members(node.slice) | {"None"}
        if short == "Union":
            if isinstance(node.slice, ast.Tuple):
                out: set[str] = set()
                for elt in node.slice.elts:
                    out |= _extract_type_members(elt)
                return out
            return _extract_type_members(node.slice)
        if short == "Annotated":
            if isinstance(node.slice, ast.Tuple) and node.slice.elts:
                return _extract_type_members(node.slice.elts[0])
            return _extract_type_members(node.slice)
        alias = {
            "List": "list",
            "Dict": "dict",
            "Set": "set",
            "Tuple": "tuple",
            "Sequence": "list",
            "Mapping": "dict",
        }
        return {alias.get(short, short)}
    dotted = _dotted_name(node)
    if dotted:
        short = dotted.rsplit(".", 1)[-1]
        if short == "Any":
            return {"Any"}
        return {short}
    return {"Any"}


def _is_type_compatible(actual: _TypeVal, expected: _TypeVal) -> bool:
    """Return True if `actual` is compatible with `expected` (conservative, avoids false positives)."""
    if actual.is_any or expected.is_any:
        return True
    if actual.is_nullable and not expected.is_nullable:
        return False
    # Check each concrete member of `actual`.
    for member in actual.members:
        if member == "None":
            if "None" not in expected.members:
                return False
            continue
        if member in expected.members:
            continue
        # Python numeric/bool subtyping: bool <: int <: float
        if member == "bool" and ("int" in expected.members or "float" in expected.members):
            continue
        if member == "int" and "float" in expected.members:
            continue
        # Only flag incompatible concrete types when both sides are known primitives
        # (avoids false positives on custom subclass relationships we haven't traced).
        if member in _PRIMITIVE_TYPES and all(
            e in _PRIMITIVE_TYPES for e in expected.members
        ):
            return False
    return True


def _detect_type_hazards(
    rel_path: str,
    tree: ast.Module,
    hunks: HunkSpanIndex,
    index: WorkspaceIndex,
    options: AnalyzerOptions,
    rule_prefix: str,
) -> list[SidecarFinding]:
    mod = index.get_module(rel_path)
    checker = _TypeHazardChecker(
        rel_path=rel_path,
        mod=mod,
        hunks=hunks,
        index=index,
        options=options,
        rule_prefix=rule_prefix,
    )
    checker.check_module(tree)
    return checker.findings


class _TypeHazardChecker:
    def __init__(
        self,
        *,
        rel_path: str,
        mod: ModuleInfo | None,
        hunks: HunkSpanIndex,
        index: WorkspaceIndex,
        options: AnalyzerOptions,
        rule_prefix: str,
    ) -> None:
        self.rel_path = rel_path
        self.mod = mod
        self.hunks = hunks
        self.index = index
        self.options = options
        self.rule_prefix = rule_prefix
        self.findings: list[SidecarFinding] = []

    def _in_scope(self, line: int) -> bool:
        if not self.options.hunk_scoped or self.hunks.is_empty():
            return True
        return self.hunks.overlaps_added_lines(line, line)

    def _emit(
        self,
        *,
        suffix: str,
        severity: str,
        line: int,
        title: str,
        explanation: str,
        hint: str,
        symbol: str | None = None,
    ) -> None:
        if not self._in_scope(line):
            return
        self.findings.append(
            SidecarFinding(
                rule_id=format_rule_id(self.rule_prefix, suffix),
                severity=severity,
                path=self.rel_path,
                line_start=line,
                line_end=line,
                title=title,
                explanation=explanation,
                remediation_hint=hint,
                hunk_id=self.hunks.find_hunk_id_for_new_span(line, line),
                category="reliability",
                symbol=symbol,
            )
        )

    def check_module(self, tree: ast.Module) -> None:
        env: dict[str, _TypeVal] = {}
        self._check_block(tree.body, env, return_expected=None, current_class=None, is_generator=False)

    def _check_function(
        self,
        fn: ast.FunctionDef | ast.AsyncFunctionDef,
        current_class: ClassSummary | None,
    ) -> None:
        env: dict[str, _TypeVal] = {}
        pos_args = list(fn.args.posonlyargs) + list(fn.args.args)
        first_default = len(pos_args) - len(fn.args.defaults)

        for idx, arg in enumerate(pos_args):
            if idx == 0 and arg.arg == "self" and current_class is not None:
                env["self"] = _TypeVal(frozenset({current_class.name}))
                continue
            tv = _parse_type_str(annotation_to_str(arg.annotation))
            if idx >= first_default:
                default_node = fn.args.defaults[idx - first_default]
                if isinstance(default_node, ast.Constant) and default_node.value is None:
                    if not tv.is_any:
                        tv = _TypeVal(tv.members | {"None"})
                    elif arg.annotation is None:
                        tv = _NONE_TYPE
            env[arg.arg] = tv

        for arg, default_node in zip(fn.args.kwonlyargs, fn.args.kw_defaults):
            tv = _parse_type_str(annotation_to_str(arg.annotation))
            if (
                default_node is not None
                and isinstance(default_node, ast.Constant)
                and default_node.value is None
            ):
                if not tv.is_any:
                    tv = _TypeVal(tv.members | {"None"})
                elif arg.annotation is None:
                    tv = _NONE_TYPE
            env[arg.arg] = tv

        ret_ann_str = annotation_to_str(fn.returns)
        ret_expected = _parse_type_str(ret_ann_str) if ret_ann_str is not None else None
        is_gen = _function_contains_yield(fn)
        self._check_block(
            fn.body,
            env,
            return_expected=ret_expected,
            current_class=current_class,
            is_generator=is_gen,
        )

    def _check_block(
        self,
        stmts: list[ast.stmt],
        env: dict[str, _TypeVal],
        *,
        return_expected: _TypeVal | None,
        current_class: ClassSummary | None,
        is_generator: bool,
    ) -> None:
        for stmt in stmts:
            if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                self._check_function(stmt, current_class=current_class)
            elif isinstance(stmt, ast.ClassDef):
                cls_summary = self.mod.classes.get(stmt.name) if self.mod else None
                for body_stmt in stmt.body:
                    if isinstance(body_stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                        self._check_function(body_stmt, current_class=cls_summary)
            elif isinstance(stmt, ast.Assign):
                val_type = self._inspect_expr(stmt.value, env)
                for target in stmt.targets:
                    if isinstance(target, ast.Name):
                        env[target.id] = val_type
            elif isinstance(stmt, ast.AnnAssign):
                ann_type = _parse_type_str(annotation_to_str(stmt.annotation))
                if stmt.value is not None:
                    val_type = self._inspect_expr(stmt.value, env)
                    if isinstance(stmt.target, ast.Name):
                        if not ann_type.is_any:
                            env[stmt.target.id] = ann_type
                        else:
                            env[stmt.target.id] = val_type
                elif isinstance(stmt.target, ast.Name):
                    env[stmt.target.id] = ann_type
            elif isinstance(stmt, ast.Assert):
                self._inspect_expr(stmt.test, env)
                if stmt.msg is not None:
                    self._inspect_expr(stmt.msg, env)
                _apply_non_none_narrowing(env, _extract_non_none_guards(stmt.test))
            elif isinstance(stmt, ast.If):
                self._inspect_expr(stmt.test, env)
                non_none_in_then = _extract_non_none_guards(stmt.test)
                none_in_then = _extract_is_none_guards(stmt.test)

                then_env = dict(env)
                _apply_non_none_narrowing(then_env, non_none_in_then)

                else_env = dict(env)
                _apply_non_none_narrowing(else_env, none_in_then)

                self._check_block(
                    stmt.body,
                    then_env,
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
                self._check_block(
                    stmt.orelse,
                    else_env,
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )

                # Early-exit narrowing: `if x is None: return/raise` narrows `x` after the `if`.
                if _block_always_exits(stmt.body) and not stmt.orelse:
                    _apply_non_none_narrowing(env, none_in_then)
                else:
                    # Merge assignments from branches conservatively (union nullable if either branch sets None).
                    for name in set(then_env) | set(else_env):
                        if "." in name:
                            continue
                        t1 = then_env.get(name)
                        t2 = else_env.get(name)
                        if t1 and t2 and t1 != t2 and not t1.is_any and not t2.is_any:
                            env[name] = _TypeVal(t1.members | t2.members)
            elif isinstance(stmt, (ast.For, ast.AsyncFor)):
                self._inspect_expr(stmt.iter, env)
                body_env = dict(env)
                self._check_block(
                    stmt.body,
                    body_env,
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
                self._check_block(
                    stmt.orelse,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
            elif isinstance(stmt, ast.While):
                self._inspect_expr(stmt.test, env)
                body_env = dict(env)
                _apply_non_none_narrowing(body_env, _extract_non_none_guards(stmt.test))
                self._check_block(
                    stmt.body,
                    body_env,
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
                self._check_block(
                    stmt.orelse,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                for item in stmt.items:
                    self._inspect_expr(item.context_expr, env)
                self._check_block(
                    stmt.body,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
            elif isinstance(stmt, ast.Try) or (
                _TRY_STAR_TYPE is not None and isinstance(stmt, _TRY_STAR_TYPE)
            ):
                self._check_block(
                    stmt.body,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
                for handler in stmt.handlers:
                    self._check_block(
                        handler.body,
                        dict(env),
                        return_expected=return_expected,
                        current_class=current_class,
                        is_generator=is_generator,
                    )
                self._check_block(
                    stmt.orelse,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
                self._check_block(
                    stmt.finalbody,
                    dict(env),
                    return_expected=return_expected,
                    current_class=current_class,
                    is_generator=is_generator,
                )
            elif isinstance(stmt, ast.Match):
                self._inspect_expr(stmt.subject, env)
                for case in stmt.cases:
                    case_env = dict(env)
                    if case.guard is not None:
                        self._inspect_expr(case.guard, case_env)
                    self._check_block(
                        case.body,
                        case_env,
                        return_expected=return_expected,
                        current_class=current_class,
                        is_generator=is_generator,
                    )
            elif isinstance(stmt, ast.Return):
                ret_type = (
                    self._inspect_expr(stmt.value, env)
                    if stmt.value is not None
                    else _NONE_TYPE
                )
                if return_expected is not None and not is_generator:
                    self._check_return_compatibility(stmt, ret_type, return_expected)
            elif isinstance(stmt, ast.Expr):
                self._inspect_expr(stmt.value, env)
            elif isinstance(stmt, ast.AugAssign):
                self._inspect_expr(stmt.target, env)
                self._inspect_expr(stmt.value, env)
            elif isinstance(stmt, ast.Raise):
                if stmt.exc is not None:
                    self._inspect_expr(stmt.exc, env)
                if stmt.cause is not None:
                    self._inspect_expr(stmt.cause, env)

    def _check_return_compatibility(
        self,
        stmt: ast.Return,
        actual: _TypeVal,
        expected: _TypeVal,
    ) -> None:
        if expected.is_any or actual.is_any:
            return
        if not _is_type_compatible(actual, expected):
            self._emit(
                suffix="return-value",
                severity="warn",
                line=stmt.lineno,
                title=f"Incompatible return type `{actual.format()}` (expected `{expected.format()}`)",
                explanation=(
                    f"Return statement evaluates to `{actual.format()}`, which is incompatible "
                    f"with the function's declared return annotation `{expected.format()}`."
                ),
                hint="Return a value matching the declared return type or widen the return annotation.",
            )

    def _inspect_expr(self, node: ast.expr, env: dict[str, _TypeVal]) -> _TypeVal:
        if isinstance(node, ast.Constant):
            if node.value is None:
                return _NONE_TYPE
            if isinstance(node.value, bool):
                return _TypeVal(frozenset({"bool"}))
            if isinstance(node.value, int):
                return _TypeVal(frozenset({"int"}))
            if isinstance(node.value, float):
                return _TypeVal(frozenset({"float"}))
            if isinstance(node.value, str):
                return _TypeVal(frozenset({"str"}))
            if isinstance(node.value, bytes):
                return _TypeVal(frozenset({"bytes"}))
            return _ANY_TYPE

        if isinstance(node, ast.List):
            for elt in node.elts:
                self._inspect_expr(elt, env)
            return _TypeVal(frozenset({"list"}))
        if isinstance(node, ast.Dict):
            for k in node.keys:
                if k is not None:
                    self._inspect_expr(k, env)
            for v in node.values:
                self._inspect_expr(v, env)
            return _TypeVal(frozenset({"dict"}))
        if isinstance(node, ast.Set):
            for elt in node.elts:
                self._inspect_expr(elt, env)
            return _TypeVal(frozenset({"set"}))
        if isinstance(node, ast.Tuple):
            for elt in node.elts:
                self._inspect_expr(elt, env)
            return _TypeVal(frozenset({"tuple"}))
        if isinstance(node, ast.JoinedStr):
            for v in node.values:
                self._inspect_expr(v, env)
            return _TypeVal(frozenset({"str"}))
        if isinstance(node, ast.FormattedValue):
            self._inspect_expr(node.value, env)
            return _TypeVal(frozenset({"str"}))

        if isinstance(node, ast.Name):
            return env.get(node.id, _ANY_TYPE)

        if isinstance(node, ast.IfExp):
            self._inspect_expr(node.test, env)
            body_env = dict(env)
            _apply_non_none_narrowing(body_env, _extract_non_none_guards(node.test))
            else_env = dict(env)
            _apply_non_none_narrowing(else_env, _extract_is_none_guards(node.test))
            t1 = self._inspect_expr(node.body, body_env)
            t2 = self._inspect_expr(node.orelse, else_env)
            if t1.is_any or t2.is_any:
                return _ANY_TYPE
            return _TypeVal(t1.members | t2.members)

        if isinstance(node, ast.BoolOp):
            cur_env = dict(env)
            if isinstance(node.op, ast.And):
                last_type = _ANY_TYPE
                for val in node.values:
                    last_type = self._inspect_expr(val, cur_env)
                    _apply_non_none_narrowing(cur_env, _extract_non_none_guards(val))
                return last_type
            for val in node.values:
                self._inspect_expr(val, cur_env)
            return _ANY_TYPE

        if isinstance(node, ast.Attribute):
            full_dotted = _dotted_name(node)
            owner_type = self._inspect_expr(node.value, env)
            if self.options.strict_optional and owner_type.is_nullable:
                target_label = _expr_label(node.value)
                self._emit(
                    suffix="union-attr",
                    severity="error",
                    line=node.lineno,
                    title=f"Possible `None` attribute access `.{node.attr}` on `{target_label}`",
                    explanation=(
                        f"Expression `{target_label}` has type `{owner_type.format()}` and may be "
                        f"`None` when accessing `.{node.attr}` without a prior `None` check."
                    ),
                    hint=(
                        f"Guard against `None` (e.g. `if {target_label} is not None:`) before "
                        f"accessing `.{node.attr}`."
                    ),
                )
                return _ANY_TYPE

            if full_dotted and full_dotted in env:
                return env[full_dotted]

            # Check missing attribute on a known workspace class with no unknown bases.
            non_none = owner_type.without_none()
            if len(non_none.members) == 1:
                cls_name = next(iter(non_none.members))
                if cls_name not in _PRIMITIVE_TYPES and cls_name != "Any":
                    _, cls_info = self.index.resolve_class(self.rel_path, cls_name)
                    if cls_info is not None:
                        if node.attr in cls_info.attributes:
                            attr_tv = _parse_type_str(cls_info.attributes[node.attr])
                            if full_dotted and f"__non_none__:{full_dotted}" in env:
                                narrowed = attr_tv.without_none()
                                return narrowed if narrowed.members else _ANY_TYPE
                            return attr_tv
                        if node.attr in cls_info.methods:
                            return _ANY_TYPE
                        if (
                            not cls_info.has_dynamic_getattr
                            and not cls_info.bases
                            and not node.attr.startswith("__")
                        ):
                            self._emit(
                                suffix="type-hazard",
                                severity="error",
                                line=node.lineno,
                                title=f"`{cls_name}` has no attribute `{node.attr}`",
                                explanation=(
                                    f"Class `{cls_name}` defines neither attribute nor method "
                                    f"`{node.attr}`."
                                ),
                                hint=f"Verify the attribute name on `{cls_name}` or update its definition.",
                                symbol=f"{cls_name}.{node.attr}",
                            )
            return _ANY_TYPE

        if isinstance(node, ast.Subscript):
            owner_type = self._inspect_expr(node.value, env)
            self._inspect_expr(node.slice, env)
            if self.options.strict_optional and owner_type.is_nullable:
                target_label = _expr_label(node.value)
                self._emit(
                    suffix="union-attr",
                    severity="error",
                    line=node.lineno,
                    title=f"Possible `None` subscript on `{target_label}`",
                    explanation=(
                        f"Expression `{target_label}` has type `{owner_type.format()}` and may "
                        "be `None` when indexed without a prior `None` check."
                    ),
                    hint=f"Guard `{target_label}` against `None` before subscripting.",
                )
            return _ANY_TYPE

        if isinstance(node, ast.Call):
            return self._inspect_call(node, env)

        if isinstance(node, ast.Await):
            return self._inspect_expr(node.value, env)

        if isinstance(node, ast.Compare):
            self._inspect_expr(node.left, env)
            for comp in node.comparators:
                self._inspect_expr(comp, env)
            return _TypeVal(frozenset({"bool"}))

        if isinstance(node, ast.BinOp):
            self._inspect_expr(node.left, env)
            self._inspect_expr(node.right, env)
            return _ANY_TYPE

        if isinstance(node, ast.UnaryOp):
            self._inspect_expr(node.operand, env)
            if isinstance(node.op, ast.Not):
                return _TypeVal(frozenset({"bool"}))
            return _ANY_TYPE

        if isinstance(node, ast.NamedExpr):
            val_type = self._inspect_expr(node.value, env)
            env[node.target.id] = val_type
            return val_type

        return _ANY_TYPE

    def _inspect_call(self, node: ast.Call, env: dict[str, _TypeVal]) -> _TypeVal:
        arg_types = [self._inspect_expr(a, env) for a in node.args]
        kw_types = {
            kw.arg: self._inspect_expr(kw.value, env)
            for kw in node.keywords
            if kw.arg is not None
        }
        has_star_args = any(isinstance(a, ast.Starred) for a in node.args)
        has_star_kwargs = any(kw.arg is None for kw in node.keywords)

        # Case 1: Method call `obj.method(...)`
        if isinstance(node.func, ast.Attribute):
            # Inspect the receiver (will catch `nullable.method()`).
            receiver_type = self._inspect_expr(node.func.value, env)
            if receiver_type.is_nullable and self.options.strict_optional:
                target_label = _expr_label(node.func.value)
                self._emit(
                    suffix="union-attr",
                    severity="error",
                    line=node.lineno,
                    title=f"Possible `None` method call `.{node.func.attr}()` on `{target_label}`",
                    explanation=(
                        f"Expression `{target_label}` has type `{receiver_type.format()}` and may "
                        f"be `None` when calling `.{node.func.attr}()` without a prior `None` check."
                    ),
                    hint=f"Check `if {target_label} is not None:` before calling `.{node.func.attr}()`.",
                )
                return _ANY_TYPE

            # Resolve `module.func(...)` first
            dotted = _dotted_name(node.func)
            if dotted:
                fn_summary = self.index.resolve_function(self.rel_path, dotted)
                if fn_summary is not None:
                    self._check_call_args(
                        node,
                        fn_summary,
                        dotted,
                        arg_types,
                        kw_types,
                        has_star_args=has_star_args,
                        has_star_kwargs=has_star_kwargs,
                    )
                    return _parse_type_str(fn_summary.return_annotation)
                _, cls_info = self.index.resolve_class(self.rel_path, dotted)
                if cls_info is not None:
                    return _TypeVal(frozenset({cls_info.name}))

            # Resolve instance method `obj.method(...)`
            non_none = receiver_type.without_none()
            if len(non_none.members) == 1:
                cls_name = next(iter(non_none.members))
                if cls_name not in _PRIMITIVE_TYPES and cls_name != "Any":
                    _, cls_info = self.index.resolve_class(self.rel_path, cls_name)
                    if cls_info is not None:
                        method = cls_info.methods.get(node.func.attr)
                        if method is not None:
                            self._check_call_args(
                                node,
                                method,
                                f"{cls_name}.{method.name}",
                                arg_types,
                                kw_types,
                                has_star_args=has_star_args,
                                has_star_kwargs=has_star_kwargs,
                                drop_receiver=not method.is_staticmethod,
                            )
                            return _parse_type_str(method.return_annotation)
            return _ANY_TYPE

        # Case 2: Direct call `fn(...)` or `ClassName(...)`
        if isinstance(node.func, ast.Name):
            callee_type = env.get(node.func.id)
            if (
                callee_type is not None
                and callee_type.is_nullable
                and self.options.strict_optional
            ):
                self._emit(
                    suffix="union-attr",
                    severity="error",
                    line=node.lineno,
                    title=f"Calling possibly `None` callable `{node.func.id}`",
                    explanation=(
                        f"Callable `{node.func.id}` has type `{callee_type.format()}` and may "
                        "be `None` at runtime."
                    ),
                    hint=f"Check `if {node.func.id} is not None:` before invoking it.",
                )
                return _ANY_TYPE

            fn_summary = self.index.resolve_function(self.rel_path, node.func.id)
            if fn_summary is not None:
                self._check_call_args(
                    node,
                    fn_summary,
                    node.func.id,
                    arg_types,
                    kw_types,
                    has_star_args=has_star_args,
                    has_star_kwargs=has_star_kwargs,
                )
                return _parse_type_str(fn_summary.return_annotation)

            _, cls_info = self.index.resolve_class(self.rel_path, node.func.id)
            if cls_info is not None:
                init_method = cls_info.methods.get("__init__")
                if init_method is not None:
                    self._check_call_args(
                        node,
                        init_method,
                        f"{cls_info.name}.__init__",
                        arg_types,
                        kw_types,
                        has_star_args=has_star_args,
                        has_star_kwargs=has_star_kwargs,
                        drop_receiver=True,
                    )
                return _TypeVal(frozenset({cls_info.name}))

        return _ANY_TYPE

    def _check_call_args(
        self,
        call_node: ast.Call,
        fn: FunctionSummary,
        callee_label: str,
        arg_types: list[_TypeVal],
        kw_types: dict[str, _TypeVal],
        *,
        has_star_args: bool,
        has_star_kwargs: bool,
        drop_receiver: bool = False,
    ) -> None:
        if has_star_args or has_star_kwargs:
            return

        params = list(fn.params)
        if drop_receiver and params and params[0].name in ("self", "cls"):
            params = params[1:]

        has_var_pos = any(p.kind == "var_pos" for p in params)
        has_var_kw = any(p.kind == "var_kw" for p in params)
        pos_params = [p for p in params if p.kind in ("pos_only", "pos_or_kw")]
        kw_accepting = {p.name: p for p in params if p.kind in ("pos_or_kw", "kw_only")}

        # Check too many positional arguments
        if len(arg_types) > len(pos_params) and not has_var_pos:
            self._emit(
                suffix="arg-type",
                severity="error",
                line=call_node.lineno,
                title=f"Too many positional arguments for `{callee_label}`",
                explanation=(
                    f"Call to `{callee_label}` passes {len(arg_types)} positional argument(s), "
                    f"but `{callee_label}` accepts at most {len(pos_params)}."
                ),
                hint=f"Update the call to match `{callee_label}`'s parameter list.",
                symbol=callee_label,
            )
            return

        bound_names: set[str] = set()
        # Match positional arguments and check types
        for idx, actual in enumerate(arg_types):
            if idx >= len(pos_params):
                break
            param = pos_params[idx]
            bound_names.add(param.name)
            expected = _parse_type_str(param.annotation)
            if not _is_type_compatible(actual, expected):
                self._emit(
                    suffix="arg-type",
                    severity="error",
                    line=call_node.lineno,
                    title=(
                        f"Incompatible argument type `{actual.format()}` for `{param.name}` "
                        f"in `{callee_label}`"
                    ),
                    explanation=(
                        f"Argument `{param.name}` of `{callee_label}` expects `{expected.format()}`, "
                        f"but received `{actual.format()}`."
                    ),
                    hint=f"Pass a `{expected.format()}` value for `{param.name}`.",
                    symbol=callee_label,
                )

        # Match keyword arguments and check types
        for kw_name, actual in kw_types.items():
            param = kw_accepting.get(kw_name)
            if param is None:
                if not has_var_kw:
                    self._emit(
                        suffix="arg-type",
                        severity="error",
                        line=call_node.lineno,
                        title=f"Unexpected keyword argument `{kw_name}` for `{callee_label}`",
                        explanation=(
                            f"`{callee_label}` does not accept keyword argument `{kw_name}`."
                        ),
                        hint=f"Remove or rename `{kw_name}` to match `{callee_label}`'s signature.",
                        symbol=callee_label,
                    )
                continue
            bound_names.add(param.name)
            expected = _parse_type_str(param.annotation)
            if not _is_type_compatible(actual, expected):
                self._emit(
                    suffix="arg-type",
                    severity="error",
                    line=call_node.lineno,
                    title=(
                        f"Incompatible argument type `{actual.format()}` for `{kw_name}` "
                        f"in `{callee_label}`"
                    ),
                    explanation=(
                        f"Keyword argument `{kw_name}` of `{callee_label}` expects "
                        f"`{expected.format()}`, but received `{actual.format()}`."
                    ),
                    hint=f"Pass a `{expected.format()}` value for `{kw_name}`.",
                    symbol=callee_label,
                )

        # Check missing required arguments
        missing_required = [
            p.name
            for p in params
            if p.kind in ("pos_only", "pos_or_kw", "kw_only")
            and not p.has_default
            and p.name not in bound_names
        ]
        if missing_required:
            joined = ", ".join(f"`{m}`" for m in missing_required)
            self._emit(
                suffix="arg-type",
                severity="error",
                line=call_node.lineno,
                title=f"Missing required argument(s) {joined} in call to `{callee_label}`",
                explanation=(
                    f"Call to `{callee_label}` omits required parameter(s) {joined}."
                ),
                hint=f"Supply the required argument(s) {joined} to `{callee_label}`.",
                symbol=callee_label,
            )


def _apply_non_none_narrowing(env: dict[str, _TypeVal], targets: set[str]) -> None:
    for target in targets:
        if "." in target:
            env[f"__non_none__:{target}"] = _ANY_TYPE
        if target in env and env[target].is_nullable:
            narrowed = env[target].without_none()
            env[target] = narrowed if narrowed.members else _ANY_TYPE


def _guard_target(expr: ast.expr) -> str | None:
    if isinstance(expr, ast.Name):
        return expr.id
    if isinstance(expr, ast.Attribute):
        return _dotted_name(expr)
    return None


def _extract_non_none_guards(expr: ast.expr) -> set[str]:
    """Return variable/attribute paths guaranteed non-None when `expr` is truthy."""
    names: set[str] = set()
    target = _guard_target(expr)
    if target is not None:
        names.add(target)
    elif isinstance(expr, ast.Compare) and len(expr.ops) == 1 and len(expr.comparators) == 1:
        op = expr.ops[0]
        left, right = expr.left, expr.comparators[0]
        if isinstance(op, (ast.IsNot, ast.NotEq)):
            if _is_none_const(right) and (t := _guard_target(left)) is not None:
                names.add(t)
            elif _is_none_const(left) and (t := _guard_target(right)) is not None:
                names.add(t)
    elif isinstance(expr, ast.Call):
        if isinstance(expr.func, ast.Name) and expr.func.id == "isinstance" and expr.args:
            if (t := _guard_target(expr.args[0])) is not None:
                names.add(t)
    elif isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.And):
        for val in expr.values:
            names |= _extract_non_none_guards(val)
    return names


def _extract_is_none_guards(expr: ast.expr) -> set[str]:
    """Return variable/attribute paths guaranteed non-None when `expr` is falsy (e.g. after `if expr: return`)."""
    names: set[str] = set()
    if isinstance(expr, ast.Compare) and len(expr.ops) == 1 and len(expr.comparators) == 1:
        op = expr.ops[0]
        left, right = expr.left, expr.comparators[0]
        if isinstance(op, (ast.Is, ast.Eq)):
            if _is_none_const(right) and (t := _guard_target(left)) is not None:
                names.add(t)
            elif _is_none_const(left) and (t := _guard_target(right)) is not None:
                names.add(t)
    elif isinstance(expr, ast.UnaryOp) and isinstance(expr.op, ast.Not):
        if (t := _guard_target(expr.operand)) is not None:
            names.add(t)
        elif (
            isinstance(expr.operand, ast.Call)
            and isinstance(expr.operand.func, ast.Name)
            and expr.operand.func.id == "isinstance"
            and expr.operand.args
            and (t := _guard_target(expr.operand.args[0])) is not None
        ):
            names.add(t)
    elif isinstance(expr, ast.BoolOp) and isinstance(expr.op, ast.Or):
        # `if a is None or b is None: return` guarantees BOTH `a` and `b` are non-None afterwards.
        for val in expr.values:
            names |= _extract_is_none_guards(val)
    return names


def _is_none_const(expr: ast.expr) -> bool:
    return isinstance(expr, ast.Constant) and expr.value is None


def _block_always_exits(stmts: list[ast.stmt]) -> bool:
    if not stmts:
        return False
    last = stmts[-1]
    return isinstance(last, (ast.Return, ast.Raise, ast.Break, ast.Continue))


def _function_contains_yield(fn: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    """Return True if `fn` itself yields (ignoring yields inside nested defs/classes/lambdas)."""
    stack: list[ast.AST] = list(fn.body)
    while stack:
        node = stack.pop()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            continue
        if isinstance(node, (ast.Yield, ast.YieldFrom)):
            return True
        stack.extend(ast.iter_child_nodes(node))
    return False


# ===========================================================================
# 2. Semantic Swallowed Exception Pass (`python.swallowed-exception`)
# ===========================================================================


def _detect_swallowed_exceptions(
    rel_path: str,
    tree: ast.Module,
    hunks: HunkSpanIndex,
    index: WorkspaceIndex,
    options: AnalyzerOptions,
    rule_prefix: str,
) -> list[SidecarFinding]:
    findings: list[SidecarFinding] = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.ExceptHandler):
            continue
        end_line = getattr(node, "end_lineno", None) or node.lineno
        if options.hunk_scoped and not hunks.is_empty():
            if not hunks.overlaps_added_lines(node.lineno, end_line):
                continue

        resolution = index.resolve_exception_expr(rel_path, node.type)
        if not resolution.is_broad and not resolution.is_project_exception:
            continue

        swallow_reason = _classify_swallowing_body(node.body, node.name)
        if swallow_reason is None:
            continue

        caught_label = _expr_label(node.type) if node.type is not None else "bare except"
        chain_info = (
            f" ({'; '.join(resolution.chain_descriptions)})"
            if resolution.chain_descriptions
            else ""
        )
        findings.append(
            SidecarFinding(
                rule_id=format_rule_id(rule_prefix, "swallowed-exception"),
                severity="warn",
                path=rel_path,
                line_start=node.lineno,
                line_end=end_line,
                title=f"Swallowed exception `{caught_label}` ({swallow_reason})",
                explanation=(
                    f"Exception handler catches `{caught_label}`{chain_info} and {swallow_reason} "
                    "without logging, reporting, or re-raising."
                ),
                remediation_hint=(
                    "Log the exception with context, re-raise it, or catch only the specific "
                    "recoverable exception type."
                ),
                hunk_id=hunks.find_hunk_id_for_new_span(node.lineno, end_line),
                category="reliability",
            )
        )
    return findings


def _classify_swallowing_body(body: list[ast.stmt], exc_var: str | None) -> str | None:
    """Return a short description if `body` silently swallows the exception, else None."""
    if not body:
        return "empty handler"

    # If the handler raises, logs, or passes the exception variable to a call, it's handled.
    for stmt in ast.walk(ast.Module(body=body, type_ignores=[])):
        if isinstance(stmt, ast.Raise):
            return None
        if isinstance(stmt, ast.Call):
            if _is_logging_or_reporting_call(stmt):
                return None
            if exc_var and any(
                isinstance(arg, ast.Name) and arg.id == exc_var
                for arg in list(stmt.args) + [kw.value for kw in stmt.keywords]
            ):
                return None

    # Check if every statement is trivial/silent (`pass`, `...`, `continue`, `break`, silent default return, or fallback literal assign).
    effective = [s for s in body if not _is_docstring_stmt(s)]
    if not effective:
        return "ignores error"

    if all(isinstance(s, ast.Pass) or _is_ellipsis_stmt(s) for s in effective):
        return "silently ignores error with `pass`/`...`"

    if len(effective) == 1:
        only = effective[0]
        if isinstance(only, (ast.Continue, ast.Break)):
            return f"silently suppresses error with `{type(only).__name__.lower()}`"
        if isinstance(only, ast.Return) and _is_silent_default_expr(only.value):
            rendered = "None" if only.value is None else _expr_label(only.value)
            return f"silently returns default `{rendered}`"
        if isinstance(only, ast.Assign) and _is_silent_default_expr(only.value):
            return "silently falls back to default literal"

    if all(
        isinstance(s, (ast.Pass, ast.Continue, ast.Break))
        or _is_ellipsis_stmt(s)
        or (isinstance(s, ast.Return) and _is_silent_default_expr(s.value))
        or (isinstance(s, ast.Assign) and _is_silent_default_expr(s.value))
        for s in effective
    ):
        return "silently returns default without logging or re-raising"

    return None


def _is_logging_or_reporting_call(call: ast.Call) -> bool:
    func = call.func
    if isinstance(func, ast.Attribute):
        method = func.attr.lower()
        receiver = (_dotted_name(func.value) or "").lower()
        receiver_leaf = receiver.rsplit(".", 1)[-1]
        if receiver_leaf in _LOG_RECEIVER_NAMES or receiver_leaf.endswith("logger"):
            return True
        if method in _LOG_METHOD_NAMES:
            return True
    elif isinstance(func, ast.Name):
        if func.id.lower() in _LOG_METHOD_NAMES:
            return True
        if func.id == "print":
            for kw in call.keywords:
                if kw.arg == "file" and "stderr" in (_dotted_name(kw.value) or ""):
                    return True
    return False


def _is_docstring_stmt(stmt: ast.stmt) -> bool:
    return (
        isinstance(stmt, ast.Expr)
        and isinstance(stmt.value, ast.Constant)
        and isinstance(stmt.value.value, str)
    )


def _is_ellipsis_stmt(stmt: ast.stmt) -> bool:
    return (
        isinstance(stmt, ast.Expr)
        and isinstance(stmt.value, ast.Constant)
        and stmt.value.value is Ellipsis
    )


def _is_silent_default_expr(expr: ast.expr | None) -> bool:
    if expr is None:
        return True
    if isinstance(expr, ast.Constant):
        return expr.value in (None, False, 0, 0.0, "", b"")
    if isinstance(expr, (ast.List, ast.Tuple, ast.Set)):
        return len(expr.elts) == 0
    if isinstance(expr, ast.Dict):
        return len(expr.keys) == 0
    if isinstance(expr, ast.Call) and isinstance(expr.func, ast.Name):
        return expr.func.id in ("list", "dict", "set", "tuple") and not expr.args and not expr.keywords
    return False


# ===========================================================================
# 3. Unused Symbol & Dead Code Pass (`python.unused-symbol`)
# ===========================================================================


def _detect_unused_symbols(
    rel_path: str,
    tree: ast.Module,
    hunks: HunkSpanIndex,
    options: AnalyzerOptions,
    rule_prefix: str,
) -> list[SidecarFinding]:
    findings: list[SidecarFinding] = []
    rule_id = format_rule_id(rule_prefix, "unused-symbol")

    def _in_added(start: int, end: int | None = None) -> bool:
        e = end if end is not None else start
        if not options.hunk_scoped or hunks.is_empty():
            return True
        return hunks.overlaps_strictly_added_lines(start, e)

    # 3a. Unreachable statements and dead constant branches
    _collect_unreachable(tree.body, rel_path, rule_id, hunks, _in_added, findings)

    # 3b. Unused newly added private module helpers (`def _foo`, `class _Foo`)
    all_loaded_names, all_attr_names, string_ann_tokens = _collect_module_references(tree)
    for stmt in tree.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            if not _is_private_helper_name(stmt.name) or stmt.decorator_list:
                continue
            if not _in_added(stmt.lineno, stmt.lineno):
                continue
            if stmt.name not in all_loaded_names and stmt.name not in string_ann_tokens:
                kind_label = "class" if isinstance(stmt, ast.ClassDef) else "helper"
                findings.append(
                    SidecarFinding(
                        rule_id=rule_id,
                        severity="warn",
                        path=rel_path,
                        line_start=stmt.lineno,
                        line_end=stmt.lineno,
                        title=f"Unused private {kind_label} `{stmt.name}`",
                        explanation=(
                            f"Newly introduced private {kind_label} `{stmt.name}` is never "
                            "referenced in this module."
                        ),
                        remediation_hint=f"Remove unused `{stmt.name}` or call it where intended.",
                        hunk_id=hunks.find_hunk_id_for_new_span(stmt.lineno, stmt.lineno),
                        category="maintainability",
                        symbol=stmt.name,
                    )
                )
        if isinstance(stmt, ast.ClassDef):
            for member in stmt.body:
                if isinstance(member, (ast.FunctionDef, ast.AsyncFunctionDef)):
                    if not _is_private_helper_name(member.name) or member.decorator_list:
                        continue
                    if not _in_added(member.lineno, member.lineno):
                        continue
                    if member.name not in all_attr_names and member.name not in all_loaded_names:
                        findings.append(
                            SidecarFinding(
                                rule_id=rule_id,
                                severity="warn",
                                path=rel_path,
                                line_start=member.lineno,
                                line_end=member.lineno,
                                title=f"Unused private method `{stmt.name}.{member.name}`",
                                explanation=(
                                    f"Newly introduced private method `{stmt.name}.{member.name}` "
                                    "is never referenced."
                                ),
                                remediation_hint=f"Remove `{member.name}` or invoke it from `{stmt.name}`.",
                                hunk_id=hunks.find_hunk_id_for_new_span(member.lineno, member.lineno),
                                category="maintainability",
                                symbol=f"{stmt.name}.{member.name}",
                            )
                        )

    # 3c. Dead local variables inside functions (on added lines)
    for node in ast.walk(tree):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            _collect_dead_locals(node, rel_path, rule_id, hunks, _in_added, findings)

    # 3d. Newly introduced unused imports (skipping `__init__.py` re-exports & `TYPE_CHECKING`)
    if not rel_path.endswith("__init__.py"):
        all_exports = set()
        for stmt in tree.body:
            if isinstance(stmt, ast.Assign) and any(
                isinstance(t, ast.Name) and t.id == "__all__" for t in stmt.targets
            ):
                if isinstance(stmt.value, (ast.List, ast.Tuple, ast.Set)):
                    for elt in stmt.value.elts:
                        if isinstance(elt, ast.Constant) and isinstance(elt.value, str):
                            all_exports.add(elt.value)

        for stmt in tree.body:
            if isinstance(stmt, ast.Import):
                if not _in_added(stmt.lineno, stmt.lineno):
                    continue
                for alias in stmt.names:
                    bound = alias.asname or alias.name.split(".", 1)[0]
                    if bound.startswith("_") or bound in all_exports:
                        continue
                    if bound not in all_loaded_names and bound not in string_ann_tokens:
                        findings.append(
                            SidecarFinding(
                                rule_id=rule_id,
                                severity="warn",
                                path=rel_path,
                                line_start=stmt.lineno,
                                line_end=stmt.lineno,
                                title=f"Unused import `{bound}`",
                                explanation=f"Newly added import `{bound}` is never referenced in this module.",
                                remediation_hint=f"Remove unused import `{bound}`.",
                                hunk_id=hunks.find_hunk_id_for_new_span(stmt.lineno, stmt.lineno),
                                category="maintainability",
                                symbol=bound,
                            )
                        )
            elif isinstance(stmt, ast.ImportFrom):
                if stmt.module == "__future__" or not _in_added(stmt.lineno, stmt.lineno):
                    continue
                for alias in stmt.names:
                    if alias.name == "*":
                        continue
                    bound = alias.asname or alias.name
                    if bound.startswith("_") or bound in all_exports:
                        continue
                    if bound not in all_loaded_names and bound not in string_ann_tokens:
                        findings.append(
                            SidecarFinding(
                                rule_id=rule_id,
                                severity="warn",
                                path=rel_path,
                                line_start=stmt.lineno,
                                line_end=stmt.lineno,
                                title=f"Unused import `{bound}`",
                                explanation=f"Newly added import `{bound}` is never referenced in this module.",
                                remediation_hint=f"Remove unused import `{bound}`.",
                                hunk_id=hunks.find_hunk_id_for_new_span(stmt.lineno, stmt.lineno),
                                category="maintainability",
                                symbol=bound,
                            )
                        )

    return findings


def _is_private_helper_name(name: str) -> bool:
    return name.startswith("_") and not (name.startswith("__") and name.endswith("__"))


def _collect_unreachable(
    stmts: list[ast.stmt],
    rel_path: str,
    rule_id: str,
    hunks: HunkSpanIndex,
    in_added: Callable[[int, int], bool],
    findings: list[SidecarFinding],
) -> None:
    terminated = False
    reported_after_term = False

    def _record_unreachable(
        start_line: int,
        end_line: int,
        title: str,
        explanation: str,
        hint: str,
    ) -> None:
        if in_added(start_line, end_line):
            findings.append(
                SidecarFinding(
                    rule_id=rule_id,
                    severity="warn",
                    path=rel_path,
                    line_start=start_line,
                    line_end=end_line,
                    title=title,
                    explanation=explanation,
                    remediation_hint=hint,
                    hunk_id=hunks.find_hunk_id_for_new_span(start_line, end_line),
                    category="maintainability",
                )
            )

    for stmt in stmts:
        if terminated and not reported_after_term:
            reported_after_term = True
            end_line = getattr(stmt, "end_lineno", None) or stmt.lineno
            _record_unreachable(
                stmt.lineno,
                end_line,
                "Unreachable statement after control-flow exit",
                (
                    "This statement appears after a `return`, `raise`, `break`, or "
                    "`continue` in the same block and can never execute."
                ),
                "Remove the unreachable code or fix the preceding control flow.",
            )
            continue

        if isinstance(stmt, (ast.Return, ast.Raise, ast.Break, ast.Continue)):
            terminated = True
            continue

        if isinstance(stmt, ast.If):
            if _is_const_bool(stmt.test, False) and stmt.body:
                first = stmt.body[0]
                end_line = getattr(stmt.body[-1], "end_lineno", None) or first.lineno
                _record_unreachable(
                    first.lineno,
                    end_line,
                    "Unreachable branch (`if False:`)",
                    "This `if False:` branch can never execute.",
                    "Remove the dead branch or restore the intended runtime condition.",
                )
            else:
                _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)

            if _is_const_bool(stmt.test, True) and stmt.orelse:
                first = stmt.orelse[0]
                end_line = getattr(stmt.orelse[-1], "end_lineno", None) or first.lineno
                _record_unreachable(
                    first.lineno,
                    end_line,
                    "Unreachable `else` branch after `if True:`",
                    "The `else` branch of `if True:` can never execute.",
                    "Remove the unreachable `else` branch.",
                )
            else:
                _collect_unreachable(stmt.orelse, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, ast.While):
            if _is_const_bool(stmt.test, False) and stmt.body:
                first = stmt.body[0]
                end_line = getattr(stmt.body[-1], "end_lineno", None) or first.lineno
                _record_unreachable(
                    first.lineno,
                    end_line,
                    "Unreachable loop body (`while False:`)",
                    "This `while False:` loop body can never execute.",
                    "Remove the dead loop.",
                )
            else:
                _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)
            _collect_unreachable(stmt.orelse, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, (ast.For, ast.AsyncFor)):
            _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)
            _collect_unreachable(stmt.orelse, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, (ast.With, ast.AsyncWith)):
            _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, ast.Try) or (
            _TRY_STAR_TYPE is not None and isinstance(stmt, _TRY_STAR_TYPE)
        ):
            _collect_unreachable(stmt.body, rel_path, rule_id, hunks, in_added, findings)
            for handler in stmt.handlers:
                _collect_unreachable(handler.body, rel_path, rule_id, hunks, in_added, findings)
            _collect_unreachable(stmt.orelse, rel_path, rule_id, hunks, in_added, findings)
            _collect_unreachable(stmt.finalbody, rel_path, rule_id, hunks, in_added, findings)
        elif isinstance(stmt, ast.Match):
            for case in stmt.cases:
                _collect_unreachable(case.body, rel_path, rule_id, hunks, in_added, findings)


def _is_const_bool(expr: ast.expr, expected: bool) -> bool:
    return isinstance(expr, ast.Constant) and expr.value is expected


def _collect_module_references(
    tree: ast.Module,
) -> tuple[set[str], set[str], set[str]]:
    """Collect loaded `Name`s, accessed `Attribute` names, and identifiers inside string annotations."""
    loaded_names: set[str] = set()
    attr_names: set[str] = set()
    string_ann_tokens: set[str] = set()

    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Load):
            loaded_names.add(node.id)
        elif isinstance(node, ast.Attribute):
            attr_names.add(node.attr)
        elif isinstance(node, ast.arg) and isinstance(node.annotation, ast.Constant):
            if isinstance(node.annotation.value, str):
                _extract_identifiers_from_str(node.annotation.value, string_ann_tokens)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and isinstance(
            node.returns, ast.Constant
        ):
            if isinstance(node.returns.value, str):
                _extract_identifiers_from_str(node.returns.value, string_ann_tokens)
        elif isinstance(node, ast.AnnAssign) and isinstance(node.annotation, ast.Constant):
            if isinstance(node.annotation.value, str):
                _extract_identifiers_from_str(node.annotation.value, string_ann_tokens)

    return loaded_names, attr_names, string_ann_tokens


def _extract_identifiers_from_str(text: str, out: set[str]) -> None:
    try:
        parsed = ast.parse(text, mode="eval")
    except SyntaxError:
        return
    for node in ast.walk(parsed):
        if isinstance(node, ast.Name):
            out.add(node.id)


def _collect_dead_locals(
    fn: ast.FunctionDef | ast.AsyncFunctionDef,
    rel_path: str,
    rule_id: str,
    hunks: HunkSpanIndex,
    in_added: Callable[[int, int], bool],
    findings: list[SidecarFinding],
) -> None:
    declared_global_or_nonlocal: set[str] = set()
    assigned_lines: dict[str, list[int]] = {}
    loaded: set[str] = set()

    def _walk_body(stmts: list[ast.stmt], *, is_nested: bool) -> None:
        for stmt in stmts:
            if isinstance(stmt, (ast.Global, ast.Nonlocal)):
                if not is_nested:
                    declared_global_or_nonlocal.update(stmt.names)
            elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
                # Inner functions can capture outer locals via closure loads.
                for inner in ast.walk(stmt):
                    if isinstance(inner, ast.Name) and isinstance(inner.ctx, ast.Load):
                        loaded.add(inner.id)
            elif isinstance(stmt, ast.ClassDef):
                for inner in ast.walk(stmt):
                    if isinstance(inner, ast.Name) and isinstance(inner.ctx, ast.Load):
                        loaded.add(inner.id)
            elif isinstance(stmt, ast.Assign):
                _collect_loads(stmt.value, loaded)
                if not is_nested:
                    for target in stmt.targets:
                        if isinstance(target, ast.Name) and not target.id.startswith("_"):
                            assigned_lines.setdefault(target.id, []).append(stmt.lineno)
                        else:
                            _collect_loads(target, loaded)
            elif isinstance(stmt, ast.AnnAssign):
                if stmt.value is not None:
                    _collect_loads(stmt.value, loaded)
                _collect_loads(stmt.annotation, loaded)
                if (
                    not is_nested
                    and stmt.value is not None
                    and isinstance(stmt.target, ast.Name)
                    and not stmt.target.id.startswith("_")
                ):
                    assigned_lines.setdefault(stmt.target.id, []).append(stmt.lineno)
            elif isinstance(stmt, ast.AugAssign):
                if isinstance(stmt.target, ast.Name):
                    loaded.add(stmt.target.id)
                _collect_loads(stmt.value, loaded)
            elif isinstance(stmt, ast.If):
                _collect_loads(stmt.test, loaded)
                _walk_body(stmt.body, is_nested=is_nested)
                _walk_body(stmt.orelse, is_nested=is_nested)
            elif isinstance(stmt, (ast.For, ast.AsyncFor)):
                _collect_loads(stmt.target, loaded)
                _collect_loads(stmt.iter, loaded)
                _walk_body(stmt.body, is_nested=is_nested)
                _walk_body(stmt.orelse, is_nested=is_nested)
            elif isinstance(stmt, ast.While):
                _collect_loads(stmt.test, loaded)
                _walk_body(stmt.body, is_nested=is_nested)
                _walk_body(stmt.orelse, is_nested=is_nested)
            elif isinstance(stmt, (ast.With, ast.AsyncWith)):
                for item in stmt.items:
                    _collect_loads(item.context_expr, loaded)
                    if item.optional_vars is not None:
                        _collect_loads(item.optional_vars, loaded)
                _walk_body(stmt.body, is_nested=is_nested)
            elif isinstance(stmt, ast.Try) or (
                _TRY_STAR_TYPE is not None and isinstance(stmt, _TRY_STAR_TYPE)
            ):
                _walk_body(stmt.body, is_nested=is_nested)
                for h in stmt.handlers:
                    if h.type is not None:
                        _collect_loads(h.type, loaded)
                    _walk_body(h.body, is_nested=is_nested)
                _walk_body(stmt.orelse, is_nested=is_nested)
                _walk_body(stmt.finalbody, is_nested=is_nested)
            elif isinstance(stmt, ast.Match):
                _collect_loads(stmt.subject, loaded)
                for case in stmt.cases:
                    if case.guard is not None:
                        _collect_loads(case.guard, loaded)
                    _walk_body(case.body, is_nested=is_nested)
            else:
                _collect_loads(stmt, loaded)

    _walk_body(fn.body, is_nested=False)

    for name, lines in assigned_lines.items():
        if name in declared_global_or_nonlocal or name in loaded:
            continue
        added_hit = next((ln for ln in lines if in_added(ln, ln)), None)
        if added_hit is None:
            continue
        findings.append(
            SidecarFinding(
                rule_id=rule_id,
                severity="warn",
                path=rel_path,
                line_start=added_hit,
                line_end=added_hit,
                title=f"Dead local variable `{name}` in `{fn.name}`",
                explanation=(
                    f"Local variable `{name}` is assigned in `{fn.name}` but never read."
                ),
                remediation_hint=f"Remove `{name}` or prefix with `_` if the assignment is intentionally ignored.",
                hunk_id=hunks.find_hunk_id_for_new_span(added_hit, added_hit),
                category="maintainability",
                symbol=f"{fn.name}.{name}",
            )
        )


def _collect_loads(node: ast.AST, loaded: set[str]) -> None:
    for inner in ast.walk(node):
        if isinstance(inner, ast.Name) and isinstance(inner.ctx, ast.Load):
            loaded.add(inner.id)


def _dotted_name(node: ast.expr) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _dotted_name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return None


def _expr_label(node: ast.expr | None) -> str:
    if node is None:
        return "None"
    try:
        return ast.unparse(node).strip()
    except (ValueError, TypeError, RecursionError):
        return "<expr>"
