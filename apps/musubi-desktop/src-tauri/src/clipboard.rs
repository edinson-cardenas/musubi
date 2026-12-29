//! Copia texto en el portapapeles del sistema.
//!
//! WebView2 da por hecha una copia aunque otro programa tenga ocupado el
//! portapapeles y no se haya copiado nada. Aquí se espera un poco a que quede
//! libre y, si no se pudo copiar, se devuelve un error.
//!
//! Puede ser guion del capítulo: no entra en el historial del portapapeles de
//! Windows ni se sincroniza con su nube (§8).

use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CommandError;

/// Cuánto se espera a que otro programa suelte el portapapeles. Lo normal es
/// que lo ocupe unos milisegundos.
const PATIENCE: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(25);

/// Se conserva entre copias: en Linux, lo copiado se pierde al soltarlo.
#[derive(Default)]
pub struct Clipboard(Mutex<Option<arboard::Clipboard>>);

impl Clipboard {
    /// Bloquea el hilo hasta que copia `text` o se agota la espera.
    pub fn copy(&self, text: &str) -> Result<(), CommandError> {
        let text = with_system_newlines(text);
        until_free(PATIENCE, || {
            let mut system = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let clipboard = match &mut *system {
                Some(clipboard) => clipboard,
                empty => empty.insert(arboard::Clipboard::new()?),
            };
            write(clipboard, &text)
        })
    }
}

fn write(clipboard: &mut arboard::Clipboard, text: &str) -> Result<(), arboard::Error> {
    let entry = clipboard.set();
    #[cfg(windows)]
    let entry = {
        use arboard::SetExtWindows;
        entry.exclude_from_history().exclude_from_cloud()
    };
    entry.text(text)
}

/// Repite `write` mientras otro programa ocupe el portapapeles.
fn until_free(
    patience: Duration,
    mut write: impl FnMut() -> Result<(), arboard::Error>,
) -> Result<(), CommandError> {
    let start = Instant::now();
    loop {
        match write() {
            Ok(()) => return Ok(()),
            Err(arboard::Error::ClipboardOccupied) if start.elapsed() < patience => {
                thread::sleep(PAUSE);
            }
            Err(arboard::Error::ClipboardOccupied) => return Err(CommandError::clipboard_busy()),
            Err(_) => return Err(CommandError::clipboard()),
        }
    }
}

/// Algunos programas de Windows no parten las líneas que acaban solo en `\n`.
fn with_system_newlines(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    /// Responde lo indicado en cada intento y cuenta cuántos hubo.
    fn attempts(
        patience: Duration,
        answer: impl Fn(u32) -> Result<(), arboard::Error>,
    ) -> (Result<(), CommandError>, u32) {
        let mut count = 0;
        let result = until_free(patience, || {
            count += 1;
            answer(count)
        });
        (result, count)
    }

    #[test]
    fn waits_until_another_program_releases_the_clipboard() {
        let (result, count) = attempts(Duration::from_secs(60), |attempt| {
            if attempt < 4 {
                Err(arboard::Error::ClipboardOccupied)
            } else {
                Ok(())
            }
        });
        assert_eq!((result, count), (Ok(()), 4));
    }

    #[test]
    fn a_copy_that_never_happened_is_an_error() {
        let patience = PAUSE * 3;
        let start = Instant::now();
        let (result, _) = attempts(patience, |_| Err(arboard::Error::ClipboardOccupied));
        assert_eq!(result.unwrap_err().code, ErrorCode::Busy);
        assert!(start.elapsed() >= patience);
    }

    #[test]
    fn other_failures_are_not_repeated() {
        let (result, count) = attempts(Duration::from_secs(60), |_| {
            Err(arboard::Error::ClipboardNotSupported)
        });
        assert_eq!(result.unwrap_err().code, ErrorCode::Internal);
        assert_eq!(count, 1);
    }

    #[test]
    fn lines_end_as_the_system_expects() {
        let expected = if cfg!(windows) {
            "先輩、\r\n遅い\r\nですよ"
        } else {
            "先輩、\n遅い\nですよ"
        };
        assert_eq!(with_system_newlines("先輩、\n遅い\r\nですよ"), expected);
    }
}
