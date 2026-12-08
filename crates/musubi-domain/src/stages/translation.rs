//! Contrato del proveedor de traducción: pasada A (biblia) y pasada B (lotes)
//! (§5, §6.5, Apéndice A).
//!
//! Los tipos reflejan los campos del Apéndice A. La validación de esquema y
//! de referencias semánticas de cada respuesta corresponde al adaptador
//! (§6.5 paso 1) antes de devolverla.
//!
//! **Consentimiento.** Cada petición lleva la [`RemoteAuthorization`] vigente
//! que le pasa el pipeline. El pipeline la comprueba antes de despachar la
//! unidad, y el adaptador la vuelve a comprobar con
//! [`BibleRequest::authorize`] o [`TranslationBatchRequest::authorize`]
//! contra su [`ProviderTarget`] antes de **cada** intento: el primero, cada
//! reintento y cada lote subdividido por `finish_reason = "length"`. Sin
//! autorización el adaptador devuelve [`TranslationError::ConsentRequired`]
//! sin enviar nada, y la unidad queda `Pending` (§5, §6.5): la falta de
//! consentimiento no es un fallo de la unidad.
//!
//! La autorización viaja **fija** en la petición: es la que el pipeline leyó
//! al construirla. Por eso una revocación surte efecto en la siguiente
//! petición o unidad, no en los reintentos de una petición ya despachada. La
//! prueba de una revocación entre intentos con un solo envío queda para el
//! adaptador real (S5.1), porque necesita una fuente de autorización viva.
//!
//! **Privacidad.** El texto editorial viaja como [`EditorialText`], cuyo
//! `Debug` solo muestra la longitud, y las imágenes como [`OwnedImage`], cuyo
//! `Debug` solo muestra tamaño y formato. Los errores nunca incluyen guion,
//! traducciones, cuerpos de petición o respuesta, cabeceras ni credenciales.

use std::fmt;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::sync::Arc;

use super::AdapterFailure;
use crate::id::{ChapterId, CharacterId, RegionId};
use crate::image::OwnedImage;
use crate::issue::LlmFlag;
use crate::language::TargetLanguage;
use crate::region::{BackgroundTreatment, RegionKind, Register};
use crate::style::StyleGuide;
use crate::text::EditorialText;
use crate::tracked::Confidence;

/// Destino efectivo de un proveedor (§6.5).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProviderTarget {
    /// Proveedor en el propio equipo; no envía datos fuera (posterior al MVP).
    Local,
    /// Proveedor remoto identificado por nombre y URL base de la
    /// configuración.
    Remote(RemoteEndpoint),
}

impl ProviderTarget {
    /// Destino remoto validado. Ver [`RemoteEndpoint::new`].
    pub fn remote(
        provider: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<Self, InvalidEndpoint> {
        RemoteEndpoint::new(provider, base_url).map(Self::Remote)
    }
}

impl fmt::Display for ProviderTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("proveedor local"),
            Self::Remote(endpoint) => endpoint.fmt(f),
        }
    }
}

/// Nombre y URL base de un proveedor remoto. La URL no contiene credenciales
/// (`usuario:clave@`), consulta (`?`) ni fragmento (`#`). Sus campos pueden
/// contener datos privados, por lo que `Debug` y `Display` los omiten. La
/// interfaz puede acceder a ellos mediante sus getters. La igualdad compara
/// ambos textos tal cual, sin normalizar la URL.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RemoteEndpoint {
    provider: String,
    base_url: String,
}

/// URL base o nombre de proveedor rechazados.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum InvalidEndpoint {
    #[error("el nombre del proveedor está vacío o contiene caracteres de control")]
    InvalidProvider,
    #[error("la URL base debe empezar por http:// o https:// y tener servidor")]
    InvalidUrl,
    #[error("la URL base no puede incluir usuario ni clave")]
    UserInfo,
    #[error("la URL base no puede incluir consulta")]
    Query,
    #[error("la URL base no puede incluir fragmento")]
    Fragment,
}

impl RemoteEndpoint {
    pub fn new(
        provider: impl Into<String>,
        base_url: impl Into<String>,
    ) -> Result<Self, InvalidEndpoint> {
        let provider = provider.into();
        let base_url = base_url.into();
        if provider.trim().is_empty() || provider.chars().any(char::is_control) {
            return Err(InvalidEndpoint::InvalidProvider);
        }
        if base_url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(InvalidEndpoint::InvalidUrl);
        }
        let rest = base_url
            .strip_prefix("https://")
            .or_else(|| base_url.strip_prefix("http://"))
            .ok_or(InvalidEndpoint::InvalidUrl)?;
        if rest.contains('#') {
            return Err(InvalidEndpoint::Fragment);
        }
        if rest.contains('?') {
            return Err(InvalidEndpoint::Query);
        }
        let authority = rest.split('/').next().unwrap_or_default();
        if authority.contains('@') {
            return Err(InvalidEndpoint::UserInfo);
        }
        if authority.is_empty() {
            return Err(InvalidEndpoint::InvalidUrl);
        }
        Ok(Self { provider, base_url })
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }
}

impl fmt::Display for RemoteEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("proveedor remoto")
    }
}

impl fmt::Debug for RemoteEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RemoteEndpoint(..)")
    }
}

/// Modalidad de envío remoto que requiere consentimiento (§6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteModality {
    Text,
    Images,
}

impl fmt::Display for RemoteModality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Text => "texto",
            Self::Images => "imágenes",
        })
    }
}

/// Modalidades autorizadas. Las imágenes requieren una autorización
/// independiente de la de texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modalities {
    pub text: bool,
    pub images: bool,
}

impl Modalities {
    pub const fn allows(self, modality: RemoteModality) -> bool {
        match modality {
            RemoteModality::Text => self.text,
            RemoteModality::Images => self.images,
        }
    }
}

/// Consentimiento de envío remoto: proyecto (capítulo), destino efectivo y
/// modalidades autorizadas.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemoteAuthorization {
    pub chapter_id: ChapterId,
    pub target: ProviderTarget,
    pub modalities: Modalities,
}

/// Motivo por el que se deniega un envío.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConsentDenial {
    /// La petición no lleva autorización.
    Missing,
    /// La autorización pertenece a otro proyecto.
    OtherChapter,
    /// La autorización es para otro destino.
    OtherTarget,
    /// La modalidad no está autorizada.
    ModalityNotGranted,
}

impl fmt::Display for ConsentDenial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "no hay autorización",
            Self::OtherChapter => "la autorización es de otro proyecto",
            Self::OtherTarget => "la autorización es para otro destino",
            Self::ModalityNotGranted => "la modalidad no está autorizada",
        })
    }
}

/// Comprueba el consentimiento para enviar `modality` desde `chapter_id` al
/// destino `target`. Un destino local no requiere consentimiento.
pub fn check_consent(
    authorization: Option<&RemoteAuthorization>,
    chapter_id: ChapterId,
    target: &ProviderTarget,
    modality: RemoteModality,
) -> Result<(), TranslationError> {
    if *target == ProviderTarget::Local {
        return Ok(());
    }
    let denial = match authorization {
        None => Some(ConsentDenial::Missing),
        Some(granted) if granted.chapter_id != chapter_id => Some(ConsentDenial::OtherChapter),
        Some(granted) if granted.target != *target => Some(ConsentDenial::OtherTarget),
        Some(granted) if !granted.modalities.allows(modality) => {
            Some(ConsentDenial::ModalityNotGranted)
        }
        Some(_) => None,
    };
    match denial {
        None => Ok(()),
        Some(denial) => Err(TranslationError::ConsentRequired {
            target: target.clone(),
            modality,
            denial,
        }),
    }
}

/// Página adjunta como imagen en modo visual (§6.5, D2).
#[derive(Debug, Clone, PartialEq)]
pub struct PageImageAttachment {
    pub page: NonZeroU32,
    pub image: Arc<OwnedImage>,
}

/// Entrada del glosario aplicado de la serie. El Apéndice A no detalla su
/// forma; se modela el par mínimo término de origen y destino (S5.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GlossaryEntry {
    pub source: EditorialText,
    pub target: EditorialText,
}

/// Género en la biblia (Apéndice A.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Gender {
    /// `f`
    Female,
    /// `m`
    Male,
    /// `otro`
    Other,
    /// `desconocido`
    Unknown,
}

impl Gender {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Female => "f",
            Self::Male => "m",
            Self::Other => "otro",
            Self::Unknown => "desconocido",
        }
    }

    pub fn from_wire_name(name: &str) -> Option<Self> {
        [Self::Female, Self::Male, Self::Other, Self::Unknown]
            .into_iter()
            .find(|gender| gender.wire_name() == name)
    }
}

/// Personaje ya conocido por la serie o el capítulo.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KnownCharacter {
    pub id: CharacterId,
    pub name: EditorialText,
    pub gender: Gender,
}

/// Región del guion ordenado de la pasada A.
#[derive(Debug, Clone, PartialEq)]
pub struct BibleRegion {
    pub id: RegionId,
    pub page: NonZeroU32,
    pub panel: Option<u32>,
    pub order: u32,
    pub kind: RegionKind,
    pub kind_confidence: Option<Confidence>,
    pub background: Option<BackgroundTreatment>,
    pub text: EditorialText,
    pub ocr_confidence: Option<Confidence>,
}

/// Petición de la pasada A (Apéndice A.1).
#[derive(Debug, Clone, PartialEq)]
pub struct BibleRequest {
    pub chapter_id: ChapterId,
    pub authorization: Option<RemoteAuthorization>,
    pub target: TargetLanguage,
    pub glossary: Vec<GlossaryEntry>,
    pub known_characters: Vec<KnownCharacter>,
    /// Subconjunto sin duplicados de `regions`.
    pub kind_candidate_ids: Vec<RegionId>,
    pub regions: Vec<BibleRegion>,
    /// Páginas adjuntas en modo visual; vacío si no se envían imágenes.
    pub images: Vec<PageImageAttachment>,
}

impl BibleRequest {
    /// Comprueba texto y, si hay adjuntos, imágenes. El adaptador la llama
    /// antes de cada intento.
    pub fn authorize(&self, target: &ProviderTarget) -> Result<(), TranslationError> {
        authorize(
            self.authorization.as_ref(),
            self.chapter_id,
            target,
            !self.images.is_empty(),
        )
    }
}

/// Alias de personaje dentro de una respuesta (`ref`, `from`, `to`). Lo
/// elige el modelo y puede contener un nombre, así que su `Debug` solo
/// muestra la longitud.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CharacterAlias(String);

impl CharacterAlias {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CharacterAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CharacterAlias({} bytes)", self.0.len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BibleCharacter {
    /// Alias único dentro de la respuesta (`ref`).
    pub reference: CharacterAlias,
    /// ID de `known_characters`, o `None` para un personaje nuevo al que el
    /// proyecto asigna ID al confirmar la biblia.
    pub character_id: Option<CharacterId>,
    pub name: EditorialText,
    pub gender: Gender,
    pub speech: EditorialText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CharacterRelation {
    pub from: CharacterAlias,
    pub to: CharacterAlias,
    pub relation: EditorialText,
    pub register: Option<Register>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BibleTerm {
    pub source: EditorialText,
    pub target: EditorialText,
    pub note_candidate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KindSuggestion {
    pub id: RegionId,
    pub kind: RegionKind,
    pub confidence: Confidence,
}

/// Biblia del capítulo (respuesta de la pasada A).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChapterBible {
    pub characters: Vec<BibleCharacter>,
    pub relations: Vec<CharacterRelation>,
    pub terms: Vec<BibleTerm>,
    pub kind_suggestions: Vec<KindSuggestion>,
}

/// Línea del guion ordenado del prefijo de la pasada B.
#[derive(Debug, Clone, PartialEq)]
pub struct ScriptLine {
    pub id: RegionId,
    pub page: NonZeroU32,
    pub panel: Option<u32>,
    pub order: u32,
    pub kind: RegionKind,
    /// `None` marca una lectura de SFX pendiente de confirmación, sin usar
    /// su texto provisional (§6.5).
    pub text: Option<EditorialText>,
}

/// Prefijo común de todas las peticiones de una ejecución de la pasada B.
#[derive(Debug, Clone, PartialEq)]
pub struct TranslationPrefix {
    pub script: Vec<ScriptLine>,
    pub bible: ChapterBible,
    pub style: StyleGuide,
    pub glossary: Vec<GlossaryEntry>,
}

/// Región de la parte variable de un lote (Apéndice A.2).
#[derive(Debug, Clone, PartialEq)]
pub struct BatchRegion {
    pub id: RegionId,
    pub page: NonZeroU32,
    pub panel: Option<u32>,
    pub order: u32,
    pub kind: RegionKind,
    pub background: Option<BackgroundTreatment>,
    pub text: EditorialText,
    pub ocr_confidence: Option<Confidence>,
    /// Presupuesto orientativo de `budget`; `None` si no aplica.
    pub max_chars: Option<NonZeroU32>,
}

/// Petición de un lote de la pasada B.
#[derive(Debug, Clone, PartialEq)]
pub struct TranslationBatchRequest {
    pub chapter_id: ChapterId,
    pub authorization: Option<RemoteAuthorization>,
    pub target: TargetLanguage,
    pub prefix: Arc<TranslationPrefix>,
    pub batch_pages: Vec<NonZeroU32>,
    pub regions: Vec<BatchRegion>,
    /// Páginas adjuntas en modo visual; vacío si no se envían imágenes.
    pub images: Vec<PageImageAttachment>,
}

impl TranslationBatchRequest {
    /// Comprueba texto y, si hay adjuntos, imágenes. El adaptador la llama
    /// antes de cada intento, reintento y lote subdividido.
    pub fn authorize(&self, target: &ProviderTarget) -> Result<(), TranslationError> {
        authorize(
            self.authorization.as_ref(),
            self.chapter_id,
            target,
            !self.images.is_empty(),
        )
    }
}

fn authorize(
    authorization: Option<&RemoteAuthorization>,
    chapter_id: ChapterId,
    target: &ProviderTarget,
    with_images: bool,
) -> Result<(), TranslationError> {
    check_consent(authorization, chapter_id, target, RemoteModality::Text)?;
    if with_images {
        check_consent(authorization, chapter_id, target, RemoteModality::Images)?;
    }
    Ok(())
}

/// Nota propuesta para una región (Apéndice A.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FootnoteProposal {
    pub term: EditorialText,
    /// Posición, desde 1, entre las coincidencias literales del término en la
    /// traducción. `None` para `BackgroundText` tratado como nota.
    pub occurrence: Option<NonZeroU32>,
    pub explanation: EditorialText,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegionTranslation {
    pub id: RegionId,
    pub text: EditorialText,
    pub speaker: Option<CharacterId>,
    pub register: Option<Register>,
    pub footnote: Option<FootnoteProposal>,
    pub flags: Vec<LlmFlag>,
}

/// Respuesta de un lote (Apéndice A.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TranslationBatch {
    pub translations: Vec<RegionTranslation>,
    /// Pendientes de aplicación editorial.
    pub glossary_suggestions: Vec<GlossaryEntry>,
}

/// Coste estimado en dólares; finito y no negativo.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct CostUsd(f64);

/// El coste no es un número finito no negativo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("el coste debe ser un número finito no negativo")]
pub struct InvalidCost;

impl CostUsd {
    pub fn new(value: f64) -> Result<Self, InvalidCost> {
        if value.is_finite() && value >= 0.0 {
            Ok(Self(value))
        } else {
            Err(InvalidCost)
        }
    }

    pub const fn value(self) -> f64 {
        self.0
    }
}

/// Métricas operativas de una llamada lógica (§6.5). Nunca incluye guion,
/// traducciones, imágenes, cuerpos ni secretos.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderCall {
    pub model: String,
    pub reported_model_version: Option<String>,
    pub prompt_version: String,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    /// Peticiones enviadas, incluidos los reintentos.
    pub requests: u32,
    /// Reintentos incluidos en `requests`.
    pub retries: u32,
    /// Se adjuntaron imágenes (modo visual).
    pub visual: bool,
    pub estimated_cost: Option<CostUsd>,
}

/// Resultado validado junto con sus métricas.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderResponse<T> {
    pub output: T,
    pub call: ProviderCall,
}

/// Regla incumplida por una respuesta (Apéndice A y §6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViolationCode {
    /// Respuesta vacía.
    EmptyResponse,
    /// No es JSON válido.
    InvalidJson,
    /// No cumple el esquema versionado.
    SchemaMismatch,
    /// `ref` repetido entre los personajes.
    DuplicateCharacterRef,
    /// Una relación usa un alias no declarado en `characters`.
    UnknownCharacterRef,
    /// `character_id` ausente de `known_characters`.
    UnknownCharacterId,
    /// `character_id` usado más de una vez.
    RepeatedCharacterId,
    /// Sugerencia de tipo para un ID fuera de `kind_candidate_ids`.
    NotAKindCandidate,
    /// Más de una sugerencia para el mismo ID.
    DuplicateKindSuggestion,
    /// Sugerencia de tipo `Ignore`.
    IgnoreKindSuggested,
    /// Confianza fuera de `[0, 1]`.
    ConfidenceOutOfRange,
    /// Falta la traducción de un ID enviado.
    MissingTranslation,
    /// Un ID aparece más de una vez.
    DuplicateTranslation,
    /// Traducción de un ID que no estaba en el lote.
    UnexpectedTranslation,
    /// `occurrence` no corresponde a una coincidencia literal del término.
    OccurrenceNotFound,
    /// Nota de rótulo sin `occurrence`.
    OccurrenceRequired,
    /// Nota de `BackgroundText` con `occurrence`.
    OccurrenceNotAllowed,
    /// La explicación no empieza por `N. del T.:`.
    NotePrefixMissing,
    /// La explicación supera el límite de la guía.
    NoteTooLong,
}

/// Segmento de una ruta de campo. Las claves son nombres del esquema, nunca
/// valores de la respuesta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathSegment {
    Key(&'static str),
    Index(u32),
}

/// Ruta estructurada al campo infractor, por ejemplo
/// `translations[3].footnote.occurrence`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct FieldPath(Vec<PathSegment>);

impl FieldPath {
    pub fn root() -> Self {
        Self::default()
    }

    pub fn key(mut self, key: &'static str) -> Self {
        self.0.push(PathSegment::Key(key));
        self
    }

    pub fn index(mut self, index: u32) -> Self {
        self.0.push(PathSegment::Index(index));
        self
    }

    pub fn segments(&self) -> &[PathSegment] {
        &self.0
    }
}

impl fmt::Display for FieldPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (position, segment) in self.0.iter().enumerate() {
            match segment {
                PathSegment::Key(key) if position == 0 => f.write_str(key)?,
                PathSegment::Key(key) => write!(f, ".{key}")?,
                PathSegment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// Infracción de una respuesta: código y ruta del campo. Nunca lleva valores
/// de la respuesta, por lo que puede registrarse y enviarse al modelo como
/// retroalimentación (§6.5 paso 2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResponseViolation {
    pub code: ViolationCode,
    pub field: FieldPath,
}

/// Error de un proveedor de traducción.
///
/// `source` usa códigos cerrados para evitar que los errores externos filtren
/// cuerpos de petición o respuesta, cabeceras, credenciales o contenido editorial.
#[derive(Debug, thiserror::Error)]
pub enum TranslationError {
    /// No se envió nada. La unidad queda `Pending`.
    #[error("falta autorización para enviar {modality} a {target}: {denial}")]
    ConsentRequired {
        target: ProviderTarget,
        modality: RemoteModality,
        denial: ConsentDenial,
    },
    #[error("la respuesta se truncó por longitud")]
    Truncated,
    #[error("la respuesta no cumple el contrato ({} infracciones)", violations.len())]
    InvalidResponse { violations: Vec<ResponseViolation> },
    /// La petición no llegó a enviarse; repetirla no genera otro cargo.
    #[error("el proveedor no está disponible; la petición no se envió")]
    Unavailable {
        retryable: bool,
        #[source]
        source: AdapterFailure,
    },
    /// La petición se envió y no hay resultado registrado: intento incierto
    /// (§5). Repetirla puede generar otro cargo.
    #[error("la petición se envió sin resultado registrado")]
    Uncertain(#[source] AdapterFailure),
}

/// Proveedor de traducción. Es asíncrono porque las pasadas son peticiones
/// remotas; el pipeline lo invoca desde su runtime.
///
/// Para despacho dinámico se usa [`DynTranslationProvider`], que todo
/// `TranslationProvider` implementa.
///
/// Pendiente para S5.1: el dominio no puede impedir que un adaptador remoto
/// declare [`ProviderTarget::Local`] y así omita el consentimiento. El
/// adaptador real debe derivar su destino de la configuración con la que
/// envía, y sus pruebas deben comprobarlo.
pub trait TranslationProvider: Send + Sync {
    /// Destino efectivo, contra el que se comprueba la autorización. Debe ser
    /// el destino al que el adaptador envía de verdad.
    fn target(&self) -> &ProviderTarget;

    fn chapter_bible(
        &self,
        request: &BibleRequest,
    ) -> impl Future<Output = Result<ProviderResponse<ChapterBible>, TranslationError>> + Send;

    fn translate_batch(
        &self,
        request: &TranslationBatchRequest,
    ) -> impl Future<Output = Result<ProviderResponse<TranslationBatch>, TranslationError>> + Send;
}

/// Futuro en caja para el despacho dinámico.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Versión compatible con `dyn` de [`TranslationProvider`], para que el
/// pipeline elija el proveedor por configuración (`Box<dyn
/// DynTranslationProvider>`). Tiene una implementación general para todo
/// `TranslationProvider`; los adaptadores solo implementan este último.
pub trait DynTranslationProvider: Send + Sync {
    fn provider_target(&self) -> &ProviderTarget;

    fn chapter_bible_boxed<'a>(
        &'a self,
        request: &'a BibleRequest,
    ) -> BoxFuture<'a, Result<ProviderResponse<ChapterBible>, TranslationError>>;

    fn translate_batch_boxed<'a>(
        &'a self,
        request: &'a TranslationBatchRequest,
    ) -> BoxFuture<'a, Result<ProviderResponse<TranslationBatch>, TranslationError>>;
}

impl<P: TranslationProvider> DynTranslationProvider for P {
    fn provider_target(&self) -> &ProviderTarget {
        self.target()
    }

    fn chapter_bible_boxed<'a>(
        &'a self,
        request: &'a BibleRequest,
    ) -> BoxFuture<'a, Result<ProviderResponse<ChapterBible>, TranslationError>> {
        Box::pin(self.chapter_bible(request))
    }

    fn translate_batch_boxed<'a>(
        &'a self,
        request: &'a TranslationBatchRequest,
    ) -> BoxFuture<'a, Result<ProviderResponse<TranslationBatch>, TranslationError>> {
        Box::pin(self.translate_batch(request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gender_wire_names_round_trip() {
        for gender in [Gender::Female, Gender::Male, Gender::Other, Gender::Unknown] {
            assert_eq!(Gender::from_wire_name(gender.wire_name()), Some(gender));
        }
        assert_eq!(Gender::from_wire_name("x"), None);
    }

    #[test]
    fn field_paths_render_without_values() {
        let path = FieldPath::root()
            .key("translations")
            .index(3)
            .key("footnote")
            .key("occurrence");
        assert_eq!(path.to_string(), "translations[3].footnote.occurrence");
    }

    #[test]
    fn remote_endpoints_reject_credentials_queries_and_fragments() {
        let ok = RemoteEndpoint::new("deepseek", "https://api.deepseek.com/v1").unwrap();
        assert_eq!(ok.to_string(), "proveedor remoto");
        assert_eq!(ok.provider(), "deepseek");
        assert_eq!(ok.base_url(), "https://api.deepseek.com/v1");
        assert!(ProviderTarget::remote("local-llm", "http://127.0.0.1:8080").is_ok());
        let cases = [
            (
                "https://user:secret@api.example.com",
                InvalidEndpoint::UserInfo,
            ),
            (
                "https://token@api.example.com/v1",
                InvalidEndpoint::UserInfo,
            ),
            (
                "https://api.example.com/v1?key=secret",
                InvalidEndpoint::Query,
            ),
            (
                "https://api.example.com/v1#key=secret",
                InvalidEndpoint::Fragment,
            ),
            ("api.example.com", InvalidEndpoint::InvalidUrl),
            ("https://", InvalidEndpoint::InvalidUrl),
            ("https://api.example.com/ v1", InvalidEndpoint::InvalidUrl),
        ];
        for (url, expected) in cases {
            assert_eq!(RemoteEndpoint::new("p", url), Err(expected), "{url}");
        }
        assert_eq!(
            RemoteEndpoint::new(" ", "https://api.example.com"),
            Err(InvalidEndpoint::InvalidProvider)
        );
        // Una `@` en la ruta no es información de usuario.
        assert!(RemoteEndpoint::new("p", "https://api.example.com/@v1").is_ok());
    }

    #[test]
    fn character_aliases_hide_their_text_in_debug() {
        let alias = CharacterAlias::new("Haruka");
        assert_eq!(format!("{alias:?}"), "CharacterAlias(6 bytes)");
        assert_eq!(alias.as_str(), "Haruka");
    }

    #[test]
    fn cost_must_be_finite_and_non_negative() {
        assert!(CostUsd::new(0.0).is_ok());
        assert_eq!(CostUsd::new(-0.01), Err(InvalidCost));
        assert_eq!(CostUsd::new(f64::NAN), Err(InvalidCost));
    }
}
