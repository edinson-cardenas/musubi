//! Abre los modelos de visión con un proveedor, comprueba sus casos conocidos y
//! mide cuánto tardan.

use std::{
    error::Error,
    num::NonZeroU16,
    path::PathBuf,
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use musubi_vision::{
    CheckError, Model, Provider, Runtime, comic_detector, lama_manga, manga_ocr, paddle_ocr,
};

fn main() -> ExitCode {
    let args = Command::new("vision_models")
        .about("Comprueba y mide los modelos de visión instalados")
        .arg(
            Arg::new("runtime")
                .long("runtime")
                .help("Biblioteca ONNX Runtime 1.31 instalada por init-models")
                .required(true)
                .value_parser(value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("models")
                .long("models")
                .help("Carpeta de los modelos instalados")
                .default_value("models/downloads")
                .value_parser(value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("provider")
                .long("provider")
                .help("Proveedor preferido (cpu, directml o cuda)")
                .default_value("cpu")
                .value_parser(value_parser!(Provider)),
        )
        .arg(
            Arg::new("threads")
                .long("threads")
                .help("Límite de hilos de inferencia")
                .default_value("4")
                .value_parser(value_parser!(NonZeroU16)),
        )
        .arg(
            Arg::new("runs")
                .long("runs")
                .help("Ejecuciones medidas de cada caso")
                .default_value("5")
                .value_parser(value_parser!(NonZeroU16)),
        )
        .arg(
            Arg::new("unpinned")
                .long("unpinned")
                .help("Carga --runtime sin comprobar su huella, para probar un acelerador")
                .action(ArgAction::SetTrue),
        )
        .get_matches();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &ArgMatches) -> Result<(), Box<dyn Error>> {
    let path = |name| std::path::absolute(args.get_one::<PathBuf>(name).expect("tiene valor"));
    let number = |name| *args.get_one::<NonZeroU16>(name).expect("tiene valor");
    let provider = *args.get_one::<Provider>("provider").expect("tiene valor");
    let runs = number("runs");
    let models = path("models")?;

    let (library, threads) = (path("runtime")?, number("threads"));
    let runtime = if args.get_flag("unpinned") {
        // SAFETY: con --unpinned, quien ejecuta este comando de desarrollo
        // responde de la biblioteca y de su carpeta.
        unsafe { Runtime::load_unpinned(&library, threads) }?
    } else {
        Runtime::load(&library, threads)?
    };
    println!(
        "runtime_onnx={} hilos={}",
        runtime.version(),
        runtime.threads()
    );

    let start = Instant::now();
    let detector = comic_detector::open(&runtime, &models.join("comic-detector"), provider)?;
    report(&detector, start.elapsed(), runs, comic_detector::check)?;

    let start = Instant::now();
    let encoder = manga_ocr::open_encoder(&runtime, &models.join("manga-ocr-encoder"), provider)?;
    report(&encoder, start.elapsed(), runs, manga_ocr::check_encoder)?;

    let start = Instant::now();
    let cross_kv =
        manga_ocr::open_cross_kv(&runtime, &models.join("manga-ocr-cross-kv"), provider)?;
    report(&cross_kv, start.elapsed(), runs, manga_ocr::check_cross_kv)?;

    let start = Instant::now();
    let path = models.join("manga-ocr-decoder-step");
    let step = manga_ocr::open_decoder_step(&runtime, &path, provider, &cross_kv)?;
    report(&step, start.elapsed(), runs, |step| {
        manga_ocr::check_decoder_step(step, &cross_kv)
    })?;

    let start = Instant::now();
    let path = models.join("paddle-ocr-line-detector");
    let lines = paddle_ocr::open_line_detector(&runtime, &path, provider)?;
    let check = paddle_ocr::check_line_detector;
    report(&lines, start.elapsed(), runs, check)?;

    let start = Instant::now();
    let path = models.join("paddle-ocr-recognizer");
    let recognizer = paddle_ocr::open_recognizer(&runtime, &path, provider)?;
    let check = paddle_ocr::check_recognizer;
    report(&recognizer, start.elapsed(), runs, check)?;

    let start = Instant::now();
    let inpainting = lama_manga::open(&runtime, &models.join("lama-manga"), provider)?;
    report(&inpainting, start.elapsed(), runs, lama_manga::check)
}

/// El tiempo de cada caso incluye preparar sus entradas.
fn report(
    model: &Model,
    opening: Duration,
    runs: NonZeroU16,
    check: impl Fn(&Model) -> Result<(), CheckError>,
) -> Result<(), Box<dyn Error>> {
    let mut times = Vec::new();
    for _ in 0..runs.get() {
        let start = Instant::now();
        check(model)?;
        times.push(start.elapsed());
    }
    let first = times[0];
    times.sort();
    let providers = model.providers();
    println!(
        "{}: proveedor={} abrir={opening:.0?} primera={first:.1?} mediana={:.1?}",
        model.spec().id,
        providers.active,
        times[times.len() / 2]
    );
    for group in providers.nodes {
        println!("  {}: {} nodos", group.provider, group.nodes);
    }
    if let Some(cause) = providers.fallback {
        println!("  fallback_cpu={cause}");
    }
    Ok(())
}
