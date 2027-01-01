use std::fs;
use std::io::{self, Cursor};
use std::path::Path;

use super::*;
use crate::error::ErrorCode;
use crate::workspace::tests::Folder;

/// Huella de `abc`.
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn workspace() -> (Folder, ModelFolder) {
    let directory = Folder::new();
    let entry = |id: &str| {
        format!(
            "[[model]]\nid = \"{id}\"\nrole = \"test\"\nurl = \"https://example.invalid/{id}\"\n\
             sha256 = \"{ABC}\"\nbytes = 3\nversion = \"1\"\nlicense = \"MIT\"\n\
             license_url = \"https://example.invalid/license\"\noptional = false\n"
        )
    };
    let manifest = entry("first") + &entry("second");
    fs::write(directory.0.join("manifest.toml"), manifest).unwrap();
    let folder = ModelFolder::new(&directory.0).unwrap();
    (directory, folder)
}

fn names(view: &ModelsView) -> Vec<&str> {
    view.missing.iter().map(|item| item.name.as_str()).collect()
}

fn missing(folder: &ModelFolder) -> Result<ModelsView, CommandError> {
    Ok(view(folder.missing_models().map_err(explain)?))
}

fn good(_: Download<'_>) -> Result<Body, InstallError> {
    Ok(Box::new(Cursor::new(b"abc")))
}

#[test]
fn what_is_missing_is_told_with_its_license_and_then_installed() {
    let (_directory, folder) = workspace();
    let before = missing(&folder).unwrap();
    assert_eq!(names(&before), ["first", "second"]);
    assert_eq!(before.megabytes, 1);
    assert_eq!(before.missing[0].license, "MIT");
    assert_eq!(
        before.missing[0].license_url,
        "https://example.invalid/license"
    );

    let mut steps = Vec::new();
    let cancel = CancellationToken::new();
    let done = install_from(&folder, good, &cancel, |step| steps.push(step)).unwrap();
    assert!(done.is_some());
    let after = missing(&folder).unwrap();
    assert_eq!((after.missing.len(), after.megabytes), (0, 0));
    // No se repite un aviso que diría lo mismo.
    assert_eq!(
        steps,
        [InstallStep {
            settled: 1,
            total: 1
        }]
    );
}

#[test]
fn cancelling_is_not_a_failure_and_keeps_what_was_installed() {
    let (directory, folder) = workspace();
    let cancel = CancellationToken::new();
    let source = |wanted: Download<'_>| {
        if wanted.id == "second" {
            cancel.cancel();
        }
        good(wanted)
    };
    let done = install_from(&folder, source, &cancel, |_| {}).unwrap();
    assert!(done.is_none());
    assert_eq!(names(&missing(&folder).unwrap()), ["second"]);
    let downloads = directory.0.join("downloads");
    assert_eq!(fs::read_dir(downloads).unwrap().count(), 1);
}

/// Cancelar no da por bueno un archivo dañado, aunque por su tamaño no se note.
#[test]
fn a_damaged_model_is_told_before_accepting_and_cancelling_does_not_hide_it() {
    let (directory, folder) = workspace();
    let cancel = CancellationToken::new();
    install_from(&folder, good, &cancel, |_| {}).unwrap();
    fs::write(directory.0.join("downloads/second"), b"bad").unwrap();
    assert_eq!(names(&missing(&folder).unwrap()), Vec::<&str>::new());
    let planned = view(folder.models_to_install(&cancel).unwrap());
    assert_eq!((names(&planned), planned.megabytes), (vec!["second"], 1));
    cancel.cancel();
    let done = install_from(&folder, good, &cancel, |_| {}).unwrap();
    assert!(done.is_none());
    assert!(plan_from(&folder, &cancel).unwrap().is_none());
}

#[test]
fn each_failure_says_what_to_do_without_paths_or_addresses() {
    let (directory, folder) = workspace();
    let install = |source: fn(Download<'_>) -> Result<Body, InstallError>| {
        install_from(&folder, source, &CancellationToken::new(), |_| {}).unwrap_err()
    };
    let offline = install(|_| Err(InstallError::new(InstallFailure::Connection, "sin red")));
    let altered = install(|_| Ok(Box::new(Cursor::new(b"bad"))));
    let cut = install(|_| Ok(Box::new(Failing)));
    assert_eq!(cut, offline);
    fs::remove_file(directory.0.join("manifest.toml")).unwrap();
    let absent = missing(&folder).unwrap_err();
    let [space, busy] = [InstallFailure::Space, InstallFailure::InUse].map(CommandError::install);
    let all = [offline, altered, absent, space, busy];
    let root = directory.0.display().to_string();
    for (index, error) in all.iter().enumerate() {
        assert_eq!(error.code, ErrorCode::Install);
        assert!(
            all[..index]
                .iter()
                .all(|other| other.message != error.message)
        );
        let text = format!("{} {}", error.message, error.hint.as_deref().unwrap());
        assert!(
            !text.contains(&root) && !text.contains("example.invalid"),
            "{text}"
        );
    }
}

/// Un fallo de verdad se explica aunque se hubiera pedido cancelar.
#[test]
fn a_real_failure_is_explained_even_if_cancelling_was_asked_for() {
    let (_directory, folder) = workspace();
    let cancel = CancellationToken::new();
    let source = |_: Download<'_>| -> Result<Body, InstallError> {
        cancel.cancel();
        Err(InstallError::new(InstallFailure::Connection, "sin red"))
    };
    let error = install_from(&folder, source, &cancel, |_| {}).unwrap_err();
    assert_eq!(error.code, ErrorCode::Install);
    assert_eq!(error, CommandError::install(InstallFailure::Connection));
}

/// Cancelar cuando ya llegó todo no deshace nada.
#[test]
fn cancelling_when_everything_has_arrived_counts_as_installed() {
    let (_directory, folder) = workspace();
    let cancel = CancellationToken::new();
    let source = |wanted: Download<'_>| {
        let end: Body = match wanted.id {
            "second" => Box::new(CancelsAtEnd(cancel.clone())),
            _ => Box::new(io::empty()),
        };
        Ok(Box::new(good(wanted)?.chain(end)) as Body)
    };
    let done = install_from(&folder, source, &cancel, |_| {}).unwrap();
    assert!(cancel.is_cancelled());
    assert!(done.is_some());
    assert!(missing(&folder).unwrap().missing.is_empty());
}

/// Al comprobar qué falta sí cuenta, aunque ya se sepa: no se debe preguntar nada.
#[test]
fn cancelling_while_checking_what_to_install_asks_nothing() {
    let (_directory, folder) = workspace();
    let cancel = CancellationToken::new();
    assert!(plan_from(&folder, &cancel).unwrap().is_some());
    cancel.cancel();
    assert!(plan_from(&folder, &cancel).unwrap().is_none());
}

/// Pide cancelar al terminar la descarga.
struct CancelsAtEnd(CancellationToken);

impl Read for CancelsAtEnd {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.0.cancel();
        Ok(0)
    }
}

/// La conexión se corta a mitad.
struct Failing;

impl Read for Failing {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::ConnectionReset.into())
    }
}

/// El manifiesto del repositorio sirve para la aplicación.
#[test]
fn the_real_manifest_can_be_offered() {
    let models = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../models");
    let directory = Folder::new();
    fs::copy(
        models.join("manifest.toml"),
        directory.0.join("manifest.toml"),
    )
    .unwrap();
    let view = missing(&ModelFolder::new(&directory.0).unwrap()).unwrap();
    if cfg!(all(windows, target_arch = "x86_64")) {
        assert!(names(&view).contains(&"comic-detector"));
        assert!((600..1000).contains(&view.megabytes), "{}", view.megabytes);
    } else {
        // El manifiesto solo trae bibliotecas de Windows x64.
        assert!(view.missing.is_empty());
    }
}
