//! Política de respaldo con un motor simulado.

use std::sync::{Arc, Mutex};

use super::lazy::captured;
use crate::identity::{IDENTITY, IdentityCase, KNOWN_VALUES};
use crate::model::{Engine, InferenceBackend};
use crate::provider::{AssignedNodes, AttemptError, Provider};
use crate::tensor::{DeclaredTensor, Input, Tensor, TensorData, TensorSpec, TensorView};
use crate::{ModelError, TensorProblem};

use Provider::{Cpu, DirectMl};

type Log = Arc<Mutex<Vec<String>>>;

/// Motor que copia la entrada y anota lo que se le pide.
#[derive(Clone)]
struct Simulated {
    log: Log,
    /// Se puede cambiar con el modelo ya abierto.
    cannot_open: Arc<Mutex<Vec<Provider>>>,
    /// Proveedor y número de ejecución de su sesión, desde 0, que fallan.
    cannot_run: Vec<(Provider, usize)>,
    /// Proveedor que devuelve valores distintos.
    inaccurate: Option<Provider>,
    /// Proveedor que devuelve otra forma.
    misshapen: Option<Provider>,
    accelerated_nodes: usize,
    input_name: &'static str,
    output_name: &'static str,
}

struct Session {
    provider: Provider,
    runs: usize,
    log: Log,
}

impl Drop for Session {
    fn drop(&mut self) {
        note(&self.log, format!("cierra {}", self.provider));
    }
}

fn note(log: &Log, event: String) {
    log.lock().unwrap().push(event);
}

fn broken(operation: &'static str) -> AttemptError {
    AttemptError::Onnx {
        operation,
        message: "simulado".to_owned(),
    }
}

impl Default for Simulated {
    fn default() -> Self {
        Self {
            log: Log::default(),
            cannot_open: Arc::default(),
            cannot_run: Vec::new(),
            inaccurate: None,
            misshapen: None,
            accelerated_nodes: 1,
            input_name: "x",
            output_name: "y",
        }
    }
}

impl InferenceBackend for Simulated {
    type Session = Session;

    fn open(&self, provider: Provider) -> Result<Session, AttemptError> {
        note(&self.log, format!("abre {provider}"));
        if self.cannot_open.lock().unwrap().contains(&provider) {
            return Err(broken("abrir"));
        }
        Ok(Session {
            provider,
            runs: 0,
            log: self.log.clone(),
        })
    }

    fn declared(&self, _: &Session) -> (Vec<DeclaredTensor>, Vec<DeclaredTensor>) {
        let tensor = |name: &str| DeclaredTensor {
            name: name.to_owned(),
            element: "f32".to_owned(),
            shape: vec![Some(1), Some(1), Some(2), Some(2)],
        };
        (
            vec![tensor(self.input_name)],
            vec![tensor(self.output_name)],
        )
    }

    fn assigned_nodes(&self, session: &Session) -> Result<Vec<AssignedNodes>, AttemptError> {
        let mut nodes = vec![AssignedNodes {
            provider: Cpu.onnx_name().to_owned(),
            nodes: 3,
        }];
        if session.provider != Cpu {
            nodes.push(AssignedNodes {
                provider: session.provider.onnx_name().to_owned(),
                nodes: self.accelerated_nodes,
            });
        }
        Ok(nodes)
    }

    fn run(
        &self,
        session: &mut Session,
        inputs: &[Input<'_>],
        _: &[TensorSpec],
    ) -> Result<Vec<Tensor>, AttemptError> {
        let provider = session.provider;
        note(&self.log, format!("ejecuta {provider}"));
        let run = session.runs;
        session.runs += 1;
        if self.cannot_run.contains(&(provider, run)) {
            return Err(broken("ejecutar"));
        }
        let TensorView::F32 { shape, data } = inputs[0].1 else {
            panic!("la entrada es f32");
        };
        let mut shape = shape.to_vec();
        if self.misshapen == Some(provider) {
            shape.reverse();
        }
        let shift = f32::from(u8::from(self.inaccurate == Some(provider)));
        let data = data.iter().map(|value| value + shift).collect();
        Ok(vec![Tensor {
            shape,
            data: TensorData::F32(data),
        }])
    }
}

fn open(backend: &Simulated, provider: Provider) -> Result<Engine<Simulated>, ModelError> {
    Engine::open(backend.clone(), &IDENTITY, provider, &IdentityCase)
}

/// Ejecuta con otros valores que los del caso conocido.
fn run(engine: &Engine<Simulated>) -> Result<Vec<Tensor>, ModelError> {
    let input = TensorView::F32 {
        shape: &[1, 1, 2, 2],
        data: &[1.0, 2.0, 3.0, 4.0],
    };
    engine.run(&[("x", input)])
}

fn assert_runs(engine: &Engine<Simulated>) {
    let outputs = run(engine).unwrap();
    assert_eq!(outputs[0].f32(), Some(&[1.0, 2.0, 3.0, 4.0][..]));
}

fn log(backend: &Simulated) -> Vec<String> {
    backend.log.lock().unwrap().clone()
}

#[test]
fn keeps_one_accelerated_session() {
    let backend = Simulated::default();
    let engine = open(&backend, DirectMl).unwrap();
    assert_runs(&engine);
    assert_runs(&engine);

    let providers = engine.providers();
    assert_eq!(
        (providers.requested, providers.active),
        (DirectMl, DirectMl)
    );
    assert_eq!(providers.fallback, None);
    assert_eq!(providers.nodes.len(), 2);
    // La primera ejecución es la del caso conocido.
    let expected = [
        "abre directml",
        "ejecuta directml",
        "ejecuta directml",
        "ejecuta directml",
    ];
    assert_eq!(log(&backend), expected);
}

#[test]
fn does_not_run_the_known_case_in_cpu() {
    let backend = Simulated::default();
    let engine = open(&backend, Cpu).unwrap();
    assert_eq!(log(&backend), ["abre cpu"]);
    assert_eq!(engine.providers().active, Cpu);
    assert_eq!(engine.providers().nodes.len(), 1);
}

#[test]
fn falls_back_when_the_accelerator_cannot_be_used() {
    let cases = [
        (
            Simulated {
                cannot_open: Arc::new(Mutex::new(vec![DirectMl])),
                ..Simulated::default()
            },
            broken("abrir"),
        ),
        (
            Simulated {
                accelerated_nodes: 0,
                ..Simulated::default()
            },
            AttemptError::NoAssignedNodes { provider: DirectMl },
        ),
        (
            Simulated {
                cannot_run: vec![(DirectMl, 0)],
                ..Simulated::default()
            },
            broken("ejecutar"),
        ),
        (
            Simulated {
                inaccurate: Some(DirectMl),
                ..Simulated::default()
            },
            AttemptError::KnownCase(crate::Mismatch {
                tensor: "y",
                index: 0,
                expected: KNOWN_VALUES[0],
                found: KNOWN_VALUES[0] + 1.0,
            }),
        ),
        (
            Simulated {
                misshapen: Some(DirectMl),
                ..Simulated::default()
            },
            AttemptError::UnexpectedOutput(TensorProblem::Shape {
                name: "y".to_owned(),
                expected: "[1, 1, 2, 2]".to_owned(),
                found: "[2, 2, 1, 1]".to_owned(),
            }),
        ),
    ];
    for (backend, cause) in cases {
        let mut opened = None;
        let records = captured(|| opened = Some(open(&backend, DirectMl).unwrap()));
        let expected = format!("{cause}");
        assert!(
            records.contains("requested=directml active=cpu"),
            "{records}"
        );
        assert!(records.contains(&expected), "{records}");
        let engine = opened.unwrap();
        let providers = engine.providers();
        assert_eq!((providers.requested, providers.active), (DirectMl, Cpu));
        assert_eq!(providers.fallback, Some(cause));
        // El reparto es el de la sesión que se usa.
        assert_eq!(providers.nodes.len(), 1);
        assert_runs(&engine);

        let log = log(&backend);
        assert_eq!(log[log.len() - 2..], ["abre cpu", "ejecuta cpu"]);
        if !backend.cannot_open.lock().unwrap().contains(&DirectMl) {
            assert_eq!(log[log.len() - 3], "cierra directml");
        }
    }
}

#[test]
fn repeats_a_failed_run_in_cpu_and_stays_there() {
    let backend = Simulated {
        cannot_run: vec![(DirectMl, 2)],
        ..Simulated::default()
    };
    let engine = open(&backend, DirectMl).unwrap();
    assert_runs(&engine);
    assert_eq!(engine.providers().active, DirectMl);
    backend.log.lock().unwrap().clear();

    let records = captured(|| assert_runs(&engine));
    assert_eq!(records.matches("WARN").count(), 1, "{records}");
    let change = "requested=directml active=cpu cause=No se pudo ejecutar: simulado";
    assert!(records.contains(change), "{records}");
    assert_eq!(engine.providers().active, Cpu);
    assert_eq!(engine.providers().fallback, Some(broken("ejecutar")));
    assert_runs(&engine);
    let expected = [
        "ejecuta directml",
        "cierra directml",
        "abre cpu",
        "ejecuta cpu",
        "ejecuta cpu",
    ];
    assert_eq!(log(&backend), expected);
}

#[test]
fn reports_both_causes_when_cpu_fails_too() {
    let backend = Simulated {
        cannot_open: Arc::new(Mutex::new(vec![DirectMl, Cpu])),
        ..Simulated::default()
    };
    let error = open(&backend, DirectMl).err().unwrap();
    assert!(
        matches!(&error, ModelError::Fallback { provider: DirectMl, accelerator, cpu, .. }
            if **accelerator == broken("abrir") && *cpu == broken("abrir")),
        "{error:?}"
    );

    let error = open(&backend, Cpu).err().unwrap();
    assert!(matches!(error, ModelError::Cpu { .. }), "{error:?}");
}

#[test]
fn retries_cpu_if_it_could_not_open_after_a_failed_run() {
    let backend = Simulated {
        cannot_open: Arc::new(Mutex::new(vec![Cpu])),
        cannot_run: vec![(DirectMl, 1)],
        ..Simulated::default()
    };
    let engine = open(&backend, DirectMl).unwrap();
    for _ in 0..2 {
        let error = run(&engine).unwrap_err();
        assert!(
            matches!(&error, ModelError::Fallback { accelerator, cpu, .. }
                if **accelerator == broken("ejecutar") && *cpu == broken("abrir")),
            "{error:?}"
        );
        assert_eq!(engine.providers().active, Cpu);
    }
    backend.cannot_open.lock().unwrap().clear();
    assert_runs(&engine);
    let expected = [
        "abre directml",
        "ejecuta directml",
        "ejecuta directml",
        "cierra directml",
        "abre cpu",
        "abre cpu",
        "abre cpu",
        "ejecuta cpu",
    ];
    assert_eq!(log(&backend), expected);
}

#[test]
fn a_cpu_failure_keeps_the_session() {
    let backend = Simulated {
        cannot_run: vec![(Cpu, 0)],
        ..Simulated::default()
    };
    let engine = open(&backend, Cpu).unwrap();
    assert!(matches!(run(&engine), Err(ModelError::Cpu { .. })));
    assert_runs(&engine);
    assert_eq!(log(&backend), ["abre cpu", "ejecuta cpu", "ejecuta cpu"]);
}

#[test]
fn an_incompatible_contract_is_not_an_accelerator_failure() {
    let output = Simulated {
        output_name: "z",
        ..Simulated::default()
    };
    let error = open(&output, Cpu).err().unwrap();
    assert!(
        matches!(&error, ModelError::IncompatibleContract { problem: TensorProblem::Missing { name }, .. }
            if name == "y"),
        "{error:?}"
    );

    let backend = Simulated {
        input_name: "z",
        ..Simulated::default()
    };
    let error = open(&backend, DirectMl).err().unwrap();
    assert!(
        matches!(&error, ModelError::IncompatibleContract { problem: TensorProblem::Missing { name }, .. }
            if name == "x"),
        "{error:?}"
    );
    assert_eq!(log(&backend), ["abre directml", "cierra directml"]);
}

#[test]
fn an_invalid_input_does_not_reach_the_backend() {
    let backend = Simulated::default();
    let engine = open(&backend, DirectMl).unwrap();
    backend.log.lock().unwrap().clear();
    let input = TensorView::F32 {
        shape: &[1, 1, 4, 1],
        data: &KNOWN_VALUES,
    };
    let error = engine.run(&[("x", input)]).unwrap_err();
    assert!(
        matches!(error, ModelError::InvalidInput { .. }),
        "{error:?}"
    );
    assert!(log(&backend).is_empty());
    assert_eq!(engine.providers().active, DirectMl);
}
