"""Check that a binding crate's lint table is the workspace's in Cargo.toml.

The bindings are workspaces of their own, so they cannot inherit `[workspace.lints]`; each
keeps a copy, as its `[lints]`, or as its own `[workspace.lints]` where it has several crates,
and this fails when a copy has drifted. Run from the repository root with the binding
manifests to check, e.g. `python3 .github/lints-agree.py js/rust/Cargo.toml`.
"""

import sys
import tomllib
from typing import Any


def load(path: str) -> dict[str, Any]:
    """Read a TOML file."""
    with open(path, "rb") as file:
        return tomllib.load(file)


def main() -> int:
    """Compare each manifest's `[lints]` with the root's `[workspace.lints]`."""
    shared: dict[str, Any] = load("Cargo.toml")["workspace"]["lints"]
    failed = False
    for manifest in sys.argv[1:]:
        loaded = load(manifest)
        copy: dict[str, Any] = loaded.get("workspace", {}).get("lints") or loaded.get(
            "lints", {}
        )
        for tool in sorted(set(shared) | set(copy)):
            want: dict[str, Any] = shared.get(tool, {})
            have: dict[str, Any] = copy.get(tool, {})
            for lint in sorted(set(want) | set(have)):
                if want.get(lint) != have.get(lint):
                    failed = True
                    print(
                        f"{manifest}: {tool}::{lint} is {have.get(lint)!r}, "
                        f"Cargo.toml has {want.get(lint)!r}"
                    )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
