//! Comandos de la CLI que trabajan con proyectos (§6.8).
//!
//! La lógica está en `musubi-pipeline`. Este crate traduce las opciones,
//! muestra el resultado y decide el código de salida. El binario y las pruebas
//! entran por [`execute`]; solo cambia la [`Session`] que aportan.

mod args;
mod bench;
pub mod corpus;
mod error;
mod inspect;
mod interrupt;
mod labels;
mod report;
mod run;

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::ArgMatches;
use musubi_pipeline::{CancellationToken, DraftLabel, Location, Orchestrator, PageContent};

pub use args::command;
pub use error::Exit;
pub use interrupt::{notice as interrupt_notice, watch as watch_interrupts};
pub use musubi_pipeline::Locations;

use error::CommandError;

/// Lo que un comando recibe de quien lo ejecuta.
pub struct Session<'a> {
    /// Configuración y ejecutores de etapa disponibles.
    pub orchestrator: Orchestrator,
    /// Etiquetas de cada página de un borrador, además de su marca.
    pub labels: &'a dyn Fn(&PageContent) -> Vec<DraftLabel>,
    pub cancel: CancellationToken,
    pub locations: Locations,
    /// Donde se crean las copias de trabajo que no se conservan. Tiene que existir.
    pub temporary: PathBuf,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
}

impl Session<'_> {
    /// Ruta absoluta y dónde está. Los comandos deben abrir esa misma ruta.
    fn classify(
        &self,
        what: &'static str,
        path: &Path,
    ) -> Result<(PathBuf, Location), CommandError> {
        match self.locations.classify(path) {
            (_, Location::Network) => Err(CommandError::NetworkLocation { what }),
            local => Ok(local),
        }
    }

    /// Muestra una línea informativa de `run`. Si no se puede escribir, el
    /// trabajo sigue y su resultado no cambia.
    fn inform(&mut self, message: fmt::Arguments<'_>) {
        let _ = writeln!(self.out, "{message}");
    }

    /// Como [`Self::inform`], en la salida de error.
    fn warn(&mut self, message: fmt::Arguments<'_>) {
        let _ = writeln!(self.err, "{message}");
    }

    /// Como [`Self::classify`], y avisa de una carpeta sincronizada.
    fn check_location(
        &mut self,
        what: &'static str,
        path: &Path,
    ) -> Result<(PathBuf, Location), CommandError> {
        let (path, location) = self.classify(what, path)?;
        if location == Location::Synced {
            self.warn_synced(what);
        }
        Ok((path, location))
    }

    fn warn_synced(&mut self, what: &str) {
        self.warn(format_args!(
            "Aviso: {what} está en una carpeta de OneDrive, que puede dañar la base al \
             sincronizarla. Pausa la sincronización o usa una carpeta que no se sincronice."
        ));
    }

    fn show_error(&mut self, error: &CommandError) {
        match error {
            CommandError::Pipeline(musubi_pipeline::PipelineError::Cancelled) => self.warn(
                format_args!("Cancelado. Repite la orden para continuar donde se quedó."),
            ),
            _ => self.warn(format_args!("Error: {error}.")),
        }
        if let Some(page) = error.input_page() {
            self.warn(format_args!("  {}", labels::input_page(page)));
        }
        if let Some(hint) = error.hint() {
            self.warn(format_args!("{hint}"));
        }
    }
}

/// Ejecuta un comando de proyecto y muestra su error, si lo hay. Devuelve
/// `None` con cualquier otro.
pub fn execute(matches: &ArgMatches, session: &mut Session<'_>) -> Option<Exit> {
    let result = match matches.subcommand()? {
        ("run", options) => run::run(options, session),
        ("inspect", options) => inspect::inspect(options, session),
        ("bench", options) => bench::bench(options, session),
        ("export-annotations", options) => corpus::export_command(options, session),
        _ => return None,
    };
    Some(result.unwrap_or_else(|error| {
        session.show_error(&error);
        error.exit()
    }))
}

/// Sustituye el aviso de pánico por uno sin su mensaje, que podría llevar
/// texto del capítulo o rutas del usuario. Del código solo muestra el nombre
/// del archivo y la línea: su ruta es la del equipo que compiló.
pub fn hide_panic_messages() {
    std::panic::set_hook(Box::new(|panic| {
        let location = panic.location().map_or_else(String::new, |location| {
            // `file` lleva los separadores del equipo que compiló.
            let name = location.file().rsplit(['/', '\\']).next();
            format!(" ({}:{})", name.unwrap_or_default(), location.line())
        });
        // `eprintln!` provocaría otro pánico si stderr está cerrado.
        let _ = writeln!(
            std::io::stderr(),
            "Error interno de Musubi{location}. Lo que ya estaba guardado se conserva."
        );
    }));
}
