mod models;

use anyhow::{Context, Result};
use clap::{ArgMatches, Command};
use musubi_cli::{
    Exit, Locations, Session, command, execute, hide_panic_messages, interrupt_notice,
    watch_interrupts,
};
use musubi_pipeline::{
    CancellationToken, LocalIngestor, MangaOcrFiles, ModelFiles, OcrFiles, Orchestrator,
    PaddleOcrFiles, PipelineConfig,
};
use std::env::{
    self,
    consts::{DLL_PREFIX, DLL_SUFFIX},
};
use std::io::{self, Read, Write};
use std::path::{self, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

/// Carpeta de los recursos que instala `init-models`.
const MODELS: &str = "models";

fn main() -> Result<ExitCode> {
    hide_panic_messages();
    let mut cli = command();
    let matches = cli.get_matches_mut();
    init_tracing()?;
    tracing::debug!("CLI iniciada");

    if let Some(exit) = run_project_command(&matches) {
        return Ok(exit.code().into());
    }
    dispatch(
        &mut cli,
        &matches,
        Path::new(MODELS),
        &mut io::stdout().lock(),
        models::https_source,
    )?;
    Ok(ExitCode::SUCCESS)
}

fn run_project_command(matches: &ArgMatches) -> Option<Exit> {
    let cancel = CancellationToken::new();
    if let Some(notice) = matches.subcommand_name().and_then(interrupt_notice)
        && let Err(error) = watch_interrupts(cancel.clone(), notice)
    {
        // Ctrl+C terminará el proceso. No pierde lo confirmado, pero `bench` deja su copia
        // temporal de las páginas.
        tracing::warn!(kind = ?error.kind(), "no se pudo preparar la cancelación con Ctrl+C");
    }
    let mut orchestrator = Orchestrator::new(PipelineConfig::default());
    if let Some(ingestor) = pdf_ingestor() {
        orchestrator.register_ingestor(Arc::new(ingestor));
    }
    if let Some(files) = model_files() {
        orchestrator.register_models(files);
    }
    orchestrator
        .register_bubble_segmenter()
        .register_panel_detector()
        .register_classifier();
    execute(
        matches,
        &mut Session {
            orchestrator,
            labels: &|_| Vec::new(),
            cancel,
            locations: Locations::system(),
            temporary: env::temp_dir(),
            out: &mut io::stdout().lock(),
            err: &mut io::stderr(),
        },
    )
}

/// Adaptador que lee también los PDF, con la biblioteca que instala
/// `init-models`. No comprueba si está: solo hace falta al abrir uno.
fn pdf_ingestor() -> Option<LocalIngestor> {
    installed(&library_file("pdfium")).map(LocalIngestor::with_pdfium)
}

/// Archivos del detector y de los lectores que instala `init-models`. Tampoco comprueba si
/// están: cada capítulo solo necesita los de su idioma.
fn model_files() -> Option<ModelFiles> {
    Some(ModelFiles {
        library: installed(&library_file("onnxruntime"))?,
        detector: installed("comic-detector")?,
        ocr: OcrFiles {
            japanese: MangaOcrFiles {
                encoder: installed("manga-ocr-encoder")?,
                cross_kv: installed("manga-ocr-cross-kv")?,
                decoder_step: installed("manga-ocr-decoder-step")?,
                vocabulary: installed("manga-ocr-vocabulary")?,
            },
            english: PaddleOcrFiles {
                line_detector: installed("paddle-ocr-line-detector")?,
                recognizer: installed("paddle-ocr-recognizer")?,
                characters: installed("paddle-ocr-recognizer-config")?,
            },
        },
    })
}

/// Ruta de un recurso instalado. Es absoluta: una relativa dependería de la
/// carpeta actual al cargarlo.
fn installed(name: &str) -> Option<PathBuf> {
    path::absolute(Path::new(MODELS).join("downloads").join(name)).ok()
}

/// Nombre con el que el manifiesto instala una biblioteca en esta plataforma.
fn library_file(name: &str) -> String {
    format!("{DLL_PREFIX}{name}{DLL_SUFFIX}")
}

fn dispatch<R: Read, S: FnMut(&str) -> Result<R>>(
    cli: &mut Command,
    matches: &ArgMatches,
    models: &Path,
    output: &mut impl Write,
    create_source: impl FnOnce() -> S,
) -> Result<()> {
    if let Some(("init-models", options)) = matches.subcommand() {
        return models::run(models, options.get_flag("verify"), output, create_source);
    }

    cli.write_help(output)
        .context("No se pudo mostrar la ayuda")?;
    writeln!(output)?;
    Ok(())
}

fn init_tracing() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));

    // Keep our traces without forwarding HTTP dependency logs, which may contain URLs.
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        // Si no, un evento que no se puede escribir termina en un pánico:
        // `tracing-subscriber` avisa con `eprintln!`.
        .log_internal_errors(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).context("No se pudo iniciar el registro")
}
