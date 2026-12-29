use std::{error::Error, num::NonZeroU16, path::PathBuf, process::ExitCode};

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use musubi_vision::{Provider, Runtime, TensorView, identity};

fn main() -> ExitCode {
    let args = Command::new("onnx_smoke")
        .about("Comprueba el modelo Identity de Musubi con un runtime ONNX 1.31 local")
        .arg(
            Arg::new("runtime")
                .long("runtime")
                .help("Biblioteca ONNX Runtime 1.31 instalada por init-models")
                .required(true)
                .value_parser(value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("model")
                .long("model")
                .help("Archivo del modelo s0-inference-identity")
                .required(true)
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
    let path = |name| std::path::absolute(args.get_one::<PathBuf>(name).expect("ruta requerida"));
    let provider = *args
        .get_one::<Provider>("provider")
        .expect("provider predeterminado");

    let (library, threads) = (path("runtime")?, NonZeroU16::MIN);
    let runtime = if args.get_flag("unpinned") {
        // SAFETY: con --unpinned, quien ejecuta este comando de desarrollo
        // responde de la biblioteca y de su carpeta.
        unsafe { Runtime::load_unpinned(&library, threads) }?
    } else {
        Runtime::load(&library, threads)?
    };
    let model = identity::open(&runtime, &path("model")?, provider)?;
    let input = TensorView::F32 {
        shape: &[1, 1, 2, 2],
        data: &identity::KNOWN_VALUES,
    };
    let outputs = model.run(&[("x", input)])?;
    let output = &outputs[0];
    let providers = model.providers();

    println!("runtime_onnx={}", runtime.version());
    println!("compilacion_onnx={}", runtime.build_info());
    println!("proveedor_solicitado={}", providers.requested);
    println!("proveedor_activo={}", providers.active);
    println!("forma={:?}", output.shape);
    println!("salida={:?}", output.f32().unwrap_or_default());
    if let Some(cause) = providers.fallback {
        println!("fallback_cpu={cause}");
    }
    Ok(())
}
