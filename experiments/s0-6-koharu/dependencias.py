"""S0.6: cierre de dependencias de los crates de Koharu a partir de su Cargo.lock.

Uso, desde la raíz del repositorio y en cualquier shell (Python 3.11 o posterior
y `gh` autenticado):
  python -I experiments/s0-6-koharu/dependencias.py experiments/s0-6-koharu/dependencias.txt

Escribe la salida en UTF-8 en la ruta indicada, o en la salida estándar si no
se indica ninguna.

Comprueba que la etiqueta 0.103.1 apunta al commit fijado y que el lockfile de
ese commit tiene el SHA-256 registrado. Si algo no coincide, termina con error.
Los bytes se leen directamente de `gh`, sin pasar por la tubería del shell.

El lockfile no distingue features, plataformas ni dependencias de desarrollo.
Cada cifra es una cota superior del cierre tal como Koharu lo resuelve en su
workspace y cuenta el propio crate. Musubi resolvería sus propias versiones,
sin los parches `[patch.crates-io]` de Koharu, que aquí aparecen como orígenes
git porque el lockfile ya los aplica.
"""
import datetime
import hashlib
import platform
import subprocess
import sys
import tomllib

REPO = "koharu-rs/koharu"
TAG = "0.103.1"
COMMIT = "ec64191331064ba3cb76e31dac7c725086eb496d"
LOCK_SHA256 = "2a4d577ca28edbccb77fe433d857a70f069931a7762442221f6a305fa08d14f5"
ROOTS = ["koharu-scene", "koharu-renderer", "koharu-canvas", "koharu-psd"]
NOTABLE = [
    "reqwest", "hf-hub", "keyring", "age", "libloading", "bindgen", "clang-sys",
    "tokio", "rusqlite", "specta", "tauri", "wgpu", "vello_gpu", "vello_cpu",
    "harfrust", "skrifa", "fontique", "cosmic-text", "krilla", "jieba-rs",
]


def run(*args):
    result = subprocess.run(args, capture_output=True)
    if result.returncode != 0:
        error = result.stderr.decode("utf-8", "replace").strip()
        raise SystemExit(f"falló {args[0]} {args[1]} (código {result.returncode}): {error}")
    return result.stdout


tag = run("gh", "api", f"repos/{REPO}/git/ref/tags/{TAG}", "-q", ".object.type + \" \" + .object.sha")
parts = tag.decode().split()
if len(parts) != 2:
    raise SystemExit(f"respuesta inesperada al resolver la etiqueta {TAG}: {tag!r}")
tag_type, tag_sha = parts
if (tag_type, tag_sha) != ("commit", COMMIT):
    raise SystemExit(f"la etiqueta {TAG} apunta a {tag_type} {tag_sha}, no al commit {COMMIT}")
raw = run("gh", "api", "-H", "Accept: application/vnd.github.raw",
          f"repos/{REPO}/contents/Cargo.lock?ref={COMMIT}")
digest = hashlib.sha256(raw).hexdigest()
if digest != LOCK_SHA256:
    raise SystemExit(f"el Cargo.lock de {COMMIT} tiene SHA-256 {digest}, no {LOCK_SHA256}")
lock = tomllib.loads(raw.decode("utf-8"))
if lock.get("version") != 4:
    raise SystemExit(f"formato de lockfile no previsto: {lock.get('version')!r}")

by_name = {}
for package in lock["package"]:
    by_name.setdefault(package["name"], []).append(package)


def resolve(dependency):
    # Formato del lockfile v4: "nombre", "nombre versión" o "nombre versión (origen)".
    name, _, rest = dependency.partition(" ")
    version, _, source = rest.partition(" ")
    candidates = by_name.get(name, [])
    if version:
        candidates = [c for c in candidates if c["version"] == version]
    if source:
        candidates = [c for c in candidates if f"({c.get('source', '')})" == source]
    if len(candidates) != 1:
        raise SystemExit(f"dependencia ambigua o ausente en el lockfile: {dependency!r}")
    return candidates[0]


def closure(root):
    roots = by_name.get(root, [])
    if len(roots) != 1:
        raise SystemExit(f"{root} no está una sola vez en el lockfile")
    seen, stack = {}, [roots[0]]
    while stack:
        package = stack.pop()
        key = (package["name"], package["version"], package.get("source", ""))
        if key in seen:
            continue
        seen[key] = package
        stack.extend(resolve(d) for d in package.get("dependencies", []))
    return seen


lines = []
lines.append(datetime.datetime.now(datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ"))
lines.append("Musubi (revisión de ejecución): " + run("git", "rev-parse", "HEAD").decode().strip())
lines.append(f"Python {platform.python_version()}")
with open(__file__, "rb") as script:
    lines.append(f"dependencias.py: SHA-256 {hashlib.sha256(script.read()).hexdigest()}")
lines.append(f"Koharu {TAG}: commit {COMMIT}")
lines.append(f"Cargo.lock: SHA-256 {digest}, formato {lock['version']}, {len(lock['package'])} paquetes")
for root in ROOTS:
    packages = closure(root)
    names = sorted({name for name, _, _ in packages})
    groups = {
        "internos": [n for n in names if n.startswith("koharu-") and n != root],
        "origen git": sorted({name for name, _, source in packages if source.startswith("git+")}),
        "-sys": [n for n in names if n.endswith("-sys")],
        "notables": [n for n in NOTABLE if n in names],
        "sin": [n for n in NOTABLE if n not in names],
        "tauri*": [n for n in names if n.startswith("tauri")],
    }
    lines.append(f"== {root}: {len(packages)} paquetes, incluido el propio crate (cota superior)")
    lines.extend(f"   {label}: {' '.join(group) or 'ninguno'}" for label, group in groups.items())

text = "\n".join(lines) + "\n"
if len(sys.argv) > 1:
    with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as out:
        out.write(text)
else:
    sys.stdout.write(text)
