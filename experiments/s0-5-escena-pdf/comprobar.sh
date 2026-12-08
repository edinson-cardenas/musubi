#!/usr/bin/env bash
# S0.5: comprobaciones mecánicas y dos corridas completas en directorios nuevos,
# con cada comando registrado antes de su salida.
# Uso, en Git Bash desde cualquier punto del repositorio:
#   bash experiments/s0-5-escena-pdf/comprobar.sh <etiqueta>
# La etiqueta solo admite letras, dígitos, «.», «_» y «-», y no puede empezar
# por «.». Requiere las fuentes verificadas en target/spikes/s0-5-fuentes-origen/,
# pdftotext (xpdf 4.06) en el PATH, Python con Pillow 13.0.0 (PYTHON elige el
# intérprete; por defecto, python) y la caché de crates. Escribe todo en
# target/spikes/s0-5-<etiqueta>/ y termina con código 1 si falla algún paso.
set -uo pipefail
LABEL="${1:?etiqueta}"
[[ "$LABEL" =~ ^[A-Za-z0-9_-][A-Za-z0-9._-]*$ ]] || { echo "etiqueta no válida: $LABEL" >&2; exit 2; }
REPO="$(git rev-parse --show-toplevel)" || exit 2
cd "$REPO" || exit 2
PYTHON="${PYTHON:-python}"
export CARGO_TARGET_DIR="$REPO/target/spikes/build"
OUT="target/spikes/s0-5-$LABEL"
test ! -e "$OUT" || { echo "$OUT ya existe" >&2; exit 2; }
case "$(realpath -m "$OUT")/" in
  "$(realpath -m target)"/*) ;;
  *) echo "$OUT no está bajo target/" >&2; exit 2 ;;
esac
mkdir -p "$OUT"
LOG="$OUT/comprobaciones.txt"
exec >"$LOG" 2>&1
FAILED=()
fail() { FAILED+=("$1"); echo "FALLO: $1"; }
export PS4='$ '
set -x
date -u +%Y-%m-%dT%H:%M:%SZ
git rev-parse HEAD
git status --short
rustc -V
cargo -V
"$PYTHON" -c 'import sys, PIL; print(sys.executable); print("Python", sys.version.split()[0], "Pillow", PIL.__version__)'
command -v pdftotext
pdftotext -v
sha256sum experiments/s0-5-escena-pdf/comprobar.sh experiments/s0-5-escena-pdf/licencias.py experiments/s0-5-escena-pdf/*/Cargo.lock experiments/s0-5-escena-pdf/*/Cargo.toml experiments/s0-5-escena-pdf/*/src/main.rs experiments/s0-5-segmentation/segmentation.py experiments/s0-5-segmentation/requirements.txt
if ! sha256sum -c <<'EOF'
d636e4683231f931eda222d588e944d082bfd3bdba02f928bee461c0f185b251  target/spikes/s0-5-fuentes-origen/Lato-Regular.ttf
74ba064d03f1f1c4a952da936c3eb71866c34404916734de3cae73b34357e59e  target/spikes/s0-5-fuentes-origen/Lato-OFL.txt
7d5fb73b7ca67a6798101741f5d280a3d016a56a197afcd4199dbb57b4b82a21  target/spikes/s0-5-fuentes-origen/NotoSansSymbols2-Regular.ttf
b118dd41337806a5d4797052c77caf3bd096aed783e5eb21b4d11154351e1ac0  target/spikes/s0-5-fuentes-origen/NotoSansSymbols2-OFL.txt
EOF
then
  echo "FALLO: fuente o licencia ausente o alterada" >&2
  exit 1
fi
for c in escena krilla verificacion; do
  m=experiments/s0-5-escena-pdf/$c/Cargo.toml
  cargo fmt --manifest-path $m -- --check && echo "fmt $c: ok" || fail "fmt $c"
  touch experiments/s0-5-escena-pdf/$c/src/main.rs
  cargo clippy --offline --locked --release --manifest-path $m --all-targets -- -D warnings && echo "clippy $c: ok" || fail "clippy $c"
  cargo build --offline --locked --release --manifest-path $m && echo "build $c: ok" || fail "build $c"
  cargo tree --offline --locked --manifest-path $m -i zlib-rs -e features
done
"$PYTHON" experiments/s0-5-escena-pdf/licencias.py experiments/s0-5-escena-pdf/{escena,krilla,verificacion}/Cargo.toml || fail "licencias"
if ((${#FAILED[@]})); then
  set +x
  echo "RESULTADO: no se ejecutan las corridas; fallos: ${FAILED[*]}"
  exit 1
fi
B="$CARGO_TARGET_DIR/release"
VARIANTS=(per-glyph actual-text actual-text-wrong actual-text-empty shift-0.5 shift-0.75 shift-1 shift-y-1
  shift-1.5 shift-y-1.5 shift-2 scale-1.02 rotate-1 glyph-rotate-1 skew-0.05 mirror gid0 tounicode)
SPECS=(printpdf==subsetting krilla krilla-per-glyph
  krilla-actual-text==xpdf_raw_phrases
  krilla-actual-text-wrong==unicode_per_glyph,xpdf_raw_phrases
  krilla-actual-text-empty==unicode_per_glyph
  krilla-shift-0.5 krilla-shift-0.75 krilla-shift-1 krilla-shift-y-1
  krilla-shift-1.5==geometry krilla-shift-y-1.5==geometry
  krilla-shift-2==geometry,ink_lines,ink_page
  krilla-scale-1.02==geometry krilla-rotate-1==geometry
  krilla-glyph-rotate-1==geometry krilla-skew-0.05==geometry
  krilla-mirror==geometry,ink_lines,ink_page
  krilla-gid0==glyph_outline,ink_lines,ink_page,lopdf_character_order,unicode_per_glyph,xpdf_raw_phrases
  krilla-tounicode==lopdf_character_order,unicode_per_glyph,xpdf_raw_phrases)
for run in a b; do
  W="$OUT/corrida-$run"
  mkdir -p "$W/fonts"
  cp target/spikes/s0-5-fuentes-origen/Lato-Regular.ttf target/spikes/s0-5-fuentes-origen/Lato-OFL.txt target/spikes/s0-5-fuentes-origen/NotoSansSymbols2-Regular.ttf target/spikes/s0-5-fuentes-origen/NotoSansSymbols2-OFL.txt "$W/fonts/" || fail "fuentes $run"
  "$B/musubi-s0-5-typeset.exe" "$W" || fail "escena $run"
  "$B/musubi-s0-5-krilla.exe" "$W" || fail "krilla $run"
  for v in "${VARIANTS[@]}"; do
    "$B/musubi-s0-5-krilla.exe" "$W" "$v" || fail "krilla $v $run"
  done
  "$B/musubi-s0-5-check.exe" "$W" "${SPECS[@]}" || fail "verificacion $run"
  "$PYTHON" experiments/s0-5-segmentation/segmentation.py --output "$W/segmentacion" > /dev/null || fail "segmentacion $run"
  (cd "$W" && find evidence segmentacion -type f | sort | xargs sha256sum) > "$OUT/hashes-$run.txt" || fail "hashes $run"
done
diff "$OUT/hashes-a.txt" "$OUT/hashes-b.txt" && echo "corridas a y b: idénticas" || fail "corridas distintas"
wc -l < "$OUT/hashes-a.txt"
cat "$OUT/hashes-a.txt"
set +x
if ((${#FAILED[@]})); then
  echo "RESULTADO: fallos: ${FAILED[*]}"
  exit 1
fi
echo "RESULTADO: todo aprobado"
