"""Overlay-aware multi-module Python workspace index for AST semantic resolution.

Scans `.py` and `.pyi` files across `repo_root` with in-memory `after_content` overlays
applied (never mutating files on disk) to resolve:
- Module paths (supporting both flat layouts and `src/` layouts)
- Relative and absolute imports plus `__init__.py` re-exports
- Function/method parameter and return type annotations across modules
- Exception type aliases and inheritance chains across modules
"""

from __future__ import annotations

import ast
from dataclasses import dataclass, field
import os
from pathlib import Path, PurePosixPath
from typing import Mapping

from diffvet_python.overlay import SKIP_DIR_NAMES
from diffvet_python.protocol import is_python_path, normalize_rel_path, sanitize_safe_rel_path

BUILTIN_BROAD_EXCEPTIONS = frozenset({"Exception", "BaseException"})

# Narrow standard-library exceptions commonly caught intentionally with a fallback return value.
NARROW_STDLIB_EXCEPTIONS = frozenset(
    {
        "KeyError",
        "IndexError",
        "LookupError",
        "AttributeError",
        "ValueError",
        "TypeError",
        "StopIteration",
        "StopAsyncIteration",
        "FileNotFoundError",
        "IsADirectoryError",
        "NotADirectoryError",
        "PermissionError",
        "FileExistsError",
        "TimeoutError",
        "ZeroDivisionError",
        "OverflowError",
        "UnicodeDecodeError",
        "UnicodeEncodeError",
        "ModuleNotFoundError",
        "ImportError",
        "JSONDecodeError",
    }
)


@dataclass(frozen=True)
class ImportBinding:
    """One bound local name imported from another module."""

    local_name: str
    target_module: str
    imported_name: str | None  # None means module import (`import pkg.mod as alias`)
    lineno: int


@dataclass(frozen=True)
class ParamSummary:
    """Compact parameter metadata for cross-module call checking."""

    name: str
    kind: str  # "pos_only" | "pos_or_kw" | "kw_only" | "var_pos" | "var_kw"
    annotation: str | None
    has_default: bool


@dataclass(frozen=True)
class FunctionSummary:
    """Compact function or method signature summary."""

    name: str
    lineno: int
    is_async: bool
    params: tuple[ParamSummary, ...]
    return_annotation: str | None
    is_method: bool = False
    is_staticmethod: bool = False
    is_classmethod: bool = False


@dataclass(frozen=True)
class ClassSummary:
    """Compact class summary for cross-module type, attribute, and exception resolution."""

    name: str
    lineno: int
    bases: tuple[str, ...]
    methods: dict[str, FunctionSummary]
    attributes: dict[str, str | None]  # attr_name -> normalized annotation or None
    has_dynamic_getattr: bool = False
    is_dataclass: bool = False


@dataclass
class ModuleInfo:
    """Parsed AST and symbol summary for a single Python module in the workspace."""

    rel_path: str
    module_names: tuple[str, ...]
    is_package_init: bool
    source: str
    tree: ast.Module | None
    imports: dict[str, ImportBinding] = field(default_factory=dict)
    from_imports: list[ImportBinding] = field(default_factory=list)
    functions: dict[str, FunctionSummary] = field(default_factory=dict)
    classes: dict[str, ClassSummary] = field(default_factory=dict)
    # name -> tuple of target name expressions (for `Alias = Exception` or `Alias = (A, B)`)
    exception_aliases: dict[str, tuple[str, ...]] = field(default_factory=dict)
    all_exports: tuple[str, ...] | None = None


@dataclass(frozen=True)
class ExceptionResolution:
    """Resolved semantic classification for a caught exception handler expression."""

    is_broad: bool
    is_project_exception: bool
    resolved_names: tuple[str, ...]
    chain_descriptions: tuple[str, ...]


def candidate_module_names(rel_path: str) -> tuple[str, ...]:
    """Derive likely Python dotted module names for a repo-relative `.py`/`.pyi` path."""
    norm = normalize_rel_path(rel_path)
    posix = PurePosixPath(norm)
    parts = list(posix.parts)
    if not parts:
        return ()

    stem = posix.stem
    is_init = stem == "__init__"
    if is_init:
        mod_parts = parts[:-1]
    else:
        mod_parts = parts[:-1] + [stem]

    names: list[str] = []
    if mod_parts:
        full = ".".join(mod_parts)
        names.append(full)
        # Support common `src/<pkg>/...` or `lib/<pkg>/...` layouts.
        if mod_parts[0] in ("src", "lib") and len(mod_parts) > 1:
            stripped = ".".join(mod_parts[1:])
            if stripped not in names:
                names.insert(0, stripped)
    return tuple(names)


def resolve_relative_module(
    current_module: str,
    is_package_init: bool,
    level: int,
    module: str | None,
) -> str:
    """Resolve a relative Python import (`from .foo import bar`) to a dotted module name."""
    if level <= 0:
        return module or ""

    parts = current_module.split(".") if current_module else []
    package_parts = parts if is_package_init else parts[:-1]
    # level == 1 stays in current package; level == 2 pops one parent package, etc.
    pops = level - 1
    if pops > 0:
        if pops >= len(package_parts):
            base_parts: list[str] = []
        else:
            base_parts = package_parts[:-pops]
    else:
        base_parts = list(package_parts)

    if module:
        base_parts.extend(module.split("."))
    return ".".join(p for p in base_parts if p)


def annotation_to_str(node: ast.expr | None) -> str | None:
    """Render an AST type annotation cleanly, stripping whitespace differences."""
    if node is None:
        return None
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value.strip()
    try:
        return ast.unparse(node).strip()
    except (ValueError, TypeError, RecursionError):
        return None


def extract_all_exports(tree: ast.Module) -> tuple[str, ...] | None:
    """Extract static string names declared in module-level `__all__`, if present."""
    exports: list[str] = []
    found = False

    for stmt in tree.body:
        if isinstance(stmt, ast.Assign):
            if any(isinstance(t, ast.Name) and t.id == "__all__" for t in stmt.targets):
                names = _extract_string_sequence(stmt.value)
                if names is not None:
                    found = True
                    exports = list(names)
        elif isinstance(stmt, ast.AnnAssign):
            if isinstance(stmt.target, ast.Name) and stmt.target.id == "__all__":
                if stmt.value is not None:
                    names = _extract_string_sequence(stmt.value)
                    if names is not None:
                        found = True
                        exports = list(names)
        elif isinstance(stmt, ast.AugAssign):
            if (
                isinstance(stmt.target, ast.Name)
                and stmt.target.id == "__all__"
                and isinstance(stmt.op, ast.Add)
            ):
                names = _extract_string_sequence(stmt.value)
                if names is not None:
                    found = True
                    exports.extend(names)

    return tuple(dict.fromkeys(exports)) if found else None


def _extract_string_sequence(node: ast.expr) -> list[str] | None:
    if isinstance(node, (ast.List, ast.Tuple, ast.Set)):
        out: list[str] = []
        for elt in node.elts:
            if isinstance(elt, ast.Constant) and isinstance(elt.value, str):
                out.append(elt.value)
        return out
    return None


def _extract_dotted_name(node: ast.expr) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _extract_dotted_name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return None


def _extract_alias_targets(node: ast.expr) -> tuple[str, ...] | None:
    if isinstance(node, (ast.Name, ast.Attribute)):
        dotted = _extract_dotted_name(node)
        return (dotted,) if dotted else None
    if isinstance(node, ast.Tuple):
        items: list[str] = []
        for elt in node.elts:
            dotted = _extract_dotted_name(elt)
            if not dotted:
                return None
            items.append(dotted)
        return tuple(items) if items else None
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.BitOr):
        left = _extract_alias_targets(node.left)
        right = _extract_alias_targets(node.right)
        if left and right:
            return left + right
    return None


def _decorator_names(decorators: list[ast.expr]) -> set[str]:
    names: set[str] = set()
    for dec in decorators:
        target = dec.func if isinstance(dec, ast.Call) else dec
        dotted = _extract_dotted_name(target)
        if dotted:
            names.add(dotted)
            names.add(dotted.rsplit(".", 1)[-1])
    return names


def _summarize_function(
    node: ast.FunctionDef | ast.AsyncFunctionDef,
    *,
    is_method: bool = False,
) -> FunctionSummary:
    decs = _decorator_names(node.decorator_list)
    is_static = "staticmethod" in decs
    is_cls = "classmethod" in decs

    args = node.args
    pos_only = list(args.posonlyargs)
    pos_or_kw = list(args.args)
    all_pos = pos_only + pos_or_kw
    num_pos_defaults = len(args.defaults)
    first_default_idx = len(all_pos) - num_pos_defaults

    params: list[ParamSummary] = []
    for idx, arg in enumerate(all_pos):
        kind = "pos_only" if idx < len(pos_only) else "pos_or_kw"
        params.append(
            ParamSummary(
                name=arg.arg,
                kind=kind,
                annotation=annotation_to_str(arg.annotation),
                has_default=idx >= first_default_idx,
            )
        )
    if args.vararg is not None:
        params.append(
            ParamSummary(
                name=args.vararg.arg,
                kind="var_pos",
                annotation=annotation_to_str(args.vararg.annotation),
                has_default=True,
            )
        )
    for arg, default in zip(args.kwonlyargs, args.kw_defaults):
        params.append(
            ParamSummary(
                name=arg.arg,
                kind="kw_only",
                annotation=annotation_to_str(arg.annotation),
                has_default=default is not None,
            )
        )
    if args.kwarg is not None:
        params.append(
            ParamSummary(
                name=args.kwarg.arg,
                kind="var_kw",
                annotation=annotation_to_str(args.kwarg.annotation),
                has_default=True,
            )
        )

    return FunctionSummary(
        name=node.name,
        lineno=node.lineno,
        is_async=isinstance(node, ast.AsyncFunctionDef),
        params=tuple(params),
        return_annotation=annotation_to_str(node.returns),
        is_method=is_method,
        is_staticmethod=is_static,
        is_classmethod=is_cls,
    )


def _summarize_class(node: ast.ClassDef) -> ClassSummary:
    decs = _decorator_names(node.decorator_list)
    bases = tuple(
        dotted for base in node.bases if (dotted := _extract_dotted_name(base)) is not None
    )
    methods: dict[str, FunctionSummary] = {}
    attributes: dict[str, str | None] = {}
    has_dynamic_getattr = False

    for stmt in node.body:
        if isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            if stmt.name in ("__getattr__", "__getattribute__"):
                has_dynamic_getattr = True
            methods[stmt.name] = _summarize_function(stmt, is_method=True)
            # Also collect `self.attr = ...` assignments inside `__init__`.
            if stmt.name == "__init__":
                for inner in ast.walk(stmt):
                    if isinstance(inner, ast.AnnAssign):
                        if (
                            isinstance(inner.target, ast.Attribute)
                            and isinstance(inner.target.value, ast.Name)
                            and inner.target.value.id == "self"
                        ):
                            attributes.setdefault(
                                inner.target.attr, annotation_to_str(inner.annotation)
                            )
                    elif isinstance(inner, ast.Assign):
                        for target in inner.targets:
                            if (
                                isinstance(target, ast.Attribute)
                                and isinstance(target.value, ast.Name)
                                and target.value.id == "self"
                            ):
                                attributes.setdefault(target.attr, None)
        elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
            attributes[stmt.target.id] = annotation_to_str(stmt.annotation)
        elif isinstance(stmt, ast.Assign):
            for target in stmt.targets:
                if isinstance(target, ast.Name):
                    attributes.setdefault(target.id, None)

    return ClassSummary(
        name=node.name,
        lineno=node.lineno,
        bases=bases,
        methods=methods,
        attributes=attributes,
        has_dynamic_getattr=has_dynamic_getattr,
        is_dataclass="dataclass" in decs,
    )


def build_module_info(rel_path: str, source: str) -> ModuleInfo:
    """Parse `source` and build a `ModuleInfo` summary for `rel_path`."""
    norm = normalize_rel_path(rel_path)
    mod_names = candidate_module_names(norm)
    primary_mod = mod_names[0] if mod_names else ""
    is_init = PurePosixPath(norm).stem == "__init__"

    try:
        tree = ast.parse(source, filename=norm)
    except SyntaxError:
        return ModuleInfo(
            rel_path=norm,
            module_names=mod_names,
            is_package_init=is_init,
            source=source,
            tree=None,
        )

    info = ModuleInfo(
        rel_path=norm,
        module_names=mod_names,
        is_package_init=is_init,
        source=source,
        tree=tree,
        all_exports=extract_all_exports(tree),
    )

    for stmt in tree.body:
        if isinstance(stmt, ast.Import):
            for alias in stmt.names:
                local = alias.asname or alias.name.split(".", 1)[0]
                target = alias.name if alias.asname else alias.name.split(".", 1)[0]
                binding = ImportBinding(
                    local_name=local,
                    target_module=target,
                    imported_name=None,
                    lineno=stmt.lineno,
                )
                info.imports[local] = binding
                if not alias.asname and "." in alias.name:
                    # Also record full dotted module name so `pkg.mod.fn()` resolves.
                    info.imports[alias.name] = ImportBinding(
                        local_name=alias.name,
                        target_module=alias.name,
                        imported_name=None,
                        lineno=stmt.lineno,
                    )
        elif isinstance(stmt, ast.ImportFrom):
            resolved_mod = resolve_relative_module(
                primary_mod, is_init, stmt.level, stmt.module
            )
            for alias in stmt.names:
                if alias.name == "*":
                    continue
                local = alias.asname or alias.name
                binding = ImportBinding(
                    local_name=local,
                    target_module=resolved_mod,
                    imported_name=alias.name,
                    lineno=stmt.lineno,
                )
                info.imports[local] = binding
                info.from_imports.append(binding)
        elif isinstance(stmt, (ast.FunctionDef, ast.AsyncFunctionDef)):
            info.functions[stmt.name] = _summarize_function(stmt, is_method=False)
        elif isinstance(stmt, ast.ClassDef):
            info.classes[stmt.name] = _summarize_class(stmt)
        elif isinstance(stmt, ast.Assign):
            targets = _extract_alias_targets(stmt.value)
            if targets:
                for tgt in stmt.targets:
                    if isinstance(tgt, ast.Name):
                        info.exception_aliases[tgt.id] = targets
        elif isinstance(stmt, ast.AnnAssign) and isinstance(stmt.target, ast.Name):
            if stmt.value is not None:
                targets = _extract_alias_targets(stmt.value)
                if targets:
                    info.exception_aliases[stmt.target.id] = targets

    return info


class WorkspaceIndex:
    """In-memory multi-module index of Python files across a repository."""

    def __init__(self, modules_by_path: dict[str, ModuleInfo]) -> None:
        self.modules_by_path = modules_by_path
        self.modules_by_name: dict[str, ModuleInfo] = {}
        for mod in modules_by_path.values():
            for name in mod.module_names:
                self.modules_by_name.setdefault(name, mod)

    @classmethod
    def build(
        cls,
        repo_root: Path,
        overlay_contents: Mapping[str, str],
        deleted_paths: frozenset[str] = frozenset(),
    ) -> WorkspaceIndex:
        """Scan `repo_root` and overlay in-memory `after_content` snapshots."""
        modules: dict[str, ModuleInfo] = {}
        resolved_root = repo_root.resolve()

        if resolved_root.is_dir():
            for root, dirs, filenames in os.walk(
                resolved_root, topdown=True, followlinks=False
            ):
                root_path = Path(root)
                dirs[:] = [
                    d
                    for d in dirs
                    if d not in SKIP_DIR_NAMES and not (root_path / d).is_symlink()
                ]
                for filename in filenames:
                    if not is_python_path(filename):
                        continue
                    file_path = root_path / filename
                    if file_path.is_symlink():
                        continue
                    rel = normalize_rel_path(file_path.relative_to(resolved_root).as_posix())
                    if rel in deleted_paths:
                        continue
                    if rel in overlay_contents:
                        source = overlay_contents[rel]
                    else:
                        try:
                            source = file_path.read_text(encoding="utf-8")
                        except OSError:
                            continue
                    modules[rel] = build_module_info(rel, source)

        # Include any newly added/synthetic overlay files not yet on disk.
        for rel, source in overlay_contents.items():
            safe = sanitize_safe_rel_path(rel)
            if not safe or safe in deleted_paths or safe in modules:
                continue
            if not is_python_path(safe):
                continue
            modules[safe] = build_module_info(safe, source)

        return cls(modules)

    def get_module(self, rel_path: str) -> ModuleInfo | None:
        return self.modules_by_path.get(normalize_rel_path(rel_path))

    def lookup_module_by_name(self, module_name: str) -> ModuleInfo | None:
        if not module_name:
            return None
        direct = self.modules_by_name.get(module_name)
        if direct is not None:
            return direct
        # Fallback: try matching trailing suffix (handles nested subproject roots).
        suffix = f".{module_name}"
        for key, mod in self.modules_by_name.items():
            if key.endswith(suffix):
                return mod
        return None

    def resolve_symbol_origin(
        self,
        from_rel_path: str,
        name: str,
        *,
        _depth: int = 0,
    ) -> tuple[ModuleInfo | None, str]:
        """Follow imports and re-exports to find `(defining_module, symbol_name)`."""
        if _depth > 8:
            return None, name
        mod = self.get_module(from_rel_path)
        if mod is None:
            return None, name

        if "." in name:
            head, tail = name.split(".", 1)
            binding = mod.imports.get(head)
            if binding is not None:
                if binding.imported_name is None:
                    target_mod = self.lookup_module_by_name(binding.target_module)
                    if target_mod is not None:
                        return self.resolve_symbol_origin(
                            target_mod.rel_path, tail, _depth=_depth + 1
                        )
                    # Try combined module path e.g. `import pkg` then `pkg.sub.fn`
                    if "." in tail:
                        sub_mod_part, sym_part = tail.rsplit(".", 1)
                        combined = self.lookup_module_by_name(
                            f"{binding.target_module}.{sub_mod_part}"
                        )
                        if combined is not None:
                            return self.resolve_symbol_origin(
                                combined.rel_path, sym_part, _depth=_depth + 1
                            )
                else:
                    # `from pkg import submod` then `submod.fn`
                    combined = self.lookup_module_by_name(
                        f"{binding.target_module}.{binding.imported_name}"
                    )
                    if combined is not None:
                        return self.resolve_symbol_origin(
                            combined.rel_path, tail, _depth=_depth + 1
                        )
            return mod, name

        if name in mod.functions or name in mod.classes or name in mod.exception_aliases:
            return mod, name

        binding = mod.imports.get(name)
        if binding is not None and binding.imported_name is not None:
            target_mod = self.lookup_module_by_name(binding.target_module)
            if target_mod is not None:
                return self.resolve_symbol_origin(
                    target_mod.rel_path, binding.imported_name, _depth=_depth + 1
                )

        return None, name

    def resolve_function(
        self,
        from_rel_path: str,
        dotted_name: str,
    ) -> FunctionSummary | None:
        """Resolve a top-level function call (local or imported) to its signature summary."""
        origin_mod, sym = self.resolve_symbol_origin(from_rel_path, dotted_name)
        if origin_mod is None:
            return None
        return origin_mod.functions.get(sym)

    def resolve_class(
        self,
        from_rel_path: str,
        dotted_name: str,
    ) -> tuple[ModuleInfo | None, ClassSummary | None]:
        """Resolve a class name (local or imported) to `(defining_module, ClassSummary)`."""
        origin_mod, sym = self.resolve_symbol_origin(from_rel_path, dotted_name)
        if origin_mod is None:
            return None, None
        return origin_mod, origin_mod.classes.get(sym)

    def resolve_exception_expr(
        self,
        from_rel_path: str,
        exc_node: ast.expr | None,
    ) -> ExceptionResolution:
        """Semantically resolve an `except <exc_node>:` expression across aliases and subclasses."""
        if exc_node is None:
            return ExceptionResolution(
                is_broad=True,
                is_project_exception=False,
                resolved_names=("BaseException",),
                chain_descriptions=("bare `except:` catches `BaseException`",),
            )

        raw_targets = _extract_alias_targets(exc_node)
        if not raw_targets:
            return ExceptionResolution(
                is_broad=False,
                is_project_exception=False,
                resolved_names=(),
                chain_descriptions=(),
            )

        is_broad = False
        is_project = False
        resolved_names: list[str] = []
        chains: list[str] = []

        for target in raw_targets:
            b, p, names, desc = self._trace_exception_name(
                from_rel_path, target, visited=set()
            )
            if b:
                is_broad = True
            if p:
                is_project = True
            resolved_names.extend(names)
            chains.extend(desc)

        return ExceptionResolution(
            is_broad=is_broad,
            is_project_exception=is_project,
            resolved_names=tuple(dict.fromkeys(resolved_names)),
            chain_descriptions=tuple(dict.fromkeys(chains)),
        )

    def _trace_exception_name(
        self,
        rel_path: str,
        name: str,
        *,
        visited: set[tuple[str, str]],
    ) -> tuple[bool, bool, list[str], list[str]]:
        short = name.rsplit(".", 1)[-1]
        if short in BUILTIN_BROAD_EXCEPTIONS:
            return True, False, [short], [short]
        if short in NARROW_STDLIB_EXCEPTIONS:
            return False, False, [short], []

        origin_mod, sym = self.resolve_symbol_origin(rel_path, name)
        if origin_mod is None:
            return False, False, [name], []

        visit_key = (origin_mod.rel_path, sym)
        if visit_key in visited:
            return False, False, [sym], []
        visited.add(visit_key)

        # Case 1: Type alias (`AppError = Exception` or `CatchAll = (TimeoutError, Exception)`)
        if sym in origin_mod.exception_aliases:
            any_broad = False
            any_project = False
            out_names: list[str] = []
            out_chains: list[str] = []
            for target in origin_mod.exception_aliases[sym]:
                b, p, sub_names, sub_chains = self._trace_exception_name(
                    origin_mod.rel_path, target, visited=visited
                )
                if b:
                    any_broad = True
                if p:
                    any_project = True
                out_names.extend(sub_names)
                if sub_chains:
                    for ch in sub_chains:
                        out_chains.append(f"`{name}` -> {ch}")
                elif b or p:
                    out_chains.append(f"`{name}` -> `{target}`")
            return any_broad, any_project, out_names, out_chains

        # Case 2: User-defined exception subclass (`class DomainError(Exception): ...`)
        cls_summary = origin_mod.classes.get(sym)
        if cls_summary is not None:
            inherits_exception = False
            chains: list[str] = []
            for base in cls_summary.bases:
                b, p, _, sub_chains = self._trace_exception_name(
                    origin_mod.rel_path, base, visited=visited
                )
                if b or p or base.rsplit(".", 1)[-1].endswith("Error"):
                    inherits_exception = True
                    if sub_chains:
                        chains.append(f"`{name}` subclasses {sub_chains[0]}")
                    else:
                        chains.append(f"`{name}` subclasses `{base}`")
            if inherits_exception:
                return False, True, [sym], chains

        return False, False, [sym], []
