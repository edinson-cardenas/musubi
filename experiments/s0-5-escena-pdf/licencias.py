"""S0.5: inventario de licencias de los ensayos desde `cargo metadata`, sin red.

Uso: python licencias.py <Cargo.toml>...  Marca cada paquete cuya licencia no
se satisface solo con MIT o Apache-2.0 (la política de deny.toml), para fijar
excepciones por paquete y versión al integrar. Evalúa la expresión SPDX con
paréntesis y con AND por encima de OR; una expresión que no entiende es un
error. No sustituye a `cargo deny check licenses`.
"""
import json, re, subprocess, sys

ALLOWED = {"MIT", "Apache-2.0"}
TOKEN = re.compile(r"\s*(\(|\)|[A-Za-z0-9.+-]+)")


def tokens(expr):
    # Sintaxis antigua de crates.io: "MIT/Apache-2.0" equivale a OR.
    expr = expr.replace("/", " OR ")
    out, pos = [], 0
    while pos < len(expr.rstrip()):
        match = TOKEN.match(expr, pos)
        if not match:
            raise ValueError(f"expresión SPDX no reconocida: {expr!r}")
        out.append(match.group(1))
        pos = match.end()
    return out


def satisfiable(expr):
    """True si la expresión se cumple usando solo licencias de ALLOWED."""
    items = tokens(expr)
    pos = 0

    def peek():
        return items[pos] if pos < len(items) else None

    def take(expected=None):
        nonlocal pos
        token = peek()
        if token is None or (expected and token != expected):
            raise ValueError(f"expresión SPDX mal formada: {expr!r}")
        pos += 1
        return token

    def atom():
        if peek() == "(":
            take("(")
            value = disjunction()
            take(")")
            return value
        license_id = take()
        if license_id in ("AND", "OR", "WITH", ")"):
            raise ValueError(f"expresión SPDX mal formada: {expr!r}")
        if peek() == "WITH":
            take("WITH")
            take()  # La excepción no amplía las obligaciones.
        return license_id in ALLOWED

    def conjunction():
        value = atom()
        while peek() == "AND":
            take("AND")
            value = atom() and value
        return value

    def disjunction():
        value = conjunction()
        while peek() == "OR":
            take("OR")
            value = conjunction() or value
        return value

    value = disjunction()
    if pos != len(items):
        raise ValueError(f"expresión SPDX mal formada: {expr!r}")
    return value


# Casos fijos del analizador: un error aquí invalida el inventario.
if not __debug__:
    raise SystemExit("ejecutar sin -O ni PYTHONOPTIMIZE: los casos fijos son assert")
assert satisfiable("MIT OR Apache-2.0")
assert satisfiable("MIT/Apache-2.0")
assert satisfiable("Apache-2.0 WITH LLVM-exception OR MIT")
assert not satisfiable("(MIT OR Apache-2.0) AND Unicode-3.0")
assert not satisfiable("(Apache-2.0 OR MIT) AND BSD-3-Clause")
assert satisfiable("Apache-2.0 OR GPL-2.0-only")
assert not satisfiable("BSD-3-Clause")
assert satisfiable("MIT AND (Apache-2.0 OR BSD-3-Clause)")

for manifest in sys.argv[1:]:
    meta = json.loads(subprocess.run(["cargo", "metadata", "--offline", "--locked", "--format-version", "1",
                                      "--filter-platform", "x86_64-pc-windows-msvc", "--manifest-path", manifest], capture_output=True, check=True).stdout)
    # Solo los paquetes del grafo resuelto (x86_64-pc-windows-msvc).
    used = {node["id"] for node in meta["resolve"]["nodes"]}
    pkgs = [p for p in meta["packages"] if p["id"] in used]
    outside = sorted((p["name"], p["version"], p["license"] or "(sin licencia)") for p in pkgs
                     if not p["license"] or not satisfiable(p["license"]))
    gpl = sorted((p["name"], p["version"], p["license"]) for p in pkgs if p["license"] and "GPL" in p["license"])
    print(f"== {manifest}: {len(pkgs)} paquetes; fuera de MIT/Apache-2.0: {len(outside)}")
    for name, version, lic in outside:
        print(f"   {name} {version}: {lic}")
    print("   con GPL/LGPL como alternativa:", "; ".join(f"{n} {v}: {l}" for n, v, l in gpl) or "ninguno")
