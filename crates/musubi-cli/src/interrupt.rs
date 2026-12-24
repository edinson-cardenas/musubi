//! Ctrl+C durante una ejecución (§5 «Progreso y cancelación»).

use std::io::{self, Write};
use std::thread;

use musubi_pipeline::CancellationToken;

use crate::Exit;

/// Con el primer Ctrl+C cancela `cancel`: la ejecución conserva lo confirmado
/// y termina por sí sola. Con el segundo termina el proceso sin esperar.
pub fn watch(cancel: CancellationToken) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // Un solo receptor para las dos señales: con otro registrado después de la
    // primera se podría perder la segunda.
    let mut signals = {
        let _guard = runtime.enter();
        interrupts()?
    };
    thread::Builder::new()
        .name("ctrl-c".to_owned())
        .spawn(move || {
            runtime.block_on(handle(
                async || signals.recv().await,
                || request_cancel(&cancel, &mut io::stderr()),
                || std::process::exit(Exit::Cancelled.code().into()),
            ));
        })?;
    Ok(())
}

#[cfg(windows)]
fn interrupts() -> io::Result<tokio::signal::windows::CtrlC> {
    tokio::signal::windows::ctrl_c()
}

#[cfg(unix)]
fn interrupts() -> io::Result<tokio::signal::unix::Signal> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
}

fn request_cancel(cancel: &CancellationToken, err: &mut dyn Write) {
    cancel.cancel();
    // Sin stderr la cancelación sigue igual, y el hilo espera la segunda señal.
    let _ = writeln!(
        err,
        "Cancelando: se conserva lo confirmado. Pulsa Ctrl+C otra vez para terminar de inmediato."
    );
}

/// Espera dos señales de `next`. Si ya no se pueden recibir, no hace nada.
async fn handle(
    mut next: impl AsyncFnMut() -> Option<()>,
    first: impl FnOnce(),
    second: impl FnOnce(),
) {
    if next().await.is_none() {
        return;
    }
    first();
    if next().await.is_some() {
        second();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Lo que ocurre al recibir `signals` señales antes de que se cierre el
    /// receptor.
    fn after(mut signals: usize) -> Vec<&'static str> {
        let events = RefCell::new(Vec::new());
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(handle(
                async || {
                    signals = signals.checked_sub(1)?;
                    Some(())
                },
                || events.borrow_mut().push("cancelar"),
                || events.borrow_mut().push("terminar"),
            ));
        events.into_inner()
    }

    #[test]
    fn the_first_signal_cancels_and_the_second_ends_the_process() {
        assert_eq!(after(0), [""; 0]);
        assert_eq!(after(1), ["cancelar"]);
        assert_eq!(after(2), ["cancelar", "terminar"]);
    }

    #[test]
    fn a_closed_error_output_does_not_prevent_the_cancellation() {
        struct Closed;
        impl Write for Closed {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
        }
        let cancel = CancellationToken::new();
        request_cancel(&cancel, &mut Closed);
        assert!(cancel.is_cancelled());
    }
}
