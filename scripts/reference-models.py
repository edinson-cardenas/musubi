# /// script
# requires-python = ">=3.12"
# dependencies = ["torch==2.16.0", "transformers==4.49.0", "numpy==2.6.0", "pillow==13.0.0", "safetensors==0.8.0"]
# ///
"""Valores conocidos de los modelos de visión, calculados con los pesos originales de PyTorch.

No usa los archivos ONNX: sus resultados sirven para comprobarlos. Uso:

    python scripts/reference-models.py <detector> <manga-ocr> <imágenes>

<detector> contiene config.json, preprocessor_config.json y model.safetensors de ogkalu/comic-text-and-bubble-detector,
<manga-ocr> contiene config.json, pytorch_model.bin y vocab.txt de kha-white/manga-ocr-base, en las
revisiones de models/manifest.toml (comprueba la huella de los pesos), y <imágenes>, page.png, color.png y vertical.png. Escribe un JSON:
lo que va en reference.json y, en ocr_crops, los valores que están en src/tests/ocr.rs de musubi-vision.
"""
import hashlib
import json
import math
import sys
from pathlib import Path

import numpy as np
import torch
from PIL import Image
from transformers import RTDetrImageProcessor, RTDetrV2ForObjectDetection, VisionEncoderDecoderModel
from transformers.models.rt_detr_v2 import modeling_rt_detr_v2 as rt

WEIGHTS = {
    "model.safetensors": "037930a861e67870eb345be01b28cc70d7e2b7956528e48ee0ebdb0c093df80d",
    "pytorch_model.bin": "c63e0bb5b3ff798c5991de18a8e0956c7ee6d1563aca6729029815eda6f5c2eb",
}

# Cajas de color.png, en x, y, ancho y alto: dos globos, una onomatopeya y un fondo sin texto.
CROPS = [(255.5, 88.25, 105.25, 134.25), (88, 488, 72, 130), (250, 526, 144, 78), (170, 20, 55, 350)]
MARGIN = 0.05


def verify(directory: str, name: str) -> None:
    with open(Path(directory, name), "rb") as file:
        if hashlib.file_digest(file, "sha256").hexdigest() != WEIGHTS[name]:
            sys.exit(f"{name} no es el de la revisión fijada: su SHA-256 no coincide.")


def pattern(*shape: int) -> torch.Tensor:
    """Entrada sintética: ((37 i) mod 101) / 101 - 0,5 en el elemento i, por filas."""
    i = torch.arange(int(np.prod(shape)), dtype=torch.int64)
    return (((i * 37) % 101).float() / 101 - 0.5).reshape(shape)


def pixels(path: Path) -> torch.Tensor:
    data = np.asarray(Image.open(path).convert("RGB"), np.float32) / 255
    return torch.from_numpy(data.transpose(2, 0, 1)[None].copy())


def sample(tensor: torch.Tensor, count: int = 8) -> dict:
    """Valores repartidos por todo el tensor, con su índice plano."""
    flat = tensor.flatten()
    index = [int(i) for i in np.linspace(0, flat.numel() - 1, count)]
    return {"shape": list(tensor.shape), "index": index, "value": [float(flat[i]) for i in index]}


def detector(directory: str, page: Path, color: Path) -> dict:
    # La exportación ONNX sigue la implementación original de RT-DETR, que recorre la codificación
    # de posición por filas; la de transformers la recorre por columnas.
    encoder = rt.RTDetrV2HybridEncoder
    original = encoder.build_2d_sincos_position_embedding

    def by_rows(width, height, *args, **kwargs):
        embedding = original(width, height, *args, **kwargs)
        size = embedding.shape[-1]
        return embedding.reshape(1, height, width, size).transpose(1, 2).reshape(1, -1, size)

    encoder.build_2d_sincos_position_embedding = staticmethod(by_rows)
    model = RTDetrV2ForObjectDetection.from_pretrained(directory).eval()
    output = model(pixel_values=pixels(page))
    scores, order = output.logits.sigmoid()[0].flatten().sort(descending=True)
    found = []
    for score, i in zip(scores[:4], order[:4]):
        x, y, w, h = (output.pred_boxes[0, i // 3] * 640).tolist()
        found.append({"class": int(i % 3), "score": float(score), "box": [x - w / 2, y - h / 2, x + w / 2, y + h / 2]})
    return {"detections": found, "color": color_page(directory, model, color)}


def color_page(directory: str, model: RTDetrV2ForObjectDetection, path: Path) -> dict:
    """Página completa, con el preproceso y la decodificación del procesador del modelo."""
    processor = RTDetrImageProcessor.from_pretrained(directory)
    image = Image.open(path)
    assert image.mode == "RGB"
    inputs = processor(images=image, return_tensors="pt")["pixel_values"]
    result = processor.post_process_object_detection(model(pixel_values=inputs), threshold=0.3, target_sizes=[image.size[::-1]])[0]
    # Musubi redimensiona siempre primero en horizontal, como Pillow hasta la versión 12. Pillow 13
    # empieza en vertical con algunos tamaños, y entonces cambia algún valor en 1 de 255.
    two_steps = image.resize((640, image.height), Image.Resampling.BILINEAR).resize((640, 640), Image.Resampling.BILINEAR)
    planes = np.asarray(two_steps).transpose(2, 0, 1)
    assert np.abs(planes / 255 - inputs[0].numpy()).max() < 1.01 / 255
    found = [
        {"class": int(label), "score": float(score), "box": box.tolist()}
        for score, label, box in sorted(zip(result["scores"], result["labels"], result["boxes"]), key=lambda item: -item[0])
    ]
    return {"size": list(image.size), "planes_sha256": hashlib.sha256(planes.tobytes()).hexdigest(), "detections": found}


def ocr(directory: str, image: Path) -> dict:
    model = VisionEncoderDecoderModel.from_pretrained(directory).eval()
    vocabulary = Path(directory, "vocab.txt").read_text(encoding="utf-8").split("\n")
    normalized = (pixels(image) - 0.5) / 0.5
    states = pattern(1, 197, 768)
    layers = model.decoder.bert.encoder.layer
    heads = lambda x: x.view(1, 197, 12, 64).transpose(1, 2)
    cross = torch.stack([torch.stack([heads(a.key(states)), heads(a.value(states))], 1) for a in (layer.crossattention.self for layer in layers)], 1)
    # Varios pasos, para comprobar también la caché que devuelve cada uno.
    ids = [2, 2, 1109, 2719]
    step = model.decoder(input_ids=torch.tensor([ids]), encoder_hidden_states=states).logits[0]
    greedy = [2]
    encoded = model.encoder(normalized).last_hidden_state
    while greedy[-1] != 3 and len(greedy) < 300:
        logits = model.decoder(input_ids=torch.tensor([greedy]), encoder_hidden_states=encoded).logits
        greedy.append(int(logits[0, -1].argmax()))
    return {
        "encoder": sample(encoded),
        "cross_kv_of_pattern": sample(cross),
        "decoder_of_pattern": {"ids": ids, "steps": [{"argmax": int(row.argmax()), **sample(row)} for row in step]},
        "greedy_ids": greedy,
        "greedy_text": "".join(vocabulary[i] for i in greedy if i > 4),
        "vocabulary": len([line for line in vocabulary if line]),
    }


def ocr_crops(directory: str, path: Path) -> list[dict]:
    """Recorte, preproceso, lectura voraz y confianza de cada caja."""
    model = VisionEncoderDecoderModel.from_pretrained(directory).eval()
    vocabulary = Path(directory, "vocab.txt").read_text(encoding="utf-8").split("\n")
    image = Image.open(path)
    assert image.mode == "RGB"
    found = []
    for x, y, width, height in CROPS:
        margin = MARGIN * min(width, height)
        left, top = max(0, math.floor(x - margin)), max(0, math.floor(y - margin))
        right, bottom = min(image.width, math.ceil(x + width + margin)), min(image.height, math.ceil(y + height + margin))
        gray = image.crop((left, top, right, bottom)).convert("L")
        # Primero en horizontal, como Musubi (véase detector).
        plane = np.asarray(gray.resize((224, gray.height), Image.Resampling.BILINEAR).resize((224, 224), Image.Resampling.BILINEAR))
        pixels = torch.from_numpy((plane.astype(np.float32) / 255 - 0.5) / 0.5).expand(1, 3, -1, -1)
        ids, logs = [2], []
        with torch.no_grad():
            encoded = model.encoder(pixels).last_hidden_state
            while ids[-1] != 3 and len(ids) < 300:
                logits = model.decoder(input_ids=torch.tensor([ids]), encoder_hidden_states=encoded).logits[0, -1]
                ids.append(int(logits.argmax()))
                logs.append(float(logits.double().log_softmax(-1)[ids[-1]]))
        # El modelo repite al empezar el token de inicio, que no cuenta.
        counted = logs[1:] if ids[1] == 2 else logs
        found.append({
            "box": [x, y, width, height],
            "plane_sha256": hashlib.sha256(plane.tobytes()).hexdigest(),
            "text": "".join(vocabulary[i] for i in ids if i >= 15),
            "confidence": math.exp(sum(counted) / len(counted)) if ids[-1] == 3 else 0.0,
        })
    return found


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    images = Path(sys.argv[3])
    verify(sys.argv[1], "model.safetensors")
    verify(sys.argv[2], "pytorch_model.bin")
    with torch.no_grad():
        result = {"detector": detector(sys.argv[1], images / "page.png", images / "color.png"), "ocr": ocr(sys.argv[2], images / "vertical.png"), "ocr_crops": ocr_crops(sys.argv[2], images / "color.png")}
    print(json.dumps(result, ensure_ascii=False, indent=1))
