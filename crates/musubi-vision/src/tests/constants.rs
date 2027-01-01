//! Las constantes del programa coinciden con los recursos instalados.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::installed;
use crate::inpaint::INPAINT_VERSION;
use crate::{
    ModelSpec, ONNXRUNTIME_SHA256, comic_detector, identity, lama_manga, manga_ocr, paddle_ocr,
};

fn manifest() -> toml::Table {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../models/manifest.toml");
    fs::read_to_string(path).unwrap().parse().unwrap()
}

fn json(name: &str) -> Value {
    serde_json::from_slice(&fs::read(installed(name)).unwrap()).unwrap()
}

#[test]
fn fingerprints_match_the_manifest() {
    let manifest = manifest();
    let models = manifest["model"].as_array().unwrap();
    let specs: [&ModelSpec; 8] = [
        &identity::IDENTITY,
        &comic_detector::COMIC_DETECTOR,
        &manga_ocr::ENCODER,
        &manga_ocr::CROSS_KV,
        &manga_ocr::DECODER_STEP,
        &paddle_ocr::LINE_DETECTOR,
        &paddle_ocr::RECOGNIZER,
        &lama_manga::LAMA_MANGA,
    ];
    let expected = specs.map(|spec| (spec.id, spec.sha256)).into_iter().chain([
        (manga_ocr::VOCABULARY_ID, manga_ocr::VOCABULARY_SHA256),
        (paddle_ocr::CHARACTERS_ID, paddle_ocr::CHARACTERS_SHA256),
    ]);
    for (id, sha256) in expected {
        let entry = models.iter().find(|model| model["id"].as_str() == Some(id));
        let entry = entry.unwrap_or_else(|| panic!("{id} no está en el manifiesto"));
        assert_eq!(entry["sha256"].as_str(), Some(sha256), "{id}");
    }
}

/// Cambiar cualquier archivo cambia la huella de la etapa.
#[test]
fn an_identity_has_its_version_and_every_file() {
    let manifest = manifest();
    let models = manifest["model"].as_array().unwrap();
    let expected = |version: &str, ids: &[&str]| {
        let files = ids.iter().map(|&id| {
            let entry = models.iter().find(|model| model["id"].as_str() == Some(id));
            entry.unwrap()["sha256"].as_str().unwrap()
        });
        let parts: Vec<_> = [version].into_iter().chain(files).collect();
        parts.join(" ")
    };
    let japanese = [
        "manga-ocr-encoder",
        "manga-ocr-cross-kv",
        "manga-ocr-decoder-step",
        "manga-ocr-vocabulary",
    ];
    let version = manga_ocr::MANGA_OCR_VERSION;
    assert_eq!(manga_ocr::identity(), expected(version, &japanese));
    let english = [
        "paddle-ocr-line-detector",
        "paddle-ocr-recognizer",
        "paddle-ocr-recognizer-config",
    ];
    let version = paddle_ocr::PADDLE_OCR_VERSION;
    assert_eq!(paddle_ocr::identity(), expected(version, &english));
    let version = INPAINT_VERSION;
    assert_eq!(lama_manga::identity(), expected(version, &["lama-manga"]));
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
fn library_fingerprint_matches_the_manifest() {
    let manifest = manifest();
    let library = manifest["library"]
        .as_array()
        .unwrap()
        .iter()
        .find(|library| library["id"].as_str() == Some("onnxruntime-win-x64"))
        .unwrap();
    assert_eq!(library["entry_sha256"].as_str(), ONNXRUNTIME_SHA256);
    assert_eq!(library["file"].as_str(), Some("onnxruntime.dll"));
}

#[test]
fn detector_matches_its_configuration() {
    let config = json("comic-detector-config");
    assert_eq!(config["num_queries"], comic_detector::QUERIES);
    let classes = config["id2label"].as_object().unwrap();
    assert_eq!(classes.len(), comic_detector::CLASSES.len());
    for (label, class) in comic_detector::CLASSES.iter().enumerate() {
        assert_eq!(classes[&label.to_string()], *class);
    }

    let processor = json("comic-detector-processor");
    let side = comic_detector::INPUT_SIZE;
    assert_eq!(processor["size"], json!({"height": side, "width": side}));
    assert_eq!(processor["do_normalize"], false);
    assert_eq!(processor["do_pad"], false);
    assert_eq!(processor["do_rescale"], true);
    assert_eq!(processor["rescale_factor"], 1.0 / 255.0);
    assert_eq!(processor["resample"], 2);
}

#[test]
fn ocr_matches_its_configuration() {
    let config = json("manga-ocr-config");
    assert_eq!(config["decoder_start_token_id"], manga_ocr::START_TOKEN);
    assert_eq!(config["eos_token_id"], manga_ocr::END_TOKEN);
    assert_eq!(config["pad_token_id"], manga_ocr::PADDING_TOKEN);
    let decoder = &config["decoder"];
    assert_eq!(decoder["vocab_size"], manga_ocr::VOCABULARY_SIZE);
    assert_eq!(decoder["max_position_embeddings"], manga_ocr::MAX_POSITIONS);
    assert_eq!(decoder["num_hidden_layers"], 2);
    assert_eq!(decoder["num_attention_heads"], 12);
    assert_eq!(decoder["hidden_size"], 12 * 64);
    let encoder = &config["encoder"];
    assert_eq!(encoder["image_size"], manga_ocr::INPUT_SIZE);
    assert_eq!(encoder["num_channels"], 3);

    let processor = json("manga-ocr-processor");
    assert_eq!(processor["size"], manga_ocr::INPUT_SIZE);
    assert_eq!(processor["image_mean"], json!(vec![manga_ocr::MEAN; 3]));
    assert_eq!(processor["image_std"], json!(vec![manga_ocr::DEVIATION; 3]));
    assert_eq!(processor["do_normalize"], true);
    assert_eq!(processor["resample"], 2);

    let vocabulary = fs::read_to_string(installed(manga_ocr::VOCABULARY_ID)).unwrap();
    let tokens: Vec<_> = vocabulary.lines().collect();
    assert_eq!(tokens.len(), manga_ocr::VOCABULARY_SIZE);
    assert_eq!(tokens[manga_ocr::PADDING_TOKEN as usize], "[PAD]");
    assert_eq!(tokens[manga_ocr::START_TOKEN as usize], "[CLS]");
    assert_eq!(tokens[manga_ocr::END_TOKEN as usize], "[SEP]");
    // Los demás son un carácter cada uno.
    let (special, characters) = tokens.split_at(manga_ocr::FIRST_CHARACTER);
    let is_special = |token: &&str| token.starts_with('[') || token.starts_with("<unused");
    assert!(special.iter().all(is_special));
    assert!(characters.iter().all(|token| token.chars().count() == 1));
    assert_eq!(config["max_length"], crate::ocr::MAX_TOKENS + 1);
}

/// La configuración instalada es la del reconocedor; la del detector de líneas no se instala.
#[test]
fn english_ocr_matches_its_configuration() {
    let config = fs::read_to_string(installed(paddle_ocr::CHARACTERS_ID)).unwrap();
    for line in [
        "  model_name: PP-OCRv6_small_rec",
        "  name: CTCLabelDecode",
        "      img_mode: BGR",
    ] {
        assert!(config.lines().any(|found| found == line), "{line}");
    }
    let shape = [3, paddle_ocr::LINE_HEIGHT, paddle_ocr::MIN_LINE_WIDTH];
    let sides = shape.map(|side| format!("- {side}\n")).join("      ");
    assert!(config.contains(&sides), "{sides}");
}
