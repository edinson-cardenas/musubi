# /// script
# requires-python = ">=3.12"
# dependencies = ["onnxruntime==1.32.0", "numpy==2.6.0", "pillow==13.0.0"]
# ///
"""Valores conocidos de los modelos del OCR inglés, para la clave paddle_ocr de reference.json.

A diferencia de reference-models.py, usa los mismos archivos ONNX: los publica PaddleOCR y no se ha
comparado su exportación con los pesos originales. Comprueban la instalación y el preproceso, que aquí está
escrito aparte. Usa otra versión de ONNX Runtime que Musubi, así que no distinguen entre las dos. Uso:

    python scripts/reference-paddle-ocr.py models/downloads crates/musubi-vision/src/known/lines.png
"""
import hashlib
import json
import sys
from pathlib import Path

import numpy as np
import onnxruntime
from PIL import Image

WEIGHTS = {
    "paddle-ocr-line-detector": "193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8",
    "paddle-ocr-recognizer": "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
}
MEAN = (0.485, 0.456, 0.406)
DEVIATION = (0.229, 0.224, 0.225)


def run(models: Path, name: str, planes: np.ndarray) -> np.ndarray:
    data = (models / name).read_bytes()
    if hashlib.sha256(data).hexdigest() != WEIGHTS[name]:
        sys.exit(f"{name} no es el de la revisión fijada: su SHA-256 no coincide.")
    session = onnxruntime.InferenceSession(data, providers=["CPUExecutionProvider"])
    return session.run(None, {"x": planes[None].astype(np.float32)})[0]


def sample(output: np.ndarray, chosen: list[int]) -> dict:
    """Valores elegidos y el último, con su índice plano."""
    index = sorted({int(i) for i in chosen} | {output.size - 1})
    return {"shape": list(output.shape), "index": index, "value": [float(output.flat[i]) for i in index]}


def main(models: Path, image: Path) -> None:
    gray = np.asarray(Image.open(image).convert("L"), np.float32) / 255
    found = run(models, "paddle-ocr-line-detector", np.stack([(gray - m) / d for m, d in zip(MEAN, DEVIATION)]))
    width = found.shape[3]
    points = [(24, 30), (24, 100), (24, 270), (72, 60), (72, 150), (40, 100), (72, 300)]
    # Los valores intermedios son los que cambian con otra normalización.
    middle = [int(np.abs(found - target).argmin()) for target in (0.3, 0.4, 0.5, 0.6, 0.7)]

    # La primera línea ocupa las 48 filas de arriba, el alto que lee el reconocedor.
    read = run(models, "paddle-ocr-recognizer", np.repeat((gray[None, :48] - 0.5) / 0.5, 3, axis=0))
    best = read[0].argmax(axis=1)
    letters = [step * read.shape[2] + int(token) for step, token in enumerate(best) if token][:7]

    print(json.dumps({
        "line_detector": sample(found, [y * width + x for y, x in points] + middle),
        "recognizer": sample(read, letters),
    }, indent=1))


if __name__ == "__main__":
    main(Path(sys.argv[1]), Path(sys.argv[2]))
