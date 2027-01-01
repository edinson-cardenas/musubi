//! Tipos que cruzan entre Rust y la interfaz. Los del dominio no se exponen.
//!
//! TypeScript los recibe generados en `src/generated/types.ts`. Los ID y las
//! revisiones viajan como texto: una revisión es un entero de 64 bits y un
//! número de JavaScript no los representa todos.

use std::collections::BTreeMap;

use musubi_pipeline::{
    ConflictResolution, RegionKind as DomainKind, SourceLanguage as DomainSource,
    TargetLanguage as DomainTarget,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::CommandError;

/// Lo que muestra la aplicación antes de abrir un proyecto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HomeView {
    /// Versión de Musubi, según SemVer.
    pub version: String,
    /// Del último que se abrió al más antiguo.
    pub recents: Vec<RecentProject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RecentProject {
    pub id: u32,
    /// Nombre de su carpeta, sin la extensión.
    pub name: String,
    /// Nombre de la carpeta que lo contiene. Vacío en la raíz de un disco.
    pub folder: String,
    /// Etiqueta del idioma de origen.
    pub source_language: String,
    /// Páginas que tenía la última vez que se abrió.
    pub pages: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    /// Nombre de su carpeta, sin la extensión.
    pub name: String,
    /// Etiqueta del idioma de origen, por ejemplo `ja`.
    pub source_language: String,
    /// En orden, también las que faltan por importar.
    pub pages: Vec<PageItem>,
    /// Está en una carpeta de OneDrive, que puede dañar su base.
    pub synced: bool,
}

/// Proyecto que se está preparando. Las carpetas solo llevan su nombre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DraftView {
    /// Carpeta de las imágenes.
    pub pages: String,
    /// Imágenes que tiene.
    pub count: u32,
    /// Nombre propuesto, que no está ocupado.
    pub name: String,
    /// `null` si aún no hay ninguna carpeta donde guardarlo.
    pub destination: Option<DestinationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DestinationView {
    pub folder: String,
    /// Es una carpeta de OneDrive, que puede dañar la base del proyecto.
    pub synced: bool,
}

/// Proyecto que se crea con las carpetas ya elegidas.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateRequest {
    pub name: String,
    pub source_language: SourceLanguage,
    pub target_language: TargetLanguage,
}

/// Idiomas de los que se puede traducir en esta versión.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
pub enum SourceLanguage {
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "en")]
    English,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
pub enum TargetLanguage {
    #[serde(rename = "es-419")]
    LatinAmericanSpanish,
    #[serde(rename = "es-ES")]
    EuropeanSpanish,
}

impl From<SourceLanguage> for DomainSource {
    fn from(language: SourceLanguage) -> Self {
        match language {
            SourceLanguage::Japanese => Self::Japanese,
            SourceLanguage::English => Self::English,
        }
    }
}

impl From<TargetLanguage> for DomainTarget {
    fn from(language: TargetLanguage) -> Self {
        match language {
            TargetLanguage::LatinAmericanSpanish => Self::LatinAmericanSpanish,
            TargetLanguage::EuropeanSpanish => Self::EuropeanSpanish,
        }
    }
}

/// Por dónde va una importación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportStep {
    /// Páginas ya guardadas, o que no se pudieron importar.
    pub settled: u32,
    /// 0 mientras se comprueba la carpeta.
    pub total: u32,
}

/// Proyecto después de importar, aunque se cancelara o fallara a mitad.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportView {
    pub project: ProjectView,
    /// Usa la serie que ya había junto a él con su nombre.
    pub reused_series: bool,
    /// Archivos que hay que revisar. Solo se saben al importar: el proyecto no
    /// los guarda.
    pub files: Vec<InputFile>,
    /// Por qué no terminó. `null` si terminó o se canceló.
    pub problem: Option<CommandError>,
}

/// Qué hace la detección en cada momento, en su orden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum DetectStage {
    /// Busca los globos y los textos. Cuenta páginas.
    Balloons,
    /// Sigue el contorno de los globos. Cuenta textos.
    Outlines,
    /// Busca las viñetas y propone el orden. Cuenta páginas.
    Panels,
    /// Propone el tipo. Cuenta textos.
    Kinds,
    /// Lee el texto original. Cuenta textos.
    Texts,
}

/// Por dónde va una detección.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DetectStep {
    pub stage: DetectStage,
    /// Páginas o textos terminados.
    pub settled: u32,
    pub total: u32,
}

/// Proyecto después de detectar, aunque se cancelara o fallara a mitad.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DetectView {
    pub project: ProjectView,
    pub cancelled: bool,
    /// Hizo algo. Si no, ya estaba todo al día.
    pub changed: bool,
    /// Números de las páginas en las que algo falló. Repetir puede resolverlo.
    pub failed: Vec<u32>,
    /// Números de las páginas que no se admiten por su tamaño.
    pub too_large: Vec<u32>,
    /// Por qué no terminó o qué no se pudo hacer, como leer sin su modelo.
    pub problems: Vec<CommandError>,
}

/// Modelos y bibliotecas que faltan o, si se han comprobado, que hay que reponer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelsView {
    /// Vacío si está todo instalado.
    pub missing: Vec<ModelItem>,
    /// Lo que hay que descargar. Cero si basta con lo ya descargado.
    pub megabytes: u32,
}

/// Modelo o biblioteca que falta.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelItem {
    pub name: String,
    pub license: String,
    pub license_url: String,
}

/// Por dónde va la descarga de los modelos, en megabytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InstallStep {
    pub settled: u32,
    pub total: u32,
}

/// Archivo del que sale una página.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct InputFile {
    pub page: u32,
    /// Nombre, sin su carpeta.
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageItem {
    pub id: String,
    pub number: u32,
    pub regions: u32,
    pub panels: u32,
    /// Conflictos que esperan una decisión.
    pub conflicts: u32,
    /// Dirección de su imagen, para la miniatura. `null` si no está disponible.
    pub image: Option<String>,
    /// Tamaño de su imagen. `null` si no está disponible.
    pub size: Option<PageSize>,
    /// Qué cambió al importarla y conviene comprobar.
    pub notice: Option<String>,
    /// Por qué no se puede abrir. `null` si está disponible.
    pub unavailable: Option<Unavailable>,
}

/// Píxeles de una imagen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageSize {
    pub width: u32,
    pub height: u32,
}

/// Página que no se llegó a importar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Unavailable {
    pub reason: String,
    pub recovery: Recovery,
}

/// Cómo se consigue una página que falta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum Recovery {
    /// Su archivo no sirve: hay que sustituirlo y repetir la importación.
    Replace,
    /// La importación no terminó o no pudo leer el archivo: basta con
    /// repetirla.
    Repeat,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PageView {
    pub id: String,
    pub number: u32,
    /// Tamaño de la imagen de trabajo, en píxeles.
    pub width: u32,
    pub height: u32,
    /// Dirección de la imagen original en el protocolo de la aplicación.
    pub image: String,
    /// En orden de lectura.
    pub regions: Vec<RegionView>,
    pub panels: Vec<PanelView>,
    /// En el orden de lectura de lo que ya estaba.
    pub conflicts: Vec<ConflictView>,
    pub revisions: SeenRevisions,
    pub history: HistoryView,
}

/// Revisiones de lo que muestra una lectura. Cada edición las devuelve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeenRevisions {
    pub chapter: String,
    /// De la página y de las que comparten alguna nota con ella, por su ID.
    #[ts(type = "Record<string, string>")]
    pub pages: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RegionView {
    pub id: String,
    pub kind: RegionKind,
    pub geometry: Geometry,
    pub source_text: SourceText,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PanelView {
    pub id: String,
    pub geometry: Geometry,
}

/// El detector no coincide con lo que marcó el editor, que tiene que decidir
/// (§4.4).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// Regiones, o viñetas, que ya estaban, en orden de lectura.
    pub existing: Vec<String>,
    /// Lo que propone el detector. Vacío si no encuentra lo que ya estaba.
    pub proposals: Vec<Geometry>,
}

/// Texto fuente de una región.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum SourceText {
    /// Nadie lo ha escrito todavía.
    Unset,
    Set {
        text: String,
    },
    /// El editor indicó que no hay texto.
    Cleared,
}

/// En píxeles de la imagen de trabajo, con origen arriba a la izquierda (§4.2).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Geometry {
    pub bbox: Bounds,
    pub contour: Option<Vec<Point>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

macro_rules! region_kinds {
    ($($name:ident),*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[serde(rename_all = "camelCase")]
        pub enum RegionKind {
            $($name),*
        }

        impl From<DomainKind> for RegionKind {
            fn from(kind: DomainKind) -> Self {
                match kind {
                    $(DomainKind::$name => Self::$name),*
                }
            }
        }

        impl From<RegionKind> for DomainKind {
            fn from(kind: RegionKind) -> Self {
                match kind {
                    $(RegionKind::$name => Self::$name),*
                }
            }
        }
    };
}

region_kinds!(
    DialogueBubble,
    ThoughtBubble,
    NarrationBox,
    SfxFloating,
    BackgroundText,
    Ignore
);

/// Lo que se puede deshacer y rehacer en el proyecto.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HistoryView {
    pub undo: Option<HistoryStep>,
    pub redo: Option<HistoryStep>,
}

/// Edición que se puede deshacer o rehacer. La interfaz la devuelve tal cual
/// la recibió.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryStep {
    pub target: String,
    /// Revisiones de lo que cambió, en una forma que solo interpreta Rust.
    pub seen: String,
    /// Qué hizo, para mostrarlo: «cambiar el tipo».
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditRequest {
    pub page: String,
    pub seen: SeenRevisions,
    pub edit: PageEdit,
}

/// Ediciones del anotador. No aprueba, traduce ni ejecuta etapas.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum PageEdit {
    CreateRegion {
        kind: RegionKind,
        shape: Shape,
    },
    /// Con una caja, la región se queda sin contorno.
    SetRegionShape {
        region: String,
        shape: Shape,
    },
    SetRegionKind {
        region: String,
        kind: RegionKind,
    },
    /// `null` registra que la región no tiene texto.
    SetSourceText {
        region: String,
        text: Option<String>,
    },
    /// Todas las regiones de la página en su orden nuevo.
    OrderRegions {
        regions: Vec<String>,
    },
    ArchiveRegion {
        region: String,
    },
    CreatePanel {
        shape: Shape,
    },
    SetPanelShape {
        panel: String,
        shape: Shape,
    },
    OrderPanels {
        panels: Vec<String>,
    },
    ArchivePanel {
        panel: String,
    },
    /// Resuelve el conflicto al que pertenece la región.
    ResolveRegionConflict {
        region: String,
        resolution: Resolution,
    },
    ResolvePanelConflict {
        panel: String,
        resolution: Resolution,
    },
}

/// Qué se hace con un conflicto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum Resolution {
    /// Deja lo que ya estaba.
    Keep,
    /// Quita lo que ya estaba y pone lo que propone el detector.
    Accept,
}

impl From<Resolution> for ConflictResolution {
    fn from(resolution: Resolution) -> Self {
        match resolution {
            Resolution::Keep => Self::KeepExisting,
            Resolution::Accept => Self::AcceptDetections,
        }
    }
}

/// Forma que fija el editor. La caja de un contorno son sus límites.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Shape {
    Box { bbox: Bounds },
    Contour { points: Vec<Point> },
}

/// Resultado de una edición, ya guardada.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    /// Página que cambió. Deshacer puede cambiar una distinta de la que se ve.
    pub page_id: String,
    /// La página leída después de guardar. `null` si no se pudo leer: el
    /// cambio está guardado, así que hay que leerla y no repetirlo.
    pub page: Option<PageView>,
    /// Región o viñeta que creó o recuperó.
    pub created: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use ts_rs::Config;

    use super::*;
    use crate::error::ErrorCode;

    /// Con esta variable, la prueba escribe el archivo en vez de compararlo.
    /// La usa `npm run generate:types`.
    const UPDATE: &str = "MUSUBI_UPDATE_TYPES";

    fn declarations() -> String {
        let config = Config::default();
        let mut text = String::from(
            "// Generado desde Rust con `npm run generate:types`. No se edita a mano.\n",
        );
        macro_rules! declare {
            ($($name:ty),* $(,)?) => {
                $(
                    text.push_str("\nexport ");
                    text.push_str(&<$name as TS>::decl(&config));
                    text.push('\n');
                )*
            };
        }
        declare!(
            ProjectView,
            PageItem,
            PageSize,
            Unavailable,
            Recovery,
            PageView,
            SeenRevisions,
            RegionView,
            PanelView,
            ConflictView,
            SourceText,
            Geometry,
            Bounds,
            Point,
            RegionKind,
            HistoryView,
            HistoryStep,
            EditRequest,
            PageEdit,
            Resolution,
            Shape,
            EditResult,
            CommandError,
            ErrorCode,
            HomeView,
            RecentProject,
            DraftView,
            DestinationView,
            CreateRequest,
            SourceLanguage,
            TargetLanguage,
            ImportStep,
            ImportView,
            DetectStage,
            DetectStep,
            DetectView,
            ModelsView,
            ModelItem,
            InstallStep,
            InputFile,
        );
        text
    }

    #[test]
    fn generated_types_are_up_to_date() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/generated/types.ts");
        let expected = declarations();
        if std::env::var_os(UPDATE).is_some() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &expected).unwrap();
        }
        let found = fs::read_to_string(&path).unwrap_or_default();
        assert!(
            found.replace("\r\n", "\n") == expected,
            "los tipos de TypeScript no están al día: ejecuta `npm run generate:types`"
        );
    }

    #[test]
    fn an_unknown_edit_or_field_is_rejected() {
        for text in [
            r#"{"type":"approveRegion","region":"01ARZ3NDEKTSV4RRFFQ69G5FAV"}"#,
            r#"{"type":"setTranslation","region":"01ARZ3NDEKTSV4RRFFQ69G5FAV","text":"hola"}"#,
            r#"{"type":"archiveRegion","region":"01ARZ3NDEKTSV4RRFFQ69G5FAV","force":true}"#,
            r#"{"type":"setRegionKind","region":"01ARZ3NDEKTSV4RRFFQ69G5FAV","kind":"Approved"}"#,
            r#"{"type":"resolveRegionConflict","region":"01ARZ3NDEKTSV4RRFFQ69G5FAV"}"#,
            r#"{"type":"createPanel","shape":{"type":"box","bbox":{"x":"0","y":0,"width":1,"height":1}}}"#,
        ] {
            assert!(serde_json::from_str::<PageEdit>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn coordinates_cross_the_boundary_without_changes() {
        for value in [0.1_f32, 1234.567, 16_383.998, 3.0] {
            let sent = Point { x: value, y: 0.0 };
            // JavaScript lee el texto como `f64` y lo vuelve a escribir.
            let read: serde_json::Value =
                serde_json::from_str(&serde_json::to_string(&sent).unwrap()).unwrap();
            let back: Point = serde_json::from_str(&read.to_string()).unwrap();
            assert_eq!(back, sent);
        }
    }
}
