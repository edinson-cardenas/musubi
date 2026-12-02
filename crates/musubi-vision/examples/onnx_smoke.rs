use std::{path::PathBuf, process::ExitCode};

use clap::{Arg, Command, value_parser};
use musubi_vision::{Provider, verify_identity};

fn main() -> ExitCode {
    let args = Command::new("onnx_smoke")
        .about("Comprueba el modelo Identity de Musubi con un runtime ONNX 1.31 local")
        .arg(
            Arg::new("runtime")
                .long("runtime")
                .help("Biblioteca local y verificada de ONNX Runtime 1.31")
                .required(true)
                .value_parser(value_parser!(PathBuf)),
        )
        .arg(
            Arg::new("model")
                .long("model")
                .help("Archivo del modelo s0-inference-identity verificado")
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
        .get_matches();
    let runtime = args
        .get_one::<PathBuf>("runtime")
        .expect("runtime requerido");
    let model = args.get_one::<PathBuf>("model").expect("model requerido");
    let provider = *args
        .get_one::<Provider>("provider")
        .expect("provider predeterminado");

    // SAFETY: Este comando de desarrollo ejecuta la biblioteca que el operador
    // selecciona mediante --runtime tras verificar su procedencia e integridad.
    let report = match unsafe { verify_identity(runtime, model, provider) } {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    println!("runtime_onnx={}", report.runtime_version);
    println!("compilacion_onnx={}", report.runtime_build);
    println!("proveedor_solicitado={}", report.requested_provider);
    println!("proveedor_activo={}", report.active_provider);
    println!("forma={:?}", report.output_shape);
    println!("salida={:?}", report.output);
    if let Some(cause) = report.fallback {
        println!("fallback_cpu={cause}");
    }
    ExitCode::SUCCESS
}
