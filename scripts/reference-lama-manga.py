# /// script
# requires-python = ">=3.12"
# dependencies = ["onnxruntime==1.32.0", "numpy==2.6.0", "pillow==13.0.0"]
# ///
"""Valores conocidos del modelo de relleno, para la clave lama_manga de reference.json.

Como reference-paddle-ocr.py, usa el mismo archivo ONNX que se instala: comprueba la instalación y la forma de
las entradas, no la conversión. Uso:

    python scripts/reference-lama-manga.py models/downloads crates/musubi-vision/src/known/page.png
"""
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime
from PIL import Image

NAME = "lama-manga"
SHA256 = "4512adab295ee5a5e02ccd1bdf8d45dccbac88309d9cff1532ffd5de876f02a4"
SIDE = 512
# El hueco corta la trama, el borde de la viñeta y un globo.
ROWS, COLUMNS = slice(180, 320), slice(270, 450)


def main(models: Path, page: Path) -> None:
    data = (models / NAME).read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA256:
        sys.exit(f"{NAME} no es el de la revisión fijada: su SHA-256 no coincide.")
    session = onnxruntime.InferenceSession(data, providers=["CPUExecutionProvider"])
    gray = np.asarray(Image.open(page).convert("L"), np.float32)[:SIDE, :SIDE] / 255
    mask = np.zeros((SIDE, SIDE), np.float32)
    mask[ROWS, COLUMNS] = 1
    image = np.where(mask > 0, 0, gray).astype(np.float32)
    found = session.run(None, {"image": np.repeat(image[None, None], 3, axis=1), "mask": mask[None, None]})[0]
    # Dentro del hueco, los valores intermedios son los que más cambian; fuera, uno del globo y otro del borde.
    hole = np.where(mask > 0, found[0, 0], np.inf)
    index = {int(np.abs(hole - target).argmin()) for target in (0.1, 0.25, 0.4, 0.55, 0.7, 0.85)}
    index |= {190 * SIDE + 430, 309 * SIDE + 400, 250 * SIDE + 350, 100 * SIDE + 490, 309 * SIDE + 100, found.size - 1}
    index = sorted(index)
    print(json.dumps({"shape": list(found.shape), "index": index, "value": [float(found.flat[i]) for i in index]}, indent=1))


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
