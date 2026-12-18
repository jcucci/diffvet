"""Before/after Python public API contract drift detection (`python.api-breaking-change`).

Compares AST-normalized public declarations between `before_content` and `after_content`
to flag breaking changes while staying silent on formatting-only edits and backwards-
compatible evolutions (e.g., adding optional parameters, widening parameter types, or
narrowing return types).
"""

from __future__ import annotations

import ast
from dataclasses import dataclass, field

from diffvet_python.hunks import HunkSpanIndex
from diffvet_python.workspace_index import (
    annotation_to_str,
    extract_all_exports,
)

# Dunder methods that are part of a class's public runtime contract.
PUBLIC_CONTRACT_DUNDERS = frozenset(
    {
        "__init__",
        "__new__",
        "__call__",
        "__enter__",
        "__exit__",
        "__aenter__",
        "__aexit__",
        "__getitem__",
        "__setitem__",
        "__delitem__",
        "__len__",
        "__iter__",
        "__aiter__",
        "__next__",
        "__anext__",
        "__contains__",
    }
)


@dataclass(frozen=True)
class ParamSpec:
    """Normalized parameter signature for API diff comparison."""

    name: str
    kind: str  # "pos_only" | "pos_or_kw" | "kw_only" | "var_pos" | "var_kw"
    annotation: str | None
    default_repr: str | None  # None means required parameter


@dataclass(frozen=True)
class CallableSurface:
    """Public function or method signature surface."""

    name: str
    qualname: str
    owner_class: str | None
    is_async: bool
    params: tuple[ParamSpec, ...]
    return_annotation: str | None
    lineno: int
    end_lineno: int
    is_staticmethod: bool = False
    is_classmethod: bool = False


@dataclass(frozen=True)
class ClassSurface:
    """Public class contract surface."""

    name: str
    bases: tuple[str, ...]
    methods: dict[str, CallableSurface]
    dataclass_fields: tuple[ParamSpec, ...]
    attributes: dict[str, str | None]
    lineno: int
    end_lineno: int
    is_dataclass: bool = False
    method_overloads: dict[str, tuple[CallableSurface, ...]] = field(default_factory=dict)


@dataclass(frozen=True)
class ModuleSurface:
    """Extracted public API surface of one Python module."""

    all_exports: tuple[str, ...] | None
    functions: dict[str, CallableSurface]
    classes: dict[str, ClassSurface]
    constants: dict[str, tuple[str | None, int]]
    function_overloads: dict[str, tuple[CallableSurface, ...]] = field(default_factory=dict)


@dataclass(frozen=True)
class ApiBreakingChange:
    """One detected breaking change in a Python module's public API."""

    symbol: str
    lookup_name: str
    owner_class: str | None
    item_kind: str  # "function" | "method" | "class" | "export" | "attribute"
    change_kind: str
    title: str
    explanation: str
    remediation_hint: str
    line_start: int
    line_end: int
    hunk_id: str | None


def is_public_name(name: str, *, allow_contract_dunders: bool = False) -> bool:
    """Return True if `name` is public under Python naming conventions."""
    if not name:
        return False
    if allow_contract_dunders and name in PUBLIC_CONTRACT_DUNDERS:
        return True
    return not name.startswith("_")


def _decorator_names(decorators: list[ast.expr]) -> set[str]:
    names: set[str] = set()
    for dec in decorators:
        target = dec.func if isinstance(dec, ast.Call) else dec
        try:
            rendered = ast.unparse(target)
        except (ValueError, TypeError, RecursionError):
            continue
        names.add(rendered)
        names.add(rendered.rsplit(".", 1)[-1])
    return names


def _unparse_clean(node: ast.expr | None) -> str | None:
    if node is None:
        return None
    try:
        return ast.unparse(node).strip()
    except (ValueError, TypeError, RecursionError):
        return None


def _extract_params(
    args: ast.arguments,
    *,
    drop_first_receiver: bool = False,
) -> tuple[ParamSpec, ...]:
    pos_only = list(args.posonlyargs)
    pos_or_kw = list(args.args)
    all_pos = pos_only + pos_or_kw
    num_defaults = len(args.defaults)
    first_default = len(all_pos) - num_defaults

    specs: list[ParamSpec] = []
    for idx, arg in enumerate(all_pos):
        if drop_first_receiver and idx == 0 and arg.arg in ("self", "cls"):
            continue
        kind = "pos_only" if idx < len(pos_only) else "pos_or_kw"
        default_repr: str | None = None
        if idx >= first_default:
            default_node = args.defaults[idx - first_default]
            default_repr = _unparse_clean(default_node) or "..."
        specs.append(
            ParamSpec(
                name=arg.arg,
                kind=kind,
                annotation=annotation_to_str(arg.annotation),
                default_repr=default_repr,
            )
        )

    if args.vararg is not None:
        specs.append(
            ParamSpec(
                name=args.vararg.arg,
                kind="var_pos",
                annotation=annotation_to_str(args.vararg.annotation),
                default_repr="*",
            )
        )

    for arg, default_node in zip(args.kwonlyargs, args.kw_defaults):
        specs.append(
            ParamSpec(
                name=arg.arg,
                kind="kw_only",
                annotation=annotation_to_str(arg.annotation),
                default_repr=_unparse_clean(default_node) if default_node is not None else None,
            )
        )

    if args.kwarg is not None:
        specs.append(
            ParamSpec(
                name=args.kwarg.arg,
                kind="var_kw",
                annotation=annotation_to_str(args.kwarg.annotation),
                default_repr="**",
            )
        )

    return tuple(specs)


def _extract_callable(
    node: ast.FunctionDef | ast.AsyncFunctionDef,
    *,
    owner_class: str | None = None,
) -> CallableSurface:
    decs = _decorator_names(node.decorator_list)
    is_static = "staticmethod" in decs
    is_cls = "classmethod" in decs
    drop_receiver = owner_class is not None and not is_static
    qualname = f"{owner_class}.{node.name}" if owner_class else node.name
    return CallableSurface(
        name=node.name,
        qualname=qualname,
        owner_class=owner_class,
        is_async=isinstance(node, ast.AsyncFunctionDef),
        params=_extract_params(node.args, drop_first_receiver=drop_receiver),
        return_annotation=annotation_to_str(node.returns),
        lineno=node.lineno,
        end_lineno=getattr(node, "end_lineno", None) or node.lineno,
        is_staticmethod=is_static,
        is_classmethod=is_cls,
    )


def _extract_class(node: ast.ClassDef) -> ClassSurface:
    decs = _decorator_names(node.decorator_list)
    is_dc = "dataclass" in decs
    bases = tuple(
        rendered for base in node.bases if (rendered := _unparse_clean(base)) is not None
    )

    methods: dict[str, CallableSurface] = {}
    method_overloads: dict[str, list[CallableSurface]] = {}
    dataclass_fields: list[ParamSpec] = []
    attributes: dict[str, str | None] = {}

    for stmt in node.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if not is_public_name(stmt.name, allow_contract_dunders=True):
                continue
            stmt_decs = _decorator_names(stmt.decorator_list)
            surface = _extract_callable(stmt, owner_class=node.name)
            if "overload" in stmt_decs:
                method_overloads.setdefault(stmt.name, []).append(surface)
            else:
                methods[stmt.name] = surface
        elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
            attr_name = stmt.target.id
            if not is_public_name(attr_name):
                continue
            ann = annotation_to_str(stmt.annotation)
            attributes[attr_name] = ann
            if is_dc and ann and not ann.startswith("ClassVar"):
                default_repr = _unparse_clean(stmt.value) if stmt.value is not None else None
                dataclass_fields.append(
                    ParamSpec(
                        name=attr_name,
                        kind="pos_or_kw",
                        annotation=ann,
                        default_repr=default_repr,
                    )
                )
        elif isinstance(stmt, ast.Assign):
            for target in stmt.targets:
                if isinstance(target, ast.Name) and is_public_name(target.id):
                    attributes.setdefault(target.id, None)

    return ClassSurface(
        name=node.name,
        bases=bases,
        methods=methods,
        dataclass_fields=tuple(dataclass_fields),
        attributes=attributes,
        lineno=node.lineno,
        end_lineno=getattr(node, "end_lineno", None) or node.lineno,
        is_dataclass=is_dc,
        method_overloads={k: tuple(v) for k, v in method_overloads.items()},
    )


def extract_module_surface(tree: ast.Module) -> ModuleSurface:
    """Extract all public declarations and `__all__` exports from an AST module."""
    all_exports = extract_all_exports(tree)
    explicit_set = set(all_exports) if all_exports is not None else None

    functions: dict[str, CallableSurface] = {}
    function_overloads: dict[str, list[CallableSurface]] = {}
    classes: dict[str, ClassSurface] = {}
    constants: dict[str, tuple[str | None, int]] = {}

    def _is_exported(name: str) -> bool:
        if explicit_set is not None:
            return name in explicit_set
        return is_public_name(name)

    for stmt in tree.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if not _is_exported(stmt.name):
                continue
            stmt_decs = _decorator_names(stmt.decorator_list)
            surface = _extract_callable(stmt)
            if "overload" in stmt_decs:
                function_overloads.setdefault(stmt.name, []).append(surface)
            else:
                functions[stmt.name] = surface
        elif isinstance(stmt, ast.ClassDef):
            if not _is_exported(stmt.name):
                continue
            classes[stmt.name] = _extract_class(stmt)
        elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
            if _is_exported(stmt.target.id):
                constants[stmt.target.id] = (annotation_to_str(stmt.annotation), stmt.lineno)
        elif isinstance(stmt, ast.Assign):
            for target in stmt.targets:
                if isinstance(target, ast.Name) and _is_exported(target.id):
                    constants.setdefault(target.id, (None, stmt.lineno))

    return ModuleSurface(
        all_exports=all_exports,
        functions=functions,
        classes=classes,
        constants=constants,
        function_overloads={k: tuple(v) for k, v in function_overloads.items()},
    )


# ---------------------------------------------------------------------------
# Type annotation normalization & compatibility checks
# ---------------------------------------------------------------------------


def _split_union_members(type_str: str) -> frozenset[str]:
    """Parse a type annotation string into normalized union members.

    Treats `Optional[T]`, `Union[T, None]`, and `T | None` identically.
    """
    cleaned = type_str.strip()
    if not cleaned:
        return frozenset()
    try:
        expr = ast.parse(cleaned, mode="eval").body
    except SyntaxError:
        return frozenset({cleaned})
    return frozenset(_collect_union_atoms(expr))


def _collect_union_atoms(node: ast.expr) -> set[str]:
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        return _collect_union_atoms(node.left) | _collect_union_atoms(node.right)

    if isinstance(node, ast.Subscript):
        base = _unparse_clean(node.value) or ""
        short = base.rsplit(".", 1)[-1]
        if short == "Optional":
            return _collect_union_atoms(node.slice) | {"None"}
        if short == "Union":
            if isinstance(node.slice, ast.Tuple):
                out: set[str] = set()
                for elt in node.slice.elts:
                    out |= _collect_union_atoms(elt)
                return out
            return _collect_union_atoms(node.slice)
        # Canonicalize builtins vs typing aliases like `List[int]` -> `list[int]`
        alias_map = {
            "List": "list",
            "Dict": "dict",
            "Set": "set",
            "FrozenSet": "frozenset",
            "Tuple": "tuple",
            "Type": "type",
        }
        canonical_base = alias_map.get(short, short)
        rendered_slice = _unparse_clean(node.slice) or ""
        return {f"{canonical_base}[{rendered_slice}]"}

    rendered = _unparse_clean(node) or ""
    if rendered.endswith(".Any") or rendered == "Any":
        return {"Any"}
    return {rendered}


def _is_param_type_breaking(before: str | None, after: str | None) -> bool:
    """Return True if changing a parameter annotation from `before` to `after` narrows/breaks callers."""
    if before is None or after is None:
        return False
    b_set = _split_union_members(before)
    a_set = _split_union_members(after)
    if b_set == a_set:
        return False
    # Widening to `Any` or adding union members (`int` -> `int | str`) is backwards-compatible.
    if "Any" in a_set or b_set.issubset(a_set):
        return False
    return True


def _is_return_type_breaking(before: str | None, after: str | None) -> bool:
    """Return True if changing a return annotation from `before` to `after` breaks callers."""
    if before is None or after is None:
        return False
    b_set = _split_union_members(before)
    a_set = _split_union_members(after)
    if b_set == a_set:
        return False
    # Narrowing a return type (`int | None` -> `int`) is backwards-compatible.
    if a_set.issubset(b_set) and "Any" not in a_set:
        return False
    return True


# ---------------------------------------------------------------------------
# Callable & class comparison
# ---------------------------------------------------------------------------


def _diff_callable_params(
    before: CallableSurface,
    after: CallableSurface,
) -> list[tuple[str, str]]:
    """Compare parameter lists of `before` and `after`, returning `(change_kind, detail)` items."""
    reasons: list[tuple[str, str]] = []

    if before.is_async != after.is_async:
        kind_b = "async def" if before.is_async else "def"
        kind_a = "async def" if after.is_async else "def"
        reasons.append(
            ("async_changed", f"changed from `{kind_b}` to `{kind_a}`")
        )

    b_pos = [p for p in before.params if p.kind in ("pos_only", "pos_or_kw")]
    a_pos = [p for p in after.params if p.kind in ("pos_only", "pos_or_kw")]
    b_kw_only = {p.name: p for p in before.params if p.kind == "kw_only"}
    a_kw_only = {p.name: p for p in after.params if p.kind == "kw_only"}
    b_by_name = {
        p.name: p for p in before.params if p.kind in ("pos_only", "pos_or_kw", "kw_only")
    }
    a_by_name = {
        p.name: p for p in after.params if p.kind in ("pos_only", "pos_or_kw", "kw_only")
    }
    b_has_var_pos = any(p.kind == "var_pos" for p in before.params)
    a_has_var_pos = any(p.kind == "var_pos" for p in after.params)
    b_has_var_kw = any(p.kind == "var_kw" for p in before.params)
    a_has_var_kw = any(p.kind == "var_kw" for p in after.params)

    if b_has_var_pos and not a_has_var_pos:
        reasons.append(("varargs_removed", "removed `*args` variadic positional parameter"))
    if b_has_var_kw and not a_has_var_kw:
        reasons.append(("kwargs_removed", "removed `**kwargs` variadic keyword parameter"))

    # Check positional slots for removals, renames, defaults, and narrowed annotations.
    for idx, bp in enumerate(b_pos):
        if idx < len(a_pos):
            ap = a_pos[idx]
            if bp.name != ap.name:
                if bp.kind == "pos_or_kw":
                    if bp.name in a_kw_only:
                        reasons.append(
                            (
                                "param_kind_changed",
                                f"parameter `{bp.name}` became keyword-only (was positional-or-keyword)",
                            )
                        )
                    elif bp.name not in a_by_name:
                        reasons.append(
                            (
                                "param_renamed",
                                f"parameter `{bp.name}` was renamed to `{ap.name}` (breaks keyword callers)",
                            )
                        )
                    else:
                        reasons.append(
                            (
                                "param_reordered",
                                f"positional parameter `{bp.name}` moved (slot {idx + 1} is now `{ap.name}`)",
                            )
                        )
            else:
                if bp.kind == "pos_or_kw" and ap.kind == "pos_only":
                    reasons.append(
                        (
                            "param_kind_changed",
                            f"parameter `{bp.name}` became positional-only (breaks keyword callers)",
                        )
                    )
                _check_param_evolution(bp, ap, reasons)
        else:
            if bp.name in a_kw_only:
                reasons.append(
                    (
                        "param_kind_changed",
                        f"parameter `{bp.name}` became keyword-only (breaks positional callers)",
                    )
                )
            elif not a_has_var_pos:
                reasons.append(
                    ("param_removed", f"removed parameter `{bp.name}`")
                )

    # Check newly added positional parameters (required ones break existing callers).
    for idx in range(len(b_pos), len(a_pos)):
        ap = a_pos[idx]
        if ap.default_repr is None and not b_has_var_pos:
            reasons.append(
                ("required_param_added", f"added new required parameter `{ap.name}`")
            )

    # Check keyword-only parameters.
    for name, bp in b_kw_only.items():
        ap = a_by_name.get(name)
        if ap is None:
            if not a_has_var_kw:
                reasons.append(
                    ("param_removed", f"removed keyword-only parameter `{name}`")
                )
        else:
            if ap.kind == "pos_only":
                reasons.append(
                    (
                        "param_kind_changed",
                        f"keyword-only parameter `{name}` became positional-only",
                    )
                )
            _check_param_evolution(bp, ap, reasons)

    for name, ap in a_kw_only.items():
        if name not in b_by_name and ap.default_repr is None and not b_has_var_kw:
            reasons.append(
                ("required_param_added", f"added new required keyword-only parameter `{name}`")
            )

    # Return annotation compatibility check.
    if _is_return_type_breaking(before.return_annotation, after.return_annotation):
        reasons.append(
            (
                "return_type_changed",
                f"return type changed from `{before.return_annotation}` to `{after.return_annotation}`",
            )
        )

    return reasons


def _check_param_evolution(
    bp: ParamSpec,
    ap: ParamSpec,
    reasons: list[tuple[str, str]],
) -> None:
    if bp.default_repr is not None and ap.default_repr is None:
        reasons.append(
            (
                "default_removed",
                f"parameter `{bp.name}` lost default value `{bp.default_repr}` and is now required",
            )
        )
    elif (
        bp.default_repr is not None
        and ap.default_repr is not None
        and bp.default_repr != ap.default_repr
    ):
        reasons.append(
            (
                "default_changed",
                f"default value for `{bp.name}` changed from `{bp.default_repr}` to `{ap.default_repr}`",
            )
        )

    if _is_param_type_breaking(bp.annotation, ap.annotation):
        reasons.append(
            (
                "param_type_narrowed",
                f"parameter `{bp.name}` type narrowed/changed from `{bp.annotation}` to `{ap.annotation}`",
            )
        )


def _format_symbol(module_prefix: str | None, qualname: str) -> str:
    return f"{module_prefix}.{qualname}" if module_prefix else qualname


def detect_breaking_changes(
    before_tree: ast.Module | None,
    after_tree: ast.Module | None,
    module_prefix: str | None,
    hunks: HunkSpanIndex,
    *,
    is_deleted: bool = False,
) -> list[ApiBreakingChange]:
    """Compare before/after Python ASTs and return breaking public API changes."""
    if before_tree is None:
        return []

    before_surface = extract_module_surface(before_tree)

    # Deleted file: report removed public top-level exports/functions/classes.
    if is_deleted or after_tree is None:
        return _detect_deleted_module_breaks(before_surface, module_prefix, hunks)

    after_surface = extract_module_surface(after_tree)
    changes: list[ApiBreakingChange] = []

    # 1. Explicit `__all__` export removals
    if before_surface.all_exports is not None and after_surface.all_exports is not None:
        after_all_set = set(after_surface.all_exports)
        all_line = _find_all_line(after_tree) or hunks.anchor_new_line_for_old_span(1, 1)
        for exported in before_surface.all_exports:
            if exported not in after_all_set:
                hunk_id = hunks.find_hunk_id_for_new_span(all_line, all_line)
                changes.append(
                    ApiBreakingChange(
                        symbol=_format_symbol(module_prefix, exported),
                        lookup_name=exported,
                        owner_class=None,
                        item_kind="export",
                        change_kind="export_removed",
                        title=f"Removed `{exported}` from `__all__` public exports",
                        explanation=(
                            f"Symbol `{exported}` was exported in `__all__` before this change "
                            "and is no longer exported."
                        ),
                        remediation_hint=(
                            f"Restore `{exported}` in `__all__` (or keep a deprecated alias) "
                            "and update downstream callers."
                        ),
                        line_start=all_line,
                        line_end=all_line,
                        hunk_id=hunk_id,
                    )
                )

    already_reported_removed = {
        c.lookup_name for c in changes if c.change_kind == "export_removed"
    }

    # 2. Top-level public functions (concrete implementations and `.pyi` overload-only sets)
    all_before_fns = list(
        dict.fromkeys([*before_surface.functions, *before_surface.function_overloads])
    )
    for name in all_before_fns:
        b_fn = before_surface.functions.get(name)
        a_fn = after_surface.functions.get(name)
        b_ovs = before_surface.function_overloads.get(name, ())
        a_ovs = after_surface.function_overloads.get(name, ())

        if a_fn is None and not a_ovs:
            if name in already_reported_removed:
                continue
            ref_fn = b_fn or b_ovs[0]
            anchor = hunks.anchor_new_line_for_old_span(ref_fn.lineno, ref_fn.end_lineno)
            changes.append(
                ApiBreakingChange(
                    symbol=_format_symbol(module_prefix, name),
                    lookup_name=name,
                    owner_class=None,
                    item_kind="function",
                    change_kind="symbol_removed",
                    title=f"Removed public function `{name}`",
                    explanation=f"Public function `{name}` was removed from the module.",
                    remediation_hint=(
                        f"Restore `{name}` as a backwards-compatible wrapper or update all callers."
                    ),
                    line_start=anchor,
                    line_end=anchor,
                    hunk_id=hunks.find_hunk_id_for_old_span(ref_fn.lineno, ref_fn.end_lineno),
                )
            )
            continue

        if b_fn is not None and a_fn is not None:
            reasons = _diff_callable_params(b_fn, a_fn)
            if reasons:
                header_end = min(a_fn.end_lineno, a_fn.lineno + 10)
                if hunks.is_empty() or hunks.overlaps_new_hunk(a_fn.lineno, a_fn.end_lineno):
                    primary_kind = reasons[0][0]
                    details = "; ".join(detail for _, detail in reasons)
                    changes.append(
                        ApiBreakingChange(
                            symbol=_format_symbol(module_prefix, name),
                            lookup_name=name,
                            owner_class=None,
                            item_kind="function",
                            change_kind=primary_kind,
                            title=f"Breaking public signature change on `{name}`",
                            explanation=f"Public function `{name}` signature changed: {details}.",
                            remediation_hint=(
                                "Preserve backwards-compatible parameter names/defaults/types "
                                "or update all callers across the repository."
                            ),
                            line_start=a_fn.lineno,
                            line_end=a_fn.lineno,
                            hunk_id=hunks.find_hunk_id_for_new_span(a_fn.lineno, header_end),
                        )
                    )
        elif b_ovs and a_ovs:
            changes.extend(
                _diff_overload_sets(
                    before_overloads=b_ovs,
                    after_overloads=a_ovs,
                    module_prefix=module_prefix,
                    name=name,
                    owner_class=None,
                    hunks=hunks,
                )
            )

    # 3. Top-level public classes, methods, bases, and dataclass fields
    for cls_name, b_cls in before_surface.classes.items():
        a_cls = after_surface.classes.get(cls_name)
        if a_cls is None:
            if cls_name in already_reported_removed:
                continue
            anchor = hunks.anchor_new_line_for_old_span(b_cls.lineno, b_cls.end_lineno)
            changes.append(
                ApiBreakingChange(
                    symbol=_format_symbol(module_prefix, cls_name),
                    lookup_name=cls_name,
                    owner_class=None,
                    item_kind="class",
                    change_kind="symbol_removed",
                    title=f"Removed public class `{cls_name}`",
                    explanation=f"Public class `{cls_name}` was removed from the module.",
                    remediation_hint=(
                        f"Restore `{cls_name}` (or a compatibility alias) and update all callers."
                    ),
                    line_start=anchor,
                    line_end=anchor,
                    hunk_id=hunks.find_hunk_id_for_old_span(b_cls.lineno, b_cls.end_lineno),
                )
            )
            continue

        # Removed base classes
        removed_bases = [b for b in b_cls.bases if b not in a_cls.bases]
        if removed_bases and (
            hunks.is_empty() or hunks.overlaps_new_hunk(a_cls.lineno, a_cls.end_lineno)
        ):
            removed_desc = ", ".join(f"`{b}`" for b in removed_bases)
            changes.append(
                ApiBreakingChange(
                    symbol=_format_symbol(module_prefix, cls_name),
                    lookup_name=cls_name,
                    owner_class=None,
                    item_kind="class",
                    change_kind="base_removed",
                    title=f"Removed base class from `{cls_name}`",
                    explanation=(
                        f"Public class `{cls_name}` no longer inherits from {removed_desc}."
                    ),
                    remediation_hint=(
                        "Keep the base class inheritance contract or update isinstance/subclass callers."
                    ),
                    line_start=a_cls.lineno,
                    line_end=a_cls.lineno,
                    hunk_id=hunks.find_hunk_id_for_new_span(a_cls.lineno, a_cls.lineno),
                )
            )

        # Dataclass field contract changes (when no custom `__init__` overrides it)
        if b_cls.is_dataclass and a_cls.is_dataclass and "__init__" not in a_cls.methods:
            b_init_synth = CallableSurface(
                name="__init__",
                qualname=f"{cls_name}.__init__",
                owner_class=cls_name,
                is_async=False,
                params=b_cls.dataclass_fields,
                return_annotation=None,
                lineno=b_cls.lineno,
                end_lineno=b_cls.end_lineno,
            )
            a_init_synth = CallableSurface(
                name="__init__",
                qualname=f"{cls_name}.__init__",
                owner_class=cls_name,
                is_async=False,
                params=a_cls.dataclass_fields,
                return_annotation=None,
                lineno=a_cls.lineno,
                end_lineno=a_cls.end_lineno,
            )
            dc_reasons = _diff_callable_params(b_init_synth, a_init_synth)
            if dc_reasons and (
                hunks.is_empty() or hunks.overlaps_new_hunk(a_cls.lineno, a_cls.end_lineno)
            ):
                details = "; ".join(detail for _, detail in dc_reasons)
                changes.append(
                    ApiBreakingChange(
                        symbol=_format_symbol(module_prefix, cls_name),
                        lookup_name=cls_name,
                        owner_class=None,
                        item_kind="class",
                        change_kind=dc_reasons[0][0],
                        title=f"Breaking dataclass field change on `{cls_name}`",
                        explanation=f"Dataclass `{cls_name}` constructor contract changed: {details}.",
                        remediation_hint=(
                            "Add default values for new fields and preserve existing field names/types."
                        ),
                        line_start=a_cls.lineno,
                        line_end=a_cls.lineno,
                        hunk_id=hunks.find_hunk_id_for_new_span(a_cls.lineno, a_cls.end_lineno),
                    )
                )

        # Public methods on class (concrete implementations and `.pyi` overload-only sets)
        all_before_methods = list(
            dict.fromkeys([*b_cls.methods, *b_cls.method_overloads])
        )
        for method_name in all_before_methods:
            b_method = b_cls.methods.get(method_name)
            a_method = a_cls.methods.get(method_name)
            b_m_ovs = b_cls.method_overloads.get(method_name, ())
            a_m_ovs = a_cls.method_overloads.get(method_name, ())

            if a_method is None and not a_m_ovs:
                ref_m = b_method or b_m_ovs[0]
                anchor = hunks.anchor_new_line_for_old_span(
                    ref_m.lineno, ref_m.end_lineno
                )
                changes.append(
                    ApiBreakingChange(
                        symbol=_format_symbol(module_prefix, f"{cls_name}.{method_name}"),
                        lookup_name=method_name,
                        owner_class=cls_name,
                        item_kind="method",
                        change_kind="method_removed",
                        title=f"Removed public method `{cls_name}.{method_name}`",
                        explanation=(
                            f"Public method `{cls_name}.{method_name}` was removed."
                        ),
                        remediation_hint=(
                            f"Restore `{cls_name}.{method_name}` or update all callers."
                        ),
                        line_start=anchor,
                        line_end=anchor,
                        hunk_id=hunks.find_hunk_id_for_old_span(
                            ref_m.lineno, ref_m.end_lineno
                        ),
                    )
                )
                continue

            if b_method is not None and a_method is not None:
                reasons = _diff_callable_params(b_method, a_method)
                if reasons and (
                    hunks.is_empty()
                    or hunks.overlaps_new_hunk(a_method.lineno, a_method.end_lineno)
                ):
                    primary_kind = reasons[0][0]
                    details = "; ".join(detail for _, detail in reasons)
                    header_end = min(a_method.end_lineno, a_method.lineno + 10)
                    changes.append(
                        ApiBreakingChange(
                            symbol=_format_symbol(module_prefix, f"{cls_name}.{method_name}"),
                            lookup_name=method_name,
                            owner_class=cls_name,
                            item_kind="method",
                            change_kind=primary_kind,
                            title=f"Breaking public method signature change on `{cls_name}.{method_name}`",
                            explanation=(
                                f"Public method `{cls_name}.{method_name}` signature changed: {details}."
                            ),
                            remediation_hint=(
                                "Preserve backwards-compatible parameter names/defaults/types "
                                "or update all callers."
                            ),
                            line_start=a_method.lineno,
                            line_end=a_method.lineno,
                            hunk_id=hunks.find_hunk_id_for_new_span(a_method.lineno, header_end),
                        )
                    )
            elif b_m_ovs and a_m_ovs:
                changes.extend(
                    _diff_overload_sets(
                        before_overloads=b_m_ovs,
                        after_overloads=a_m_ovs,
                        module_prefix=module_prefix,
                        name=method_name,
                        owner_class=cls_name,
                        hunks=hunks,
                    )
                )

    return changes


def _diff_overload_sets(
    *,
    before_overloads: tuple[CallableSurface, ...],
    after_overloads: tuple[CallableSurface, ...],
    module_prefix: str | None,
    name: str,
    owner_class: str | None,
    hunks: HunkSpanIndex,
) -> list[ApiBreakingChange]:
    """Compare `@overload`-only sets (such as `.pyi` stubs) so breaking edits to any overload fire."""
    changes: list[ApiBreakingChange] = []
    qualname = f"{owner_class}.{name}" if owner_class else name
    item_kind = "method" if owner_class else "function"

    for idx, b_ov in enumerate(before_overloads):
        # Backwards-compatible if any after-overload satisfies this before-overload.
        if any(not _diff_callable_params(b_ov, a_ov) for a_ov in after_overloads):
            continue

        if idx < len(after_overloads):
            a_ov = after_overloads[idx]
            reasons = _diff_callable_params(b_ov, a_ov)
            if not (
                hunks.is_empty() or hunks.overlaps_new_hunk(a_ov.lineno, a_ov.end_lineno)
            ):
                continue
            primary_kind = reasons[0][0] if reasons else "overload_changed"
            details = "; ".join(detail for _, detail in reasons)
            changes.append(
                ApiBreakingChange(
                    symbol=_format_symbol(module_prefix, qualname),
                    lookup_name=name,
                    owner_class=owner_class,
                    item_kind=item_kind,
                    change_kind=primary_kind,
                    title=f"Breaking overload signature change on `{qualname}`",
                    explanation=(
                        f"Overload #{idx + 1} of `{qualname}` changed incompatibly: {details}."
                    ),
                    remediation_hint=(
                        f"Preserve a compatible `@overload` for `{qualname}` or update all callers."
                    ),
                    line_start=a_ov.lineno,
                    line_end=a_ov.lineno,
                    hunk_id=hunks.find_hunk_id_for_new_span(a_ov.lineno, a_ov.end_lineno),
                )
            )
        else:
            anchor = hunks.anchor_new_line_for_old_span(b_ov.lineno, b_ov.end_lineno)
            changes.append(
                ApiBreakingChange(
                    symbol=_format_symbol(module_prefix, qualname),
                    lookup_name=name,
                    owner_class=owner_class,
                    item_kind=item_kind,
                    change_kind="overload_removed",
                    title=f"Removed `@overload` signature from `{qualname}`",
                    explanation=(
                        f"Overload #{idx + 1} of `{qualname}` was removed with no compatible replacement."
                    ),
                    remediation_hint=(
                        f"Restore the removed `@overload` on `{qualname}` or update callers."
                    ),
                    line_start=anchor,
                    line_end=anchor,
                    hunk_id=hunks.find_hunk_id_for_old_span(b_ov.lineno, b_ov.end_lineno),
                )
            )
    return changes


def _detect_deleted_module_breaks(
    before_surface: ModuleSurface,
    module_prefix: str | None,
    hunks: HunkSpanIndex,
) -> list[ApiBreakingChange]:
    changes: list[ApiBreakingChange] = []
    all_fn_names = list(
        dict.fromkeys([*before_surface.functions, *before_surface.function_overloads])
    )
    for name in all_fn_names:
        b_fn = before_surface.functions.get(name) or before_surface.function_overloads[name][0]
        changes.append(
            ApiBreakingChange(
                symbol=_format_symbol(module_prefix, name),
                lookup_name=name,
                owner_class=None,
                item_kind="function",
                change_kind="symbol_removed",
                title=f"Removed public function `{name}` (file deleted)",
                explanation=f"Deleting this module removes public function `{name}`.",
                remediation_hint=(
                    f"Ensure all callers of `{name}` are migrated or re-export it from a replacement module."
                ),
                line_start=b_fn.lineno,
                line_end=b_fn.lineno,
                hunk_id=hunks.find_hunk_id_for_old_span(b_fn.lineno, b_fn.end_lineno),
            )
        )
    for cls_name, b_cls in before_surface.classes.items():
        changes.append(
            ApiBreakingChange(
                symbol=_format_symbol(module_prefix, cls_name),
                lookup_name=cls_name,
                owner_class=None,
                item_kind="class",
                change_kind="symbol_removed",
                title=f"Removed public class `{cls_name}` (file deleted)",
                explanation=f"Deleting this module removes public class `{cls_name}`.",
                remediation_hint=(
                    f"Ensure all callers of `{cls_name}` are migrated or re-export it."
                ),
                line_start=b_cls.lineno,
                line_end=b_cls.lineno,
                hunk_id=hunks.find_hunk_id_for_old_span(b_cls.lineno, b_cls.end_lineno),
            )
        )
    return changes


def _find_all_line(tree: ast.Module) -> int | None:
    for stmt in tree.body:
        if isinstance(stmt, ast.Assign):
            if any(isinstance(t, ast.Name) and t.id == "__all__" for t in stmt.targets):
                return stmt.lineno
        elif isinstance(stmt, ast.AnnAssign):
            if isinstance(stmt.target, ast.Name) and stmt.target.id == "__all__":
                return stmt.lineno
    return None
