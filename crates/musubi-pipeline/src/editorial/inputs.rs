//! Entradas de cada campo editorial y campos obsoletos (§4.4).
//!
//! La huella de un campo resume lo que el editor tiene delante al decidirlo.
//! Se guarda con el valor, y si después cambia, la decisión se conserva y se
//! marca `StaleHumanField`, o `StaleTranslation` en una traducción automática.
//! Las notas no guardan incidencias: sus campos obsoletos se calculan.
//!
//! | Campo | Entradas |
//! |---|---|
//! | Geometría | Imagen de origen |
//! | Tipo, tratamiento de fondo | Origen y geometría |
//! | Máscara de texto | Origen y geometría |
//! | Máscara de globo | Origen, geometría y máscara de texto |
//! | Viñeta de una región | Geometría de la región y de las viñetas |
//! | Texto fuente | Origen, geometría e idioma de origen |
//! | Personaje, registro | Texto fuente |
//! | Traducción | Texto fuente, tipo, fondo, personaje, registro e idioma de destino |
//! | Ancla | Origen, geometría y traducción |
//! | Término, explicación | Texto fuente de la región de origen |
//! | Anclaje de una nota | Traducción de su región |
//! | Selección de una nota | Término |
//!
//! Las secuencias, la banda y el destino de una nota no tienen entradas. Solo
//! cuenta el valor visible, no su procedencia ni si el editor lo despejó.
//!
//! **Las dos huellas de lo que escribe `translate`.** Una traducción, un
//! término o una explicación del editor usan las entradas de la tabla
//! ([`decision_inputs`]): el glosario, la biblia y la guía no los dejan
//! obsoletos. Una propuesta automática suma ese contexto
//! ([`TranslationContext`]), así que un cambio la deja obsoleta y retira la
//! aprobación de su región o de su nota. Ninguna de las dos incluye el texto
//! de otras regiones: corregirlo solo deja obsoleto el lote. Los adaptadores
//! proponen siempre con [`TranslationContext::propose`] y
//! [`TranslationContext::propose_note`], la única forma de obtener la segunda.
//!
//! Los personajes de la serie no forman parte del contexto: llegan al texto a
//! través de la biblia, y solo cuentan si cambia su contenido (§4.4).

use musubi_domain::{
    AssetRef, Chapter, ChapterContent, CharacterId, CulturalNote, EditorialField, EditorialText,
    ElementRef, FieldState, Fingerprint, NoteDestination, OptionalField, Page, Panel, Proposal,
    RegionId, Register, SourceLanguage, StageKind, TargetLanguage, TextRegion, Tracked, UnitResult,
};
use musubi_store::{FingerprintHasher, LinguisticContent, SeriesSnapshot, StoredUnit};

use crate::canonical::{
    hash_geometry, hash_mask_ref, hash_page_source, hash_result, hash_text_value,
};

/// Ajustes del capítulo de los que dependen los campos y las revisiones.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Settings {
    source: SourceLanguage,
    target: TargetLanguage,
    /// Destino de las notas sin ajuste propio.
    pub(crate) destination: NoteDestination,
    /// Glosario, guía lingüística, idioma de destino y resultado de la biblia,
    /// sin los personajes de la serie. Cuenta lo que dice la biblia, no si está vigente:
    /// corregir el texto de una región la deja obsoleta sin cambiarla.
    pub(crate) context: Fingerprint,
}

impl Settings {
    /// `bible` son las salidas y el resultado guardados de esa unidad.
    pub(crate) fn new(
        chapter: &Chapter,
        series: &SeriesSnapshot,
        bible: Option<(&[AssetRef], UnitResult)>,
    ) -> Self {
        let mut h = FingerprintHasher::new("musubi.pipeline.translation_context");
        let linguistic = LinguisticContent {
            characters: &[],
            ..series.linguistic(&chapter.style)
        };
        h.fingerprint(linguistic.fingerprint());
        // El primer intento de la biblia todavía no tiene contenido.
        match bible.filter(|(outputs, result)| !outputs.is_empty() || *result != UnitResult::None) {
            Some((outputs, result)) => {
                h.text("bible");
                hash_result(&mut h, outputs, result);
            }
            None => {
                h.text("no-bible");
            }
        }
        let style = series.series().style.for_chapter(&chapter.style);
        Self {
            source: chapter.source_language,
            target: style.target,
            destination: style.notes.destination,
            context: h.finish(),
        }
    }

    pub(crate) fn from_units<'a>(
        chapter: &Chapter,
        series: &SeriesSnapshot,
        units: impl IntoIterator<Item = &'a StoredUnit>,
    ) -> Self {
        let bible = units
            .into_iter()
            .find(|unit| unit.state.stage == StageKind::Bible);
        Self::new(chapter, series, bible.map(unit_content))
    }
}

/// Lo que produjo una unidad.
pub(crate) fn unit_content(unit: &StoredUnit) -> (&[AssetRef], UnitResult) {
    (&unit.outputs, unit.result)
}

/// Contexto con el que `translate` propone, obtenido de
/// [`crate::StageInput::translation_context`].
#[derive(Debug, Clone, Copy)]
pub struct TranslationContext(Settings);

/// Respuesta de la traducción para una región. `None` deja el campo como
/// está.
#[derive(Debug, Clone)]
pub struct TranslationReply {
    pub translation: Proposal<EditorialText>,
    pub speaker: Option<Proposal<CharacterId>>,
    pub register: Option<Proposal<Register>>,
}

/// Textos de una nota que propone la traducción.
#[derive(Debug, Clone)]
pub struct NoteReply {
    pub term: Proposal<EditorialText>,
    pub explanation: Proposal<EditorialText>,
}

impl TranslationContext {
    pub(crate) fn new(settings: Settings) -> Self {
        Self(settings)
    }

    /// Propone los campos de una respuesta y registra en la traducción la
    /// huella de sus entradas, en sustitución de la que traiga la propuesta.
    /// Se llama en [`crate::StageOutcome::apply`], dentro de `update_region`.
    ///
    /// La huella se calcula con el personaje y el registro que quedan en la
    /// región después de proponerlos: son de la misma respuesta y no la dejan
    /// obsoleta. Las decisiones del editor no cambian (§4.4).
    pub fn propose(&self, region: &mut TextRegion, reply: TranslationReply) {
        if let Some(speaker) = reply.speaker {
            let _ = region.speaker_mut().propose(speaker);
        }
        if let Some(register) = reply.register {
            let _ = region.register_mut().propose(register);
        }
        let inputs = translation_proposal_inputs(self.0, region);
        let _ = region
            .translation_mut()
            .propose(reply.translation.with_input_hash(inputs));
    }

    /// Propone el término y la explicación de una nota y registra en cada uno
    /// la huella de sus entradas, en sustitución de la que traiga la
    /// propuesta. Sirve igual para una nota nueva, antes de
    /// [`musubi_store::ChapterWriter::put_note`], que para una guardada.
    ///
    /// `origin` es la región cuyo texto explica la nota. Las decisiones del
    /// editor no cambian (§4.4).
    pub fn propose_note(&self, note: &mut CulturalNote, origin: &TextRegion, reply: NoteReply) {
        let inputs = |field| note_proposal_inputs(self.0, origin, field);
        let _ = note
            .term_mut()
            .propose(reply.term.with_input_hash(inputs(EditorialField::Term)));
        let _ = note.explanation_mut().propose(
            reply
                .explanation
                .with_input_hash(inputs(EditorialField::Explanation)),
        );
    }
}

/// Región con lo que leen sus campos.
#[derive(Clone, Copy)]
pub(crate) struct RegionSite<'a> {
    pub(crate) page: &'a Page,
    pub(crate) panels: &'a [&'a Panel],
    pub(crate) region: &'a TextRegion,
}

/// Nota con las regiones que leen sus campos.
#[derive(Clone, Copy)]
pub(crate) struct NoteSite<'a> {
    pub(crate) note: &'a CulturalNote,
    pub(crate) origin: Option<&'a TextRegion>,
    pub(crate) anchor: Option<&'a TextRegion>,
}

/// Huella vigente de las entradas de una **decisión del editor** sobre un
/// campo. La registran los comandos al fijarlo, despejarlo o confirmarlo.
///
/// Un adaptador no la necesita: de lo automático solo se comprueba la vigencia
/// de lo que escribe `translate`, que lleva otra huella
/// ([`TranslationContext`]).
///
/// Devuelve `None` si el campo no tiene entradas, no es de ese elemento o el
/// elemento no está activo en `content`.
pub fn decision_inputs(
    content: &ChapterContent,
    series: &SeriesSnapshot,
    element: ElementRef,
    field: EditorialField,
) -> Option<Fingerprint> {
    // El contexto de una propuesta no es una entrada de una decisión.
    let settings = Settings::new(&content.chapter, series, None);
    match element {
        ElementRef::Panel(id) => content.pages.iter().find_map(|page| {
            page.panels.iter().find(|panel| panel.id() == id)?;
            panel_inputs(&page.page, field)
        }),
        ElementRef::Region(id) => content.pages.iter().find_map(|page| {
            let region = page.regions.iter().find(|region| region.id() == id)?;
            let panels: Vec<&Panel> = page.panels.iter().collect();
            region_inputs(
                settings,
                RegionSite {
                    page: &page.page,
                    panels: &panels,
                    region,
                },
                field,
            )
        }),
        ElementRef::Note(id) => {
            let note = content.notes.iter().find(|note| note.id() == id)?;
            note_inputs(note_site(content, note), field)
        }
        ElementRef::Page(_) | ElementRef::Patch(_) => None,
    }
}

/// Campo cuyas entradas cambiaron desde que se fijó o se propuso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StaleField {
    pub element: ElementRef,
    pub field: EditorialField,
    /// Es una decisión del editor, que ninguna etapa reemplaza. Si no, es una
    /// traducción o un texto de nota que se conserva como referencia hasta
    /// relanzarlo o adoptarlo.
    pub human: bool,
}

/// Campos obsoletos de todas las regiones, viñetas y notas activas. Las
/// viñetas y las notas no guardan incidencias, así que solo se consultan aquí.
/// `units` son los estados guardados de la misma lectura.
pub fn stale_fields(
    content: &ChapterContent,
    series: &SeriesSnapshot,
    units: &[StoredUnit],
) -> Vec<StaleField> {
    let settings = Settings::from_units(&content.chapter, series, units);
    let mut stale = Vec::new();
    for page in &content.pages {
        let panels: Vec<&Panel> = page.panels.iter().collect();
        for panel in &page.panels {
            stale.extend(stale_panel_fields(&page.page, panel));
        }
        for region in &page.regions {
            stale.extend(stale_region_fields(
                settings,
                RegionSite {
                    page: &page.page,
                    panels: &panels,
                    region,
                },
            ));
        }
    }
    for note in &content.notes {
        stale.extend(stale_note_fields(settings, note_site(content, note)));
    }
    stale
}

pub(crate) fn find_region(content: &ChapterContent, id: RegionId) -> Option<&TextRegion> {
    content
        .pages
        .iter()
        .flat_map(|page| &page.regions)
        .find(|region| region.id() == id)
}

pub(crate) fn note_site<'a>(content: &'a ChapterContent, note: &'a CulturalNote) -> NoteSite<'a> {
    NoteSite {
        note,
        origin: find_region(content, note.origin_region_id()),
        anchor: find_region(content, note.anchor().value().region_id()),
    }
}

/// Estado de un campo que decide si puede quedar obsoleto.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FieldMark {
    pub(crate) field: EditorialField,
    /// Valor o descarte del editor que ninguna etapa puede cambiar.
    pub(crate) protected: bool,
    /// Valor que propuso una etapa.
    pub(crate) proposed: bool,
    empty: bool,
    input_hash: Option<Fingerprint>,
}

fn required<T>(field: EditorialField, tracked: &Tracked<T>) -> FieldMark {
    FieldMark {
        field,
        protected: tracked.is_protected(),
        proposed: tracked.is_pure_proposal(),
        empty: false,
        input_hash: tracked.input_hash(),
    }
}

fn optional<T>(field: EditorialField, value: &OptionalField<T>) -> FieldMark {
    let (empty, input_hash) = match value.state() {
        FieldState::Unset => (true, None),
        FieldState::Set(tracked) => (false, tracked.input_hash()),
        FieldState::ClearedByHuman { input_hash } => (true, input_hash),
    };
    FieldMark {
        field,
        protected: value.is_human_decision(),
        proposed: !empty && value.is_pure_proposal(),
        empty,
        input_hash,
    }
}

pub(crate) fn region_fields(region: &TextRegion) -> [FieldMark; 11] {
    [
        required(EditorialField::Geometry, region.geometry()),
        required(EditorialField::Kind, region.kind()),
        optional(EditorialField::Background, region.background()),
        optional(EditorialField::Panel, region.panel_id()),
        optional(EditorialField::TextMask, region.text_mask()),
        optional(EditorialField::BubbleMask, region.bubble_mask()),
        optional(EditorialField::SourceText, region.source_text()),
        optional(EditorialField::Translation, region.translation()),
        optional(EditorialField::Speaker, region.speaker()),
        optional(EditorialField::Register, region.register()),
        optional(EditorialField::SfxAnchor, region.sfx_anchor()),
    ]
}

pub(crate) fn panel_fields(panel: &Panel) -> [FieldMark; 1] {
    [required(EditorialField::Geometry, panel.geometry())]
}

pub(crate) fn note_fields(note: &CulturalNote) -> [FieldMark; 5] {
    [
        required(EditorialField::Term, note.term()),
        required(EditorialField::Explanation, note.explanation()),
        required(EditorialField::Anchor, note.anchor()),
        required(EditorialField::Disposition, note.disposition()),
        optional(EditorialField::Destination, note.destination_override()),
    ]
}

/// `Some(human)` si el campo está obsoleto. Un campo que admite propuestas
/// solo se marca si lo escribe `translate` y registró sus entradas.
fn staleness(mark: FieldMark, inputs: Option<Fingerprint>) -> Option<bool> {
    if inputs.is_none() || mark.input_hash == inputs {
        None
    } else if mark.protected {
        Some(true)
    } else {
        let translated = matches!(
            mark.field,
            EditorialField::Translation | EditorialField::Term | EditorialField::Explanation
        );
        (translated && !mark.empty && mark.input_hash.is_some()).then_some(false)
    }
}

fn stale_of(
    element: ElementRef,
    marks: &[FieldMark],
    inputs: impl Fn(&FieldMark) -> Option<Fingerprint>,
) -> Vec<StaleField> {
    marks
        .iter()
        // Sin una decisión ni una huella no hay nada que comparar.
        .filter(|mark| mark.protected || mark.input_hash.is_some())
        .filter_map(|mark| {
            Some(StaleField {
                element,
                field: mark.field,
                human: staleness(*mark, inputs(mark))?,
            })
        })
        .collect()
}

pub(crate) fn stale_region_fields(settings: Settings, site: RegionSite<'_>) -> Vec<StaleField> {
    stale_of(
        ElementRef::Region(site.region.id()),
        &region_fields(site.region),
        |mark| {
            if mark.field == EditorialField::Translation && mark.proposed {
                Some(translation_proposal_inputs(settings, site.region))
            } else {
                region_inputs(settings, site, mark.field)
            }
        },
    )
}

/// El editor decidió el tipo o una máscara de la región y después cambió lo que leen. Hasta
/// que lo revise no se limpia (§6.4).
pub(crate) fn has_stale_cleaning_decision(settings: Settings, site: RegionSite<'_>) -> bool {
    stale_region_fields(settings, site).iter().any(|stale| {
        let is_read = matches!(
            stale.field,
            EditorialField::Kind | EditorialField::TextMask | EditorialField::BubbleMask
        );
        stale.human && is_read
    })
}

pub(crate) fn stale_panel_fields(page: &Page, panel: &Panel) -> Vec<StaleField> {
    stale_of(
        ElementRef::Panel(panel.id()),
        &panel_fields(panel),
        |mark| panel_inputs(page, mark.field),
    )
}

pub(crate) fn stale_note_fields(settings: Settings, site: NoteSite<'_>) -> Vec<StaleField> {
    stale_of(
        ElementRef::Note(site.note.id()),
        &note_fields(site.note),
        |mark| match mark.field {
            EditorialField::Term | EditorialField::Explanation if mark.proposed => site
                .origin
                .map(|origin| note_proposal_inputs(settings, origin, mark.field)),
            field => note_inputs(site, field),
        },
    )
}

/// Nombre técnico de un campo, estable en huellas y comandos.
pub(crate) fn field_tag(field: EditorialField) -> &'static str {
    match field {
        EditorialField::Existence => "existence",
        EditorialField::Geometry => "geometry",
        EditorialField::Kind => "kind",
        EditorialField::Background => "background",
        EditorialField::Panel => "panel",
        EditorialField::TextMask => "text_mask",
        EditorialField::BubbleMask => "bubble_mask",
        EditorialField::SourceText => "source_text",
        EditorialField::Translation => "translation",
        EditorialField::Speaker => "speaker",
        EditorialField::Register => "register",
        EditorialField::SfxAnchor => "sfx_anchor",
        EditorialField::Review => "review",
        EditorialField::RegionSequence => "region_sequence",
        EditorialField::PanelSequence => "panel_sequence",
        EditorialField::NoteBand => "note_band",
        EditorialField::NoLettering => "no_lettering",
        EditorialField::Term => "term",
        EditorialField::Explanation => "explanation",
        EditorialField::Anchor => "anchor",
        EditorialField::Disposition => "disposition",
        EditorialField::Destination => "destination",
        EditorialField::Patch => "patch",
        EditorialField::RegionConflicts => "region_conflicts",
        EditorialField::PanelConflicts => "panel_conflicts",
    }
}

fn hasher(field: EditorialField) -> FingerprintHasher {
    let mut h = FingerprintHasher::new("musubi.pipeline.field_inputs");
    h.text(field_tag(field));
    h
}

/// Valor visible de un campo. Un descarte y un campo sin valor se ven igual.
pub(crate) fn hash_visible<T>(
    h: &mut FingerprintHasher,
    field: &OptionalField<T>,
    value: impl FnOnce(&mut FingerprintHasher, &T),
) {
    match field.value() {
        Some(visible) => {
            h.text("value");
            value(h, visible);
        }
        None => {
            h.text("empty");
        }
    }
}

pub(crate) fn region_inputs(
    settings: Settings,
    site: RegionSite<'_>,
    field: EditorialField,
) -> Option<Fingerprint> {
    let RegionSite {
        page,
        panels,
        region,
    } = site;
    let mut h = hasher(field);
    let geometry = region.geometry().value();
    match field {
        EditorialField::Geometry => hash_page_source(&mut h, page),
        EditorialField::Kind | EditorialField::Background | EditorialField::TextMask => {
            hash_page_source(&mut h, page);
            hash_geometry(&mut h, geometry);
        }
        EditorialField::BubbleMask => {
            hash_page_source(&mut h, page);
            hash_geometry(&mut h, geometry);
            hash_visible(&mut h, region.text_mask(), hash_mask_ref);
        }
        EditorialField::Panel => {
            hash_geometry(&mut h, geometry);
            let mut panels = panels.to_vec();
            panels.sort_by_key(|panel| panel.id());
            for panel in panels {
                h.text(&panel.id().to_string());
                hash_geometry(&mut h, panel.geometry().value());
            }
        }
        EditorialField::SourceText => {
            hash_page_source(&mut h, page);
            hash_geometry(&mut h, geometry);
            h.text(settings.source.tag());
        }
        EditorialField::Speaker | EditorialField::Register => {
            hash_visible(&mut h, region.source_text(), hash_text_value);
        }
        EditorialField::Translation => hash_translated(&mut h, settings, region),
        EditorialField::SfxAnchor => {
            hash_page_source(&mut h, page);
            hash_geometry(&mut h, geometry);
            hash_visible(&mut h, region.translation(), hash_text_value);
        }
        _ => return None,
    }
    Some(h.finish())
}

/// Lo que se traduce de una región.
fn hash_translated(h: &mut FingerprintHasher, settings: Settings, region: &TextRegion) {
    hash_visible(h, region.source_text(), hash_text_value);
    h.text(region.kind().value().wire_name());
    hash_visible(h, region.background(), |h, background| {
        h.text(background.wire_name());
    });
    hash_visible(h, region.speaker(), |h, speaker| {
        h.text(&speaker.to_string());
    });
    hash_visible(h, region.register(), |h, register| {
        h.text(register.wire_name());
    });
    h.text(settings.target.tag());
}

/// Entradas de una traducción automática: lo que se traduce y el contexto del
/// capítulo.
fn translation_proposal_inputs(settings: Settings, region: &TextRegion) -> Fingerprint {
    let mut h = FingerprintHasher::new("musubi.pipeline.translation_proposal");
    hash_translated(&mut h, settings, region);
    h.fingerprint(settings.context);
    h.finish()
}

pub(crate) fn panel_inputs(page: &Page, field: EditorialField) -> Option<Fingerprint> {
    (field == EditorialField::Geometry).then(|| {
        let mut h = hasher(field);
        hash_page_source(&mut h, page);
        h.finish()
    })
}

pub(crate) fn note_inputs(site: NoteSite<'_>, field: EditorialField) -> Option<Fingerprint> {
    let mut h = hasher(field);
    match field {
        EditorialField::Term | EditorialField::Explanation => {
            hash_visible(&mut h, site.origin?.source_text(), hash_text_value);
        }
        EditorialField::Anchor => {
            hash_visible(&mut h, site.anchor?.translation(), hash_text_value);
        }
        EditorialField::Disposition => hash_text_value(&mut h, site.note.term().value()),
        _ => return None,
    }
    Some(h.finish())
}

/// Entradas de un texto automático de una nota: el texto que explica y el
/// contexto del capítulo.
fn note_proposal_inputs(
    settings: Settings,
    origin: &TextRegion,
    field: EditorialField,
) -> Fingerprint {
    let mut h = FingerprintHasher::new("musubi.pipeline.note_proposal");
    h.text(field_tag(field));
    hash_visible(&mut h, origin.source_text(), hash_text_value);
    h.fingerprint(settings.context);
    h.finish()
}
