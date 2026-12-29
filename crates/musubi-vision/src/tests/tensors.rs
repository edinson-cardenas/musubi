//! Contrato de tensores y mensajes de ONNX Runtime.

use crate::onnx::without_paths;
use crate::tensor::Dim::{Fixed, Free};
use crate::tensor::{DeclaredTensor, Sizes, check_declared, check_values};
use crate::{ElementType, TensorProblem, TensorSpec, TensorView};

const SPECS: &[TensorSpec] = &[
    TensorSpec {
        name: "a",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("N"), Fixed(3)],
    },
    TensorSpec {
        name: "b",
        element: ElementType::I64,
        limit: None,
        shape: &[Free("N")],
    },
];

fn declared(name: &str, element: &str, shape: &[Option<usize>]) -> DeclaredTensor {
    DeclaredTensor {
        name: name.to_owned(),
        element: element.to_owned(),
        shape: shape.to_vec(),
    }
}

#[test]
fn checks_what_a_file_declares() {
    let b = || declared("b", "i64", &[None]);
    let check = |tensors: Vec<DeclaredTensor>| {
        check_declared(SPECS, &tensors).map_err(|problem| problem.to_string())
    };
    // El orden no importa, y el archivo puede dejar libre lo que se fija.
    assert_eq!(
        check(vec![b(), declared("a", "f32", &[None, Some(3)])]),
        Ok(())
    );
    assert_eq!(
        check(vec![declared("a", "f32", &[None, None]), b()]),
        Ok(())
    );

    let cases = [
        (vec![b()], "falta el tensor 'a'"),
        (
            vec![declared("a", "f16", &[None, Some(3)]), b()],
            "el tensor 'a' es f16 y se esperaba f32",
        ),
        (
            vec![declared("a", "f32", &[None, Some(4)]), b()],
            "el tensor 'a' tiene forma [?, 4] y se esperaba [N, 3]",
        ),
        (
            vec![declared("a", "f32", &[Some(1), Some(3)]), b()],
            "el tensor 'a' tiene forma [1, 3] y se esperaba [N, 3]",
        ),
        (
            vec![declared("a", "f32", &[None]), b()],
            "el tensor 'a' tiene forma [?] y se esperaba [N, 3]",
        ),
        (
            vec![declared("a", "f32", &[None, Some(3)]), b(), b()],
            "sobra el tensor 'b'",
        ),
    ];
    for (tensors, expected) in cases {
        assert_eq!(check(tensors), Err(expected.to_owned()));
    }
}

#[test]
fn checks_the_values_of_a_run() {
    fn a<'a>(shape: &'a [usize], data: &'a [f32]) -> (&'static str, TensorView<'a>) {
        ("a", TensorView::F32 { shape, data })
    }
    let b = |data| ("b", TensorView::I64 { shape: &[2], data });
    let zeros = [0.0; 6];
    let check = |values: &[_]| check_values(SPECS, values, &mut Sizes::new());

    assert_eq!(check(&[b(&[1, 2]), a(&[2, 3], &zeros)]), Ok(()));
    let wrong: [&[_]; 7] = [
        &[a(&[2, 3], &zeros)],
        &[a(&[2, 3], &zeros), b(&[1])],
        // Otro tamaño de lote.
        &[a(&[1, 3], &zeros[..3]), b(&[1, 2])],
        &[a(&[3, 2], &zeros), b(&[1, 2])],
        &[a(&[2, 3], &zeros[..5]), b(&[1, 2])],
        &[a(&[2, 3], &zeros), b(&[1, 2]), b(&[1, 2])],
        &[
            (
                "a",
                TensorView::I64 {
                    shape: &[2, 3],
                    data: &[0; 6],
                },
            ),
            b(&[1, 2]),
        ],
    ];
    for values in wrong {
        assert!(check(values).is_err(), "{values:?}");
    }

    // El número de elementos desborda.
    let free = [TensorSpec {
        name: "a",
        element: ElementType::F32,
        limit: None,
        shape: &[Free("N"), Free("M")],
    }];
    let problem = check_values(&free, &[a(&[usize::MAX, 2], &[])], &mut Sizes::new());
    assert!(matches!(problem, Err(TensorProblem::Length { .. })));
}

#[test]
fn messages_do_not_carry_paths() {
    let model = r"\\?\C:\Mis obras\models\comic-detector";
    let known = Some((model, "comic-detector"));
    let cases = [
        (
            format!("Load model from {model} failed:Protobuf parsing failed."),
            "Load model from comic-detector failed:Protobuf parsing failed.",
        ),
        (
            r"No se pudo abrir D:\Mis obras\cap 1\a.onnx".into(),
            "No se pudo abrir",
        ),
        (
            r#"open file "\\servidor\Mis obras\a" failed"#.into(),
            "open file \"",
        ),
        ("open file /home/ana/mis obras/a failed".into(), "open file"),
        ("en C:/Mis obras/a".into(), "en"),
        // Los nombres de nodo se conservan.
        (
            "running MatMul node. Name:'/encoder/MatMul' Status: 1\nD:\\a".into(),
            "running MatMul node. Name:'/encoder/MatMul' Status: 1",
        ),
    ];
    for (message, expected) in cases {
        assert_eq!(without_paths(&message, known), expected);
    }
}
