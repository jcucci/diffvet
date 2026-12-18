"""Cross-module Python caller blast-radius scanner (`public_api_impact` metadata).

Resolves direct imports, aliased imports, package `__init__.py` re-exports, module-
qualified calls, class instantiations, and method calls across the workspace so
breaking API findings include accurate `caller_count` and sample `path:Lline` callers.
"""

from __future__ import annotations

import ast
from dataclasses import dataclass

from diffvet_python.api_diff import ApiBreakingChange
from diffvet_python.protocol import normalize_rel_path
from diffvet_python.workspace_index import ModuleInfo, WorkspaceIndex


@dataclass(frozen=True)
class CallerImpact:
    """Impacted repository caller sites for one public API change."""

    caller_count: int = 0
    callers: tuple[str, ...] = ()
    affected_modules: tuple[str, ...] = ()


class CallerImpactScanner:
    """Scans a `WorkspaceIndex` for references/callers impacted by API changes."""

    def __init__(self, index: WorkspaceIndex, *, max_callers: int = 25) -> None:
        self._index = index
        self._max_callers = max(1, max_callers)
        # Map `(defining_rel_path, symbol_name)` -> set of `(reexport_module_name, exported_as)`
        self._reexport_map = self._build_reexport_map()

    def _build_reexport_map(self) -> dict[tuple[str, str], set[tuple[str, str]]]:
        mapping: dict[tuple[str, str], set[tuple[str, str]]] = {}
        for mod in self._index.modules_by_path.values():
            for binding in mod.from_imports:
                if binding.imported_name is None:
                    continue
                target_mod = self._index.lookup_module_by_name(binding.target_module)
                if target_mod is None:
                    continue
                key = (target_mod.rel_path, binding.imported_name)
                for mod_name in mod.module_names:
                    mapping.setdefault(key, set()).add((mod_name, binding.local_name))
        return mapping

    def find_impact(
        self,
        change: ApiBreakingChange,
        defining_rel_path: str,
    ) -> CallerImpact:
        """Find all workspace callers impacted by `change` in `defining_rel_path`."""
        def_rel = normalize_rel_path(defining_rel_path)
        def_mod = self._index.get_module(def_rel)
        def_module_names = set(def_mod.module_names) if def_mod else set()
        if not def_module_names:
            # Handle deleted files where the module is no longer in the after-index.
            from diffvet_python.workspace_index import candidate_module_names

            def_module_names = set(candidate_module_names(def_rel))

        # Target top-level symbol to trace imports for (either the function/class or the owner class).
        top_symbol = change.owner_class or change.lookup_name
        reexport_sources = self._reexport_map.get((def_rel, top_symbol), set())
        is_removal = change.change_kind in (
            "symbol_removed",
            "export_removed",
            "method_removed",
        )

        hit_locations: set[tuple[str, int]] = set()
        affected_modules: set[str] = set()

        for mod in self._index.modules_by_path.values():
            if mod.tree is None:
                continue
            is_same_file = mod.rel_path == def_rel
            file_hits = self._scan_module(
                mod=mod,
                def_module_names=def_module_names,
                reexport_sources=reexport_sources,
                change=change,
                top_symbol=top_symbol,
                is_same_file=is_same_file,
                is_removal=is_removal,
            )
            if file_hits:
                for line in file_hits:
                    hit_locations.add((mod.rel_path, line))
                if not is_same_file and mod.module_names:
                    affected_modules.add(mod.module_names[0])

        sorted_hits = sorted(hit_locations, key=lambda item: (item[0], item[1]))
        callers = tuple(
            f"{path}:L{line}" for path, line in sorted_hits[: self._max_callers]
        )
        return CallerImpact(
            caller_count=len(sorted_hits),
            callers=callers,
            affected_modules=tuple(sorted(affected_modules)),
        )

    def _scan_module(
        self,
        *,
        mod: ModuleInfo,
        def_module_names: set[str],
        reexport_sources: set[tuple[str, str]],
        change: ApiBreakingChange,
        top_symbol: str,
        is_same_file: bool,
        is_removal: bool,
    ) -> set[int]:
        assert mod.tree is not None
        hits: set[int] = set()

        # Local aliases bound directly to `top_symbol` (e.g. `from pkg.mod import foo as f`).
        direct_symbol_aliases: set[str] = set()
        # Local aliases bound to the defining module (e.g. `import pkg.mod as m` or `from pkg import mod`).
        module_aliases: set[str] = set()
        # Import statement line numbers that directly import a removed symbol.
        removal_import_lines: set[int] = set()

        if is_same_file:
            direct_symbol_aliases.add(top_symbol)
        else:
            for binding in mod.imports.values():
                if binding.imported_name is None:
                    if _module_matches(binding.target_module, def_module_names):
                        module_aliases.add(binding.local_name)
                else:
                    # Case A: `from pkg.mod import sym [as alias]`
                    if (
                        _module_matches(binding.target_module, def_module_names)
                        and binding.imported_name == top_symbol
                    ):
                        direct_symbol_aliases.add(binding.local_name)
                        if is_removal and change.owner_class is None:
                            removal_import_lines.add(binding.lineno)
                    # Case B: `from pkg import sym` where `pkg/__init__.py` re-exports `sym`
                    elif any(
                        _module_matches(binding.target_module, {re_mod})
                        and binding.imported_name == re_name
                        for re_mod, re_name in reexport_sources
                    ):
                        direct_symbol_aliases.add(binding.local_name)
                        if is_removal and change.owner_class is None:
                            removal_import_lines.add(binding.lineno)
                    # Case C: `from pkg import mod [as m]` where `pkg.mod` is the defining module
                    elif _module_matches(
                        f"{binding.target_module}.{binding.imported_name}",
                        def_module_names,
                    ):
                        module_aliases.add(binding.local_name)

        if not direct_symbol_aliases and not module_aliases:
            return hits

        if change.owner_class is None:
            # Top-level function, class, or export
            hits |= removal_import_lines
            for node in ast.walk(mod.tree):
                if isinstance(node, ast.Call):
                    if _call_targets_symbol(
                        node.func,
                        direct_symbol_aliases,
                        module_aliases,
                        top_symbol,
                    ):
                        if not (is_same_file and node.lineno == change.line_start):
                            hits.add(node.lineno)
                elif change.item_kind == "class" and isinstance(node, ast.ClassDef):
                    if is_same_file and node.lineno == change.line_start:
                        continue
                    for base in node.bases:
                        if _expr_targets_symbol(
                            base, direct_symbol_aliases, module_aliases, top_symbol
                        ):
                            hits.add(node.lineno)
        else:
            # Method on `change.owner_class` (e.g. `OrderService.create_order` or `__init__`)
            method_name = change.lookup_name
            if method_name == "__init__":
                for node in ast.walk(mod.tree):
                    if isinstance(node, ast.Call):
                        if _call_targets_symbol(
                            node.func,
                            direct_symbol_aliases,
                            module_aliases,
                            change.owner_class,
                        ):
                            if not (is_same_file and node.lineno == change.line_start):
                                hits.add(node.lineno)
            else:
                instance_vars = _collect_instance_var_names(
                    mod.tree,
                    direct_symbol_aliases,
                    module_aliases,
                    change.owner_class,
                )
                subclass_nodes = _collect_subclasses(
                    mod.tree,
                    direct_symbol_aliases,
                    module_aliases,
                    change.owner_class,
                )
                for node in ast.walk(mod.tree):
                    if not isinstance(node, ast.Call):
                        continue
                    if is_same_file and node.lineno == change.line_start:
                        continue
                    func = node.func
                    if not isinstance(func, ast.Attribute) or func.attr != method_name:
                        continue
                    # 1. `ClassName.method(...)` or `mod.ClassName.method(...)`
                    if _expr_targets_symbol(
                        func.value,
                        direct_symbol_aliases,
                        module_aliases,
                        change.owner_class,
                    ):
                        hits.add(node.lineno)
                        continue
                    # 2. `ClassName(...).method(...)`
                    if isinstance(func.value, ast.Call) and _call_targets_symbol(
                        func.value.func,
                        direct_symbol_aliases,
                        module_aliases,
                        change.owner_class,
                    ):
                        hits.add(node.lineno)
                        continue
                    # 3. `instance.method(...)` where `instance` was annotated/instantiated as `ClassName`
                    if isinstance(func.value, ast.Name) and func.value.id in instance_vars:
                        hits.add(node.lineno)
                        continue
                    # 4. `super().method(...)` inside a subclass of `ClassName`
                    if (
                        isinstance(func.value, ast.Call)
                        and isinstance(func.value.func, ast.Name)
                        and func.value.func.id == "super"
                        and any(
                            sub.lineno <= node.lineno <= (getattr(sub, "end_lineno", sub.lineno) or sub.lineno)
                            for sub in subclass_nodes
                        )
                    ):
                        hits.add(node.lineno)

        return hits


def _module_matches(imported_module: str, def_module_names: set[str]) -> bool:
    if not imported_module or not def_module_names:
        return False
    if imported_module in def_module_names:
        return True
    suffix = f".{imported_module}"
    for def_name in def_module_names:
        if def_name.endswith(suffix) or imported_module.endswith(f".{def_name}"):
            return True
    return False


def _dotted(node: ast.expr) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _dotted(node.value)
        return f"{prefix}.{node.attr}" if prefix else None
    return None


def _expr_targets_symbol(
    expr: ast.expr,
    direct_aliases: set[str],
    module_aliases: set[str],
    symbol_name: str,
) -> bool:
    if isinstance(expr, ast.Name):
        return expr.id in direct_aliases
    if isinstance(expr, ast.Attribute) and expr.attr == symbol_name:
        base = _dotted(expr.value)
        if base and base in module_aliases:
            return True
    return False


def _call_targets_symbol(
    func_expr: ast.expr,
    direct_aliases: set[str],
    module_aliases: set[str],
    symbol_name: str,
) -> bool:
    return _expr_targets_symbol(func_expr, direct_aliases, module_aliases, symbol_name)


def _collect_instance_var_names(
    tree: ast.Module,
    direct_aliases: set[str],
    module_aliases: set[str],
    class_name: str,
) -> set[str]:
    """Collect variable/parameter names typed or instantiated as `class_name`."""
    names: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Assign):
            if isinstance(node.value, ast.Call) and _call_targets_symbol(
                node.value.func, direct_aliases, module_aliases, class_name
            ):
                for target in node.targets:
                    if isinstance(target, ast.Name):
                        names.add(target.id)
        elif isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
            if _annotation_mentions_class(
                node.annotation, direct_aliases, module_aliases, class_name
            ):
                names.add(node.target.id)
            elif (
                node.value is not None
                and isinstance(node.value, ast.Call)
                and _call_targets_symbol(
                    node.value.func, direct_aliases, module_aliases, class_name
                )
            ):
                names.add(node.target.id)
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            all_args = (
                list(node.args.posonlyargs)
                + list(node.args.args)
                + list(node.args.kwonlyargs)
            )
            for arg in all_args:
                if arg.annotation is not None and _annotation_mentions_class(
                    arg.annotation, direct_aliases, module_aliases, class_name
                ):
                    names.add(arg.arg)
        elif isinstance(node, ast.ClassDef):
            # Inside the class itself (or a subclass), `self` refers to an instance.
            if node.name in direct_aliases or any(
                _expr_targets_symbol(b, direct_aliases, module_aliases, class_name)
                for b in node.bases
            ):
                names.add("self")
    return names


def _collect_subclasses(
    tree: ast.Module,
    direct_aliases: set[str],
    module_aliases: set[str],
    class_name: str,
) -> list[ast.ClassDef]:
    out: list[ast.ClassDef] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.ClassDef):
            if any(
                _expr_targets_symbol(b, direct_aliases, module_aliases, class_name)
                for b in node.bases
            ):
                out.append(node)
    return out


def _annotation_mentions_class(
    annotation: ast.expr,
    direct_aliases: set[str],
    module_aliases: set[str],
    class_name: str,
) -> bool:
    if isinstance(annotation, ast.Constant) and isinstance(annotation.value, str):
        try:
            annotation = ast.parse(annotation.value, mode="eval").body
        except SyntaxError:
            return annotation.value.strip() in direct_aliases
    if _expr_targets_symbol(annotation, direct_aliases, module_aliases, class_name):
        return True
    if isinstance(annotation, ast.BinOp) and isinstance(annotation.op, ast.BitOr):
        return _annotation_mentions_class(
            annotation.left, direct_aliases, module_aliases, class_name
        ) or _annotation_mentions_class(
            annotation.right, direct_aliases, module_aliases, class_name
        )
    if isinstance(annotation, ast.Subscript):
        base = _dotted(annotation.value) or ""
        if base.rsplit(".", 1)[-1] in ("Optional", "Union", "Annotated"):
            elts = (
                annotation.slice.elts
                if isinstance(annotation.slice, ast.Tuple)
                else [annotation.slice]
            )
            return any(
                _annotation_mentions_class(e, direct_aliases, module_aliases, class_name)
                for e in elts
            )
    return False
