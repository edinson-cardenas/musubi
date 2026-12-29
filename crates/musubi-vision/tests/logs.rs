//! ONNX Runtime no escribe en las salidas del proceso, ni con `ORT_LOG`: sus
//! registros llevan rutas.

#![cfg(windows)]

mod common;

use std::env;
use std::num::NonZeroU16;
use std::process::Command;

use common::installed;
use musubi_vision::{Provider, Runtime, identity};

const CHILD: &str = "MUSUBI_TEST_LOGS_CHILD";
const MARK: &str = "modelo ejecutado";

#[test]
fn onnx_runtime_does_not_write_logs() {
    if env::var_os(CHILD).is_some() {
        let library = installed("onnxruntime.dll");
        let runtime =
            Runtime::load(&library, NonZeroU16::MIN).unwrap_or_else(|error| panic!("{error}"));
        let path = installed("s0-inference-identity");
        let model = identity::open(&runtime, &path, Provider::Cpu).unwrap();
        identity::check(&model).unwrap();
        println!("{MARK}");
        return;
    }
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "onnx_runtime_does_not_write_logs", "--nocapture"])
        .env(CHILD, "1")
        .env("ORT_LOG", "verbose")
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success() && out.contains(MARK), "{out}{err}");
    assert_eq!(err, "");
    assert!(!out.contains("onnxruntime"), "{out}");
}
