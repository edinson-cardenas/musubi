//! Textos con los que se muestran los estados y contadores.

use musubi_pipeline::{
    AssetProblemKind, EffectiveReview, InputPage, Issue, LlmFlag, PageFailure, PageNotices,
    PlanState, UnitOutcome, UnsupportedVariant,
};

/// Texto de un estado de unidad para una y para varias.
pub(crate) type Label = (&'static str, &'static str);

const fn same(text: &'static str) -> Label {
    (text, text)
}

/// Resultados de una unidad en el orden en que se muestran, con su clave en el
/// informe JSON y su texto.
pub(crate) const OUTCOMES: [(UnitOutcome, &str, Label); 14] = [
    (
        UnitOutcome::Executed,
        "executed",
        ("procesada", "procesadas"),
    ),
    (UnitOutcome::Reused, "reused", ("vigente", "vigentes")),
    (UnitOutcome::Skipped, "skipped", ("omitida", "omitidas")),
    (UnitOutcome::Failed, "failed", same("con error")),
    (
        UnitOutcome::Blocked,
        "blocked",
        same("a la espera de otra etapa"),
    ),
    (
        UnitOutcome::ModelUnavailable,
        "model_unavailable",
        same("a la espera de su modelo"),
    ),
    (
        UnitOutcome::Discarded,
        "discarded",
        ("descartada", "descartadas"),
    ),
    (
        UnitOutcome::Uncertain,
        "uncertain",
        same("con un envío incierto"),
    ),
    (
        UnitOutcome::PendingConsent,
        "pending_consent",
        same("sin autorización de envío"),
    ),
    (
        UnitOutcome::PendingRelaunch,
        "pending_relaunch",
        same("por relanzar"),
    ),
    (
        UnitOutcome::DeferredRemote,
        "deferred_remote",
        ("remota aplazada", "remotas aplazadas"),
    ),
    (
        UnitOutcome::DeferredExport,
        "deferred_export",
        ("de exportación aplazada", "de exportación aplazadas"),
    ),
    (
        UnitOutcome::Cancelled,
        "cancelled",
        ("cancelada", "canceladas"),
    ),
    (
        UnitOutcome::Interrupted,
        "interrupted",
        ("interrumpida", "interrumpidas"),
    ),
];

pub(crate) const fn plan_state(state: PlanState) -> Label {
    match state {
        PlanState::Pending => ("pendiente", "pendientes"),
        PlanState::Current => ("vigente", "vigentes"),
        PlanState::Skipped => ("omitida", "omitidas"),
        PlanState::Stale => ("obsoleta", "obsoletas"),
        PlanState::Failed => same("con error"),
        PlanState::MissingOutputs => same("sin alguno de sus recursos"),
        PlanState::Uncertain => same("con un envío incierto"),
    }
}

pub(crate) const fn review(status: EffectiveReview) -> &'static str {
    match status {
        EffectiveReview::Pending => "pendiente",
        EffectiveReview::Reviewed => "revisado",
        EffectiveReview::AwaitingScene => "a la espera de una escena vigente",
        EffectiveReview::Approved => "aprobado",
    }
}

pub(crate) const fn issue(issue: Issue) -> &'static str {
    match issue {
        Issue::LowKindConfidence => "tipo dudoso",
        Issue::LowOcrConfidence => "lectura dudosa",
        Issue::MissingBubbleMask => "sin máscara de globo",
        Issue::MissingTextMask => "sin máscara de texto",
        Issue::ProtectedArtOverlap => "texto sobre arte protegido",
        Issue::InpaintFailed => "no se pudo rellenar el fondo",
        Issue::NoSfxAnchor => "onomatopeya sin ancla",
        Issue::Overflow => "el texto no cabe",
        Issue::MissingGlyph => "falta un glifo en la fuente",
        Issue::LayoutCollision => "colisión en la composición",
        Issue::TranslationFailed => "falló la traducción",
        Issue::StaleTranslation => "traducción obsoleta",
        Issue::StaleHumanField => "decisión del editor por confirmar",
        Issue::RegionConflict => "conflicto de región",
        Issue::NoteConflict => "conflicto de nota",
        Issue::Flag(LlmFlag::DoubtfulOcr) => "aviso: lectura dudosa",
        Issue::Flag(LlmFlag::DoesNotFit) => "aviso: puede no caber",
        Issue::Flag(LlmFlag::Ambiguous) => "aviso: ambiguo",
        Issue::Flag(LlmFlag::Wordplay) => "aviso: juego de palabras",
    }
}

/// Página de la entrada y nombre de su archivo, para que el usuario lo
/// encuentre. El nombre se escapa: podría contener secuencias de control de la
/// terminal.
pub(crate) fn input_page(page: &InputPage) -> String {
    let file = page.file.to_string_lossy();
    if page.in_pdf {
        format!("página {} de {file:?}", page.number)
    } else {
        format!("página {}, {file:?}", page.number)
    }
}

/// Lo que cambió al importar una página respecto del original.
pub(crate) fn notices(notices: PageNotices) -> Vec<String> {
    let PageNotices {
        damaged_profile,
        reduced_dpi,
        annotations,
    } = notices;
    [
        damaged_profile.then(|| "su perfil de color está dañado y se trató como sRGB".to_owned()),
        reduced_dpi.map(|dpi| format!("es muy grande y se redujo su resolución a {dpi} DPI")),
        annotations
            .then(|| "tenía anotaciones o campos de formulario que no se importaron".to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Qué hacer con una página de un PDF que no se pudo importar.
pub(crate) const fn pdf_page_advice(failure: PageFailure) -> &'static str {
    match failure {
        PageFailure::Unreadable(_) => {
            "Comprueba que su disco siga conectado y que puedas leer el archivo."
        }
        PageFailure::TooLarge => {
            "Vuelve a exportar el PDF tras reducir la resolución de sus imágenes o el tamaño de la \
             página."
        }
        // Sin pérdida, las demás páginas siguen siendo iguales.
        PageFailure::Unsupported(_) => {
            "Vuelve a exportar el PDF con las imágenes en compresión ZIP, que no pierde calidad."
        }
        PageFailure::Damaged(_) => "Vuelve a exportar el PDF o consigue otra copia.",
    }
}

/// Clave del informe JSON de un fallo al importar una página y qué hacer con
/// su archivo, si es una imagen suelta.
pub(crate) const fn page_failure(failure: PageFailure) -> (&'static str, &'static str) {
    match failure {
        PageFailure::Unreadable(_) => (
            "unreadable",
            "Comprueba que ningún programa lo tenga abierto y que puedas leerlo.",
        ),
        PageFailure::Damaged(_) => ("damaged", "Vuelve a exportarla o recupérala de una copia."),
        PageFailure::TooLarge => (
            "too_large",
            "Si es una tira muy larga, divídela en varias imágenes. Si no, vuelve a guardarla como \
             PNG sin metadatos o con menos resolución.",
        ),
        PageFailure::Unsupported(UnsupportedVariant::Animated) => {
            ("animated", "Guárdala como una imagen fija.")
        }
        PageFailure::Unsupported(UnsupportedVariant::Cmyk) => ("cmyk", "Conviértela a RGB."),
        PageFailure::Unsupported(UnsupportedVariant::Format) => {
            ("format", "Conviértela a PNG, JPG o WEBP.")
        }
    }
}

pub(crate) const fn asset_problem(kind: AssetProblemKind) -> &'static str {
    match kind {
        AssetProblemKind::Missing => "falta",
        AssetProblemKind::Corrupt => "está dañado",
        AssetProblemKind::NotRegularFile => "no es un archivo normal",
    }
}

/// «1 región» o «3 regiones».
pub(crate) fn count(amount: usize, one: &str, many: &str) -> String {
    format!("{amount} {}", if amount == 1 { one } else { many })
}
