//! Referencias a recursos inmutables y máscaras (§4.2, §4.5).
//!
//! Las imágenes, las máscaras y las detecciones viven en disco bajo
//! `pages/<PageId>/assets/` y se identifican por su huella. El dominio solo
//! guarda la referencia: página propietaria, rol y huella. Nunca contiene los
//! bytes del recurso.

use crate::fingerprint::Fingerprint;
use crate::geometry::{PixelRect, PixelSize};
use crate::id::PageId;
use crate::tracked::Tracked;

/// Uso de un recurso dentro de su página.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssetRole {
    /// Imagen de origen normalizada; inmutable.
    SourceImage,
    /// Arte limpio, derivado regenerable.
    CleanArt,
    /// Máscara de texto por píxel de una región.
    TextMask,
    /// Máscara del área útil de un globo.
    BubbleMask,
    /// Máscara de un parche de limpieza.
    PatchMask,
    /// Píxeles pintados por un parche `Paint`.
    PatchPaint,
    /// Todas las cajas que devolvió el detector en la página, con su clase y su
    /// confianza. Es un derivado regenerable: ni máscara ni base de arte.
    Detections,
}

impl AssetRole {
    /// Los roles de máscara se guardan como PNG de 1 bit.
    pub const fn is_mask(self) -> bool {
        matches!(self, Self::TextMask | Self::BubbleMask | Self::PatchMask)
    }

    /// Roles que pueden servir de base de arte de una escena.
    pub const fn is_art_base(self) -> bool {
        matches!(self, Self::SourceImage | Self::CleanArt)
    }
}

/// Referencia a un recurso inmutable de una página.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetRef {
    pub page_id: PageId,
    pub role: AssetRole,
    pub fingerprint: Fingerprint,
}

/// Cobertura de una máscara respecto de la imagen de trabajo de su página.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaskExtent {
    /// La máscara tiene el tamaño de la página.
    FullPage,
    /// Recorte con origen y tamaño en píxeles de trabajo.
    Crop(PixelRect),
}

impl MaskExtent {
    /// Tamaño en píxeles de la máscara para una página dada.
    pub fn pixel_size(self, page: PixelSize) -> PixelSize {
        match self {
            Self::FullPage => page,
            Self::Crop(rect) => rect.size(),
        }
    }

    pub fn fits_within(self, page: PixelSize) -> bool {
        match self {
            Self::FullPage => true,
            Self::Crop(rect) => rect.fits_within(page),
        }
    }
}

/// Aptitud calculada de una máscara (§6.4 «Segmentación de globos»).
///
/// La confirmación del editor no cambia este valor: se registra como
/// procedencia `Human` del campo que guarda la máscara. Ver
/// [`Tracked::allows_cleaning`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaskQuality {
    /// Apta para la limpieza según el cálculo automático.
    Usable,
    /// Por sí sola solo orienta la vista previa; habilita la limpieza si el
    /// editor la confirma.
    Provisional,
}

/// Referencia a una máscara de 1 bit, su cobertura y su aptitud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaskRef {
    pub asset: AssetRef,
    pub extent: MaskExtent,
    pub quality: MaskQuality,
}

impl MaskRef {
    pub const fn page_id(&self) -> PageId {
        self.asset.page_id
    }

    /// La calidad calculada es apta. No tiene en cuenta la confirmación del
    /// editor; para decidir la limpieza se usa
    /// [`Tracked::allows_cleaning`].
    pub const fn is_usable(&self) -> bool {
        matches!(self.quality, MaskQuality::Usable)
    }
}

impl Tracked<MaskRef> {
    /// Una máscara habilita la limpieza si es apta o si el editor la
    /// confirmó (§6.4 «máscara apta o confirmada por el editor»). Confirmada
    /// significa procedencia `Human` protegida: un valor humano liberado con
    /// «reactivar propuestas» ya no cuenta como confirmación.
    pub fn allows_cleaning(&self) -> bool {
        self.value().is_usable() || self.is_protected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::SequentialIdGenerator;
    use crate::tracked::{AutomaticProvenance, Proposal};

    fn mask(quality: MaskQuality) -> MaskRef {
        MaskRef {
            asset: AssetRef {
                page_id: PageId::generate(&mut SequentialIdGenerator::new(0)),
                role: AssetRole::BubbleMask,
                fingerprint: Fingerprint::from_bytes([1; 32]),
            },
            extent: MaskExtent::FullPage,
            quality,
        }
    }

    #[test]
    fn detections_are_neither_a_mask_nor_an_art_base() {
        assert!(!AssetRole::Detections.is_mask());
        assert!(!AssetRole::Detections.is_art_base());
    }

    #[test]
    fn a_usable_mask_allows_cleaning_without_confirmation() {
        let automatic = Tracked::from_proposal(Proposal::new(
            mask(MaskQuality::Usable),
            AutomaticProvenance::Model,
        ));
        assert!(automatic.allows_cleaning());
    }

    #[test]
    fn a_provisional_mask_allows_cleaning_only_once_confirmed() {
        let mut field = Tracked::from_proposal(Proposal::new(
            mask(MaskQuality::Provisional),
            AutomaticProvenance::Model,
        ));
        assert!(!field.allows_cleaning());

        field.confirm_by_human(None);
        assert!(field.allows_cleaning());

        let _ = field.reenable_proposals();
        assert!(!field.allows_cleaning());

        let edited = Tracked::human(mask(MaskQuality::Provisional), None);
        assert!(edited.allows_cleaning());
    }
}
