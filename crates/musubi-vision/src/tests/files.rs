//! Diagnóstico de la biblioteca y de los archivos de modelo.

use std::fs;
use std::io;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use super::{RUNTIME, THREADS, installed};
use crate::identity::{self, IDENTITY, IdentityCase};
use crate::resource::{FileFailure, LocalFile, local_path};
use crate::runtime::{is_supported, read_text, verify};
use crate::tensor::Dim::Fixed;
use crate::{
    ElementType, Model, ModelError, ModelSpec, Provider, Runtime, RuntimeError, TensorSpec,
    comic_detector,
};

fn open_identity(path: &Path) -> ModelError {
    identity::open(&RUNTIME, path, Provider::Cpu).err().unwrap()
}

/// Los mensajes identifican el recurso y no llevan la ruta.
fn assert_message(error: &ModelError, folder: &Path, installs: bool) {
    let message = error.to_string();
    assert!(message.contains(IDENTITY.id), "{message}");
    assert_eq!(
        message.contains("musubi init-models"),
        installs,
        "{message}"
    );
    let folder = folder.file_name().unwrap().to_str().unwrap();
    for text in [message, format!("{error:?}")] {
        assert!(!text.contains(folder) && !text.contains('\\'), "{text}");
    }
}

#[test]
fn diagnoses_a_missing_or_altered_model() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("modelo");
    let error = open_identity(&path);
    assert!(matches!(error, ModelError::Missing { .. }), "{error:?}");
    assert_message(&error, folder.path(), true);

    let mut bytes = fs::read(installed(IDENTITY.id)).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&path, bytes).unwrap();
    let error = open_identity(&path);
    assert!(
        matches!(error, ModelError::FingerprintMismatch { .. }),
        "{error:?}"
    );
    assert_message(&error, folder.path(), true);

    let error = open_identity(folder.path());
    assert!(matches!(error, ModelError::Unreadable { .. }), "{error:?}");
    assert_message(&error, folder.path(), false);

    let error = open_identity(Path::new("modelo"));
    assert!(matches!(error, ModelError::NotLocal { .. }), "{error:?}");
}

#[test]
fn diagnoses_a_file_that_onnx_cannot_read() {
    static TEXT: ModelSpec = ModelSpec {
        id: IDENTITY.id,
        // SHA-256 de «no es un modelo».
        sha256: "6d143fd4467ed27abd0b8aea455328e7421ff5bdecad49db6159e953368b072f",
        inputs: IDENTITY.inputs,
        outputs: IDENTITY.outputs,
    };
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("modelo");
    fs::write(&path, "no es un modelo").unwrap();
    let error = Model::open(&RUNTIME, &TEXT, &path, Provider::Cpu, &IdentityCase);
    let error = error.err().unwrap();
    assert!(matches!(error, ModelError::Cpu { .. }), "{error:?}");
    assert_message(&error, folder.path(), false);
}

#[test]
fn diagnoses_another_contract() {
    static OTHER: ModelSpec = ModelSpec {
        id: IDENTITY.id,
        sha256: IDENTITY.sha256,
        inputs: comic_detector::COMIC_DETECTOR.inputs,
        outputs: comic_detector::COMIC_DETECTOR.outputs,
    };
    let path = installed(IDENTITY.id);
    let error = Model::open(&RUNTIME, &OTHER, &path, Provider::Cpu, &IdentityCase);
    assert_eq!(
        error.err().unwrap().to_string(),
        "el modelo s0-inference-identity no es compatible con esta versión de Musubi: falta el \
         tensor 'images'"
    );
}

/// Lo que declara un ONNX real también tiene que coincidir en forma y en tipo.
#[test]
fn diagnoses_another_shape_or_type() {
    static SHAPE: ModelSpec = ModelSpec {
        inputs: &[TensorSpec {
            shape: &[Fixed(1), Fixed(1), Fixed(2), Fixed(3)],
            ..IDENTITY.inputs[0]
        }],
        ..IDENTITY
    };
    static ELEMENT: ModelSpec = ModelSpec {
        outputs: &[TensorSpec {
            element: ElementType::I64,
            ..IDENTITY.outputs[0]
        }],
        ..IDENTITY
    };
    let cases = [
        (
            &SHAPE,
            "el tensor 'x' tiene forma [1, 1, 2, 2] y se esperaba [1, 1, 2, 3]",
        ),
        (&ELEMENT, "el tensor 'y' es f32 y se esperaba i64"),
    ];
    for (spec, problem) in cases {
        let path = installed(IDENTITY.id);
        let error = Model::open(&RUNTIME, spec, &path, Provider::Cpu, &IdentityCase);
        let message = error.err().unwrap().to_string();
        assert!(message.ends_with(problem), "{message}");
    }
}

#[test]
fn an_open_model_cannot_be_replaced() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("modelo");
    fs::copy(installed(IDENTITY.id), &path).unwrap();
    let model = identity::open(&RUNTIME, &path, Provider::Cpu).unwrap();
    if cfg!(windows) {
        assert!(fs::write(&path, "otro").is_err());
        assert!(fs::rename(&path, folder.path().join("otro")).is_err());
        assert!(fs::remove_file(&path).is_err());
    }
    identity::check(&model).unwrap();
    drop(model);
    fs::remove_file(&path).unwrap();
}

#[test]
fn diagnoses_the_library() {
    let library = installed("onnxruntime.dll");
    let failure = |path: &Path| verify(path, crate::ONNXRUNTIME_SHA256).err().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("onnxruntime.dll");
    assert_eq!(failure(&path), RuntimeError::Missing);
    fs::write(&path, "otra").unwrap();
    assert_eq!(failure(&path), RuntimeError::FingerprintMismatch);
    if crate::ONNXRUNTIME_SHA256.is_some() {
        let error = Runtime::load(&path, THREADS).unwrap_err();
        assert_eq!(error, RuntimeError::FingerprintMismatch);
    }
    assert_eq!(
        failure(Path::new("onnxruntime.dll")),
        RuntimeError::NotLocal
    );
    assert_eq!(
        verify(&library, None).err(),
        Some(RuntimeError::UnsupportedPlatform)
    );
}

#[test]
fn the_process_keeps_its_library_and_thread_limit() {
    let library = installed("onnxruntime.dll");
    assert_eq!(RUNTIME.threads(), THREADS);
    assert!(RUNTIME.version().starts_with("1.31."));
    // Repetir la carga devuelve la misma.
    Runtime::load(&library, THREADS).unwrap();

    let requested = NonZeroU16::new(THREADS.get() + 1).unwrap();
    assert_eq!(
        Runtime::load(&library, requested).err(),
        Some(RuntimeError::ThreadLimitConflict {
            active: THREADS,
            requested
        })
    );

    let folder = tempfile::tempdir().unwrap();
    let copy = folder.path().join("onnxruntime.dll");
    fs::copy(&library, &copy).unwrap();
    assert_eq!(
        Runtime::load(&copy, THREADS).err(),
        Some(RuntimeError::LibraryConflict)
    );
}

#[test]
fn only_files_on_a_local_disk_are_used() {
    // El enlace o la unidad asignada llevan a una red.
    let to_network = |_: &Path| Ok(PathBuf::from(r"\\?\UNC\servidor\modelos\a"));
    let local = if cfg!(windows) { r"Z:\a" } else { "/a" };
    if cfg!(windows) {
        assert_eq!(
            local_path(Path::new(local), to_network),
            Err(FileFailure::NotLocal)
        );
        let unc = Path::new(r"\\servidor\modelos\a");
        let unreachable = |_: &Path| -> io::Result<PathBuf> { panic!("no se consulta la red") };
        assert_eq!(local_path(unc, unreachable), Err(FileFailure::NotLocal));
    }
    let same = |path: &Path| Ok(path.to_owned());
    assert_eq!(local_path(Path::new(local), same), Ok(PathBuf::from(local)));
}

#[test]
fn reads_the_whole_file_once_opened() {
    let file = LocalFile::open(&installed(IDENTITY.id)).unwrap();
    assert_eq!(file.sha256().unwrap(), IDENTITY.sha256);
}

#[test]
fn accepts_only_the_expected_version() {
    assert!(is_supported("1.31.0") && is_supported("1.31.12"));
    for version in ["1.30.9", "1.310.0", "1.31", "1.31.", "1.31.x", "2.31.0"] {
        assert!(!is_supported(version), "{version}");
    }
    // SAFETY: un puntero nulo y dos cadenas C estáticas.
    unsafe {
        assert_eq!(read_text(std::ptr::null()), None);
        assert_eq!(read_text(c"\xff".as_ptr()), None);
        assert_eq!(read_text(c"1.31.0".as_ptr()).as_deref(), Some("1.31.0"));
    }
}
