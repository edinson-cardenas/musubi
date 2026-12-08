"""S0.5: genera y compara seis pruebas de segmentación, sin datos externos.

Casos: globo cerrado, globos unidos por un cuello estrecho, globos unidos por
un cuello ancho (razón > 0,30), globo abierto, fondo complejo y arte protegido
sobre el texto. La limpieza pasa por una compuerta que solo acepta máscaras
aptas o confirmadas por el editor; las máscaras provisionales se le entregan
y debe rechazarlas.
"""

import argparse
from collections import deque
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import platform
import sys

import PIL
from PIL import Image, ImageDraw, ImageFilter


# Las comprobaciones usan assert: con -O o PYTHONOPTIMIZE no se ejecutarían.
if not __debug__:
    raise SystemExit("ejecutar sin -O ni PYTHONOPTIMIZE: las comprobaciones son assert")

REPO_TARGET = Path(__file__).resolve().parents[2] / "target"
WIDTH, HEIGHT = 240, 160
BACKGROUND_THRESHOLD = 208
CLEAN_DILATION = 2
MAX_NECK_RATIO = 0.30

Point = tuple[int, int]
Box = tuple[int, int, int, int]
Pixels = set[Point]


@dataclass
class Fixture:
    name: str
    page: Image.Image
    crop: Box
    texts: tuple[Box, ...]
    reference: tuple[Pixels, ...]
    protected: Pixels
    expected_status: str


def new_mask() -> Image.Image:
    return Image.new("L", (WIDTH, HEIGHT))


def points(mask: Image.Image) -> Pixels:
    raw = mask.tobytes()
    return {(index % WIDTH, index // WIDTH) for index, value in enumerate(raw) if value}


def image(points_: Pixels) -> Image.Image:
    mask = new_mask()
    for point in points_:
        mask.putpixel(point, 255)
    return mask


def box_pixels(box: Box):
    x0, y0, x1, y1 = box
    return ((x, y) for y in range(y0, y1) for x in range(x0, x1))


def ellipse(box: Box) -> Image.Image:
    mask = new_mask()
    ImageDraw.Draw(mask).ellipse(box, fill=255)
    return mask


def render_balloon(interior: Image.Image) -> Image.Image:
    page = Image.new("L", (WIDTH, HEIGHT), 154)
    page.paste(31, mask=interior.filter(ImageFilter.MaxFilter(7)))
    page.paste(246, mask=interior)
    return page


def make_fixtures():
    closed = new_mask()
    ImageDraw.Draw(closed).polygon(
        [(35, 56), (66, 31), (120, 29), (174, 45), (198, 78), (181, 109),
         (147, 119), (124, 132), (111, 118), (63, 112), (35, 91)],
        fill=255,
    )
    # La tinta empieza en x=36 junto al borde x=35. El rectángulo protegido
    # se superpone al extremo opuesto del margen dilatado.
    yield Fixture("cerrado", render_balloon(closed), (25, 20, 208, 141),
                  ((35, 65, 141, 83),), (points(closed),),
                  set(box_pixels((138, 70, 145, 75))), "apta")

    joined = ellipse((24, 38, 113, 119))
    draw = ImageDraw.Draw(joined)
    draw.ellipse((127, 34, 218, 123), fill=255)
    draw.rectangle((109, 76, 131, 82), fill=255)
    left, right = set(), set()
    # El límite anotado se fija por el diseño de la página, independiente del estimador.
    for point in points(joined):
        (left if point[0] < 120 else right).add(point)
    yield Fixture("unido", render_balloon(joined), (14, 24, 228, 134),
                  ((53, 65, 85, 86), (155, 65, 187, 86)), (left, right), set(), "apta")

    # Mismos globos con un puente de 39 px: el cuello supera la razón máxima.
    wide = ellipse((24, 38, 113, 119))
    draw = ImageDraw.Draw(wide)
    draw.ellipse((127, 34, 218, 123), fill=255)
    draw.rectangle((105, 60, 135, 98), fill=255)
    left, right = set(), set()
    for point in points(wide):
        (left if point[0] < 120 else right).add(point)
    yield Fixture("unido-cuello-ancho", render_balloon(wide), (14, 24, 228, 134),
                  ((53, 65, 85, 86), (155, 65, 187, 86)), (left, right), set(), "provisional")

    open_reference = ellipse((44, 35, 194, 120))
    opened = render_balloon(open_reference)
    ImageDraw.Draw(opened).rectangle((183, 65, WIDTH - 1, 89), fill=246)
    yield Fixture("abierto", opened, (31, 24, 210, 133),
                  ((93, 61, 146, 82),), (points(open_reference),), set(), "provisional")

    complex_reference = ellipse((45, 29, 195, 135))
    textured = Image.new("L", (WIDTH, HEIGHT))
    for x, y in box_pixels((0, 0, WIDTH, HEIGHT)):
        shade = (11 * x + 7 * y + (x ^ y)) % 54
        textured.putpixel((x, y), (148 if complex_reference.getpixel((x, y)) else 127) + shade)
    yield Fixture("fondo-complejo", textured, (33, 19, 207, 145),
                  ((95, 65, 145, 86),), (points(complex_reference),), set(), "ausente")

    # El arte protegido cubre parte del primer trazo del texto.
    yield Fixture("arte-protegido", render_balloon(closed), (25, 20, 208, 141),
                  ((35, 65, 141, 83),), (points(closed),),
                  set(box_pixels((60, 64, 80, 72))), "apta")


def add_text(fixture: Fixture) -> Pixels:
    ink = new_mask()
    draw = ImageDraw.Draw(ink)
    for x0, y0, x1, y1 in fixture.texts:
        draw.rectangle((x0 + 1, y0 + 1, x1 - 1, y0 + 4), fill=255)
        draw.rectangle((x0 + 3, y1 - 6, x1 - 2, y1 - 2), fill=255)
    if fixture.protected:
        fixture.page.paste(84, mask=image(fixture.protected))
    fixture.page.paste(34, mask=ink)
    return points(ink)


def flood(available: Pixels, seeds) -> Pixels:
    visited = {point for point in seeds if point in available}
    queue = deque(visited)
    while queue:
        x, y = queue.popleft()
        for neighbor in ((x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)):
            if neighbor in available and neighbor not in visited:
                visited.add(neighbor)
                queue.append(neighbor)
    return visited


def center(text: Box) -> Point:
    x0, y0, x1, y1 = text
    return ((x0 + x1) // 2, (y0 + y1) // 2)


def seed(text: Box) -> Point:
    return (center(text)[0], text[3] + 2)


def preview_masks(texts: tuple[Box, ...]) -> tuple[Pixels, ...]:
    return tuple(points(ellipse((x0 - 15, y0 - 14, x1 + 15, y1 + 14)))
                 for x0, y0, x1, y1 in texts)


def split_at_neck(component: Pixels, crop: Box, texts: tuple[Box, ...]):
    """Devuelve (máscaras o None, diagnóstico) para dos textos unidos."""
    if len(texts) != 2 or texts[0][2] >= texts[1][0]:
        return None, {"razon": "sin dos textos separados horizontalmente"}
    heights = {x: 0 for x in range(crop[0], crop[2])}
    for x, _ in component:
        heights[x] += 1
    gap = range(texts[0][2], texts[1][0])
    minimum = min(heights[x] for x in gap)
    bottlenecks = [x for x in gap if heights[x] == minimum]
    if not minimum or bottlenecks[-1] - bottlenecks[0] + 1 != len(bottlenecks):
        return None, {"razon": "estrechamiento discontinuo"}
    ratio = minimum / min(heights[center(text)[0]] for text in texts)
    cut = (bottlenecks[0] + bottlenecks[-1] + 1) // 2
    diagnostic = {"corte_x": cut, "razon_de_cuello": round(ratio, 6)}
    if ratio > MAX_NECK_RATIO:
        return None, {"razon": "cuello ancho", **diagnostic}
    masks = ({(x, y) for x, y in component if x < cut},
             {(x, y) for x, y in component if x >= cut})
    if not all(set(box_pixels(text)) <= mask for text, mask in zip(texts, masks, strict=True)):
        return None, {"razon": "el corte atraviesa una caja de texto", **diagnostic}
    return masks, {"razon": "estrechamiento continuo", **diagnostic}


def classify(page: Image.Image, crop: Box, texts: tuple[Box, ...]):
    x0, y0, x1, y1 = crop
    domain = set(box_pixels(crop))
    boundary = {(x, y) for x, y in domain if x in (x0, x1 - 1) or y in (y0, y1 - 1)}
    white = {point for point in domain if page.getpixel(point) >= BACKGROUND_THRESHOLD}
    seeds = [seed(text) for text in texts]
    if not all(point in white for point in seeds):
        return "ausente", (), {"razon": "sin semilla de fondo clara"}
    component = flood(white, seeds[:1])
    if component & boundary:
        return "provisional", preview_masks(texts), {"razon": "desborde hacia el borde de la caja"}
    filled = domain - flood(domain - component, boundary)
    compact = points(image(filled).filter(ImageFilter.MedianFilter(3))) | filled.intersection(white)
    if len(seeds) == 1 and set(box_pixels(texts[0])) <= compact:
        return "apta", (compact,), {"razon": "contorno cerrado y caja de texto contenida"}
    if not all(point in compact for point in seeds):
        return "provisional", preview_masks(texts), {"razon": "semilla fuera de la región"}
    masks, diagnostic = split_at_neck(compact, crop, texts)
    if masks is not None:
        return "apta", masks, diagnostic
    return "provisional", preview_masks(texts), diagnostic


def cleaning_gate(status: str, masks: tuple[Pixels, ...], confirmed=None):
    """Área que la limpieza puede usar: máscara apta o confirmada por el editor.

    Recibe también las máscaras provisionales y las rechaza (§6.4.2).
    """
    if confirmed is not None:
        return set().union(*confirmed), "confirmada_por_editor"
    if status == "apta":
        return set().union(*masks), "apta"
    return None, "bloqueada"


def clean(page: Image.Image, ink: Pixels, aperture, protected: Pixels):
    """Rellena el texto dilatado dentro de la apertura y fuera del arte protegido."""
    original = page.convert("RGB")
    cleaned = original.copy()
    dilated = points(image(ink).filter(ImageFilter.MaxFilter(2 * CLEAN_DILATION + 1)))
    authorized = (dilated & aperture) - protected if aperture is not None else set()
    cleaned.paste((246, 246, 246), mask=image(authorized))
    changed = {point for point in box_pixels((0, 0, WIDTH, HEIGHT))
               if original.getpixel(point) != cleaned.getpixel(point)}
    return original, cleaned, dilated, authorized, changed


def iou(actual: Pixels, expected: Pixels) -> float:
    return len(actual & expected) / len(actual | expected)


def inspect_fixture(fixture: Fixture, output: Path):
    ink = add_text(fixture)
    status, masks, diagnostic = classify(fixture.page, fixture.crop, fixture.texts)
    assert status == fixture.expected_status, (fixture.name, status)
    if status == "ausente":
        assert not masks, (fixture.name, status)
    else:
        assert len(masks) == len(fixture.texts) and all(masks), (fixture.name, status)
    aperture, gate = cleaning_gate(status, masks)
    assert (gate == "apta") == (status == "apta"), fixture.name
    original, cleaned, dilated, authorized, changed = clean(
        fixture.page, ink, aperture, fixture.protected)
    annotated_interior = set().union(*fixture.reference)
    reference_authorized = (dilated & annotated_interior) - fixture.protected if status == "apta" else set()
    assert authorized == reference_authorized, fixture.name
    assert not changed - reference_authorized and not changed & fixture.protected
    if status == "apta":
        assert changed, fixture.name
    else:
        assert original.tobytes() == cleaned.tobytes(), fixture.name
    incidents = [] if status == "apta" else ["MissingBubbleMask"]
    uncovered = ink - authorized
    if status == "apta" and uncovered & fixture.protected:
        incidents.append("ProtectedArtOverlap")
    assert ("ProtectedArtOverlap" in incidents) == (fixture.name == "arte-protegido"), fixture.name
    if status == "apta":
        # Todo el texto fuera del arte protegido queda cubierto.
        assert not uncovered - fixture.protected, fixture.name
    if fixture.name == "unido-cuello-ancho":
        assert diagnostic["razon"] == "cuello ancho", diagnostic
        assert diagnostic["razon_de_cuello"] > MAX_NECK_RATIO, diagnostic
    # Rama de edición: una máscara confirmada por el editor sí habilita la limpieza.
    confirmed = None
    if status == "provisional":
        editor_aperture, editor_gate = cleaning_gate(status, masks, confirmed=fixture.reference)
        _, edited, _, editor_authorized, editor_changed = clean(
            fixture.page, ink, editor_aperture, fixture.protected)
        assert editor_gate == "confirmada_por_editor" and editor_changed, fixture.name
        # Oráculo independiente de clean(): los píxeles que cambian en la página
        # están dentro del globo anotado y fuera del arte protegido, y todo el
        # texto dentro del globo queda cubierto.
        assert not editor_changed - (annotated_interior - fixture.protected), fixture.name
        assert not (ink & annotated_interior) - fixture.protected - editor_changed, fixture.name
        confirmed = {
            "pixeles_autorizados": len(editor_authorized),
            "pixeles_cambiados": len(editor_changed),
            "cambios_fuera_de_area_autorizada": len(editor_changed - editor_authorized),
            "resultado_rgb_sha256": sha256(edited.tobytes()).hexdigest(),
        }
    if fixture.name == "cerrado":
        outside_edge, protected_pixel, inside_ink = (34, 68), (139, 70), (36, 68)
        assert outside_edge in dilated - annotated_interior
        assert protected_pixel in dilated & annotated_interior & fixture.protected
        assert all(original.getpixel(point) == cleaned.getpixel(point)
                   for point in (outside_edge, protected_pixel))
        assert inside_ink in ink & changed

    prefix = output / fixture.name
    original.save(prefix.with_suffix(".original.png"))
    cleaned.save(prefix.with_suffix(".resultado.png"))
    image(authorized).save(prefix.with_suffix(".autorizada.png"))
    image(fixture.protected).save(prefix.with_suffix(".protegida.png"))
    image(ink).save(prefix.with_suffix(".texto-referencia.png"))
    overlap = []
    false_positives = []
    false_negatives = []
    neighboring_pixels = []
    for index, reference in enumerate(fixture.reference, start=1):
        actual = masks[index - 1] if index <= len(masks) else set()
        image(reference).save(prefix.with_suffix(f".{index}.referencia.png"))
        image(actual).save(prefix.with_suffix(f".{index}.candidata.png"))
        overlap.append(round(iou(actual, reference), 6))
        false_positives.append(len(actual - reference))
        false_negatives.append(len(reference - actual))
        neighboring_pixels.append(sum(len(actual & other) for other in fixture.reference
                                      if other is not reference))
    assert not any(neighboring_pixels), fixture.name
    return {
        "caso": fixture.name,
        "estado": status,
        "incidencias": incidents,
        "compuerta_de_limpieza": gate,
        "detalle": diagnostic,
        "caja_globo": fixture.crop,
        "cajas_texto": fixture.texts,
        "iou_por_globo": overlap,
        "falsos_positivos_por_globo_px": false_positives,
        "falsos_negativos_por_globo_px": false_negatives,
        "pixeles_de_otro_globo_en_candidata": neighboring_pixels,
        "pixeles_autorizados": len(authorized),
        "pixeles_cambiados": len(changed),
        "cambios_fuera_de_area_autorizada": len(changed - reference_authorized),
        "pixeles_dilatados_fuera_del_globo_anotado": len(dilated - annotated_interior),
        "pixeles_protegidos_en_area_candidata": len(dilated & (aperture or set()) & fixture.protected),
        "cambios_protegidos": len(changed & fixture.protected),
        "texto_sin_cubrir_px": len(uncovered),
        "texto_protegido_sin_cubrir_px": len(uncovered & fixture.protected),
        "limpieza_con_mascara_confirmada": confirmed,
        "original_rgb_sha256": sha256(original.tobytes()).hexdigest(),
        "resultado_rgb_sha256": sha256(cleaned.tobytes()).hexdigest(),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True, type=Path)
    output = parser.parse_args().output.resolve()
    if not output.is_relative_to(REPO_TARGET.resolve()):
        raise SystemExit(f"{output} no está dentro de {REPO_TARGET}")
    output.mkdir(parents=True, exist_ok=True)
    cases = [inspect_fixture(fixture, output) for fixture in make_fixtures()]
    overlap = [value for case in cases for value in case["iou_por_globo"]]
    approved_overlap = [value if case["estado"] == "apta" else 0
                        for case in cases for value in case["iou_por_globo"]]
    metrics = {"muestra": "s0.5-sintetica-v3",
               "entorno": {"python": platform.python_version(), "pillow": PIL.__version__,
                           "sistema": platform.platform(), "byteorder": sys.byteorder},
               "pagina_px": [WIDTH, HEIGHT],
               "umbral_luminancia": BACKGROUND_THRESHOLD, "razon_maxima_de_cuello": MAX_NECK_RATIO,
               "dilatacion_px": CLEAN_DILATION,
               "iou_media_todas_las_candidatas": round(sum(overlap) / len(overlap), 6),
               "iou_media_solo_aptas_con_cero_para_las_demas": round(sum(approved_overlap) / len(overlap), 6),
               "casos": cases}
    result = json.dumps(metrics, ensure_ascii=False, indent=2) + "\n"
    (output / "metrics.json").write_text(result, encoding="utf-8")
    print(result, end="")


if __name__ == "__main__":
    main()
