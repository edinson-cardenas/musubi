//! Generador de documentos PDF de prueba.

#![allow(dead_code, reason = "la prueba de memoria solo usa una parte")]

use std::path::PathBuf;

use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};

/// Biblioteca con la que se hacen las pruebas.
pub(crate) fn library() -> PathBuf {
    let path = match std::env::var_os("MUSUBI_PDFIUM") {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../models/downloads/pdfium.dll"),
    };
    assert!(
        path.is_file(),
        "falta PDFium: ejecuta `musubi init-models` o indica su ruta absoluta en MUSUBI_PDFIUM"
    );
    path
}

pub(crate) fn numbers(values: &[f64]) -> Object {
    let values = values.iter().map(|&value| Object::Real(value as f32));
    Object::Array(values.collect())
}

/// Imagen sin comprimir.
pub(crate) fn image(
    width: usize,
    height: usize,
    space: impl Into<Object>,
    bits: i64,
    data: Vec<u8>,
) -> Stream {
    let dictionary = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width as i64,
        "Height" => height as i64,
        "ColorSpace" => space.into(),
        "BitsPerComponent" => bits,
    };
    Stream::new(dictionary, data).with_compression(false)
}

pub(crate) fn jpeg_image(width: usize, height: usize, space: &str, file: Vec<u8>) -> Stream {
    let mut image = image(width, height, space, 8, file);
    image.dict.set("Filter", "DCTDecode");
    image
}

/// Página por añadir. `content` puede usar la imagen `I` y la fuente `F`.
pub(crate) struct Page {
    pub(crate) entries: Dictionary,
    pub(crate) resources: Dictionary,
    pub(crate) image: Option<Object>,
    pub(crate) content: String,
    pub(crate) annotations: Vec<Object>,
}

impl Page {
    pub(crate) fn new(width: f64, height: f64, content: impl Into<String>) -> Self {
        Self {
            entries: dictionary! { "MediaBox" => numbers(&[0.0, 0.0, width, height]) },
            resources: Dictionary::new(),
            image: None,
            content: content.into(),
            annotations: Vec::new(),
        }
    }

    /// Página que ocupa entera una imagen.
    pub(crate) fn covered(width: f64, height: f64, image: Stream) -> Self {
        Self::new(width, height, covering(width, height)).with_image(image)
    }

    pub(crate) fn with_image(mut self, image: impl Into<Object>) -> Self {
        self.image = Some(image.into());
        self
    }

    pub(crate) fn with(mut self, key: &str, value: impl Into<Object>) -> Self {
        self.entries.set(key, value);
        self
    }

    pub(crate) fn with_resource(mut self, kind: &str, resources: Dictionary) -> Self {
        self.resources.set(kind, resources);
        self
    }

    pub(crate) fn before(mut self, content: &str) -> Self {
        self.content = format!("{content} {}", self.content);
        self
    }

    pub(crate) fn after(mut self, content: &str) -> Self {
        self.content = format!("{} {content}", self.content);
        self
    }

    pub(crate) fn annotated(mut self, annotation: impl Into<Object>) -> Self {
        self.annotations.push(annotation.into());
        self
    }
}

/// Dibuja la imagen `I` en todo el rectángulo.
pub(crate) fn covering(width: f64, height: f64) -> String {
    format!("q {width} 0 0 {height} 0 0 cm /I Do Q")
}

pub(crate) struct Pdf {
    pub(crate) document: Document,
    /// Entradas de `Kids`, una por página.
    pub(crate) pages: Vec<Object>,
    pub(crate) catalog: Dictionary,
    pub(crate) root: ObjectId,
}

impl Pdf {
    pub(crate) fn new() -> Self {
        let mut document = Document::with_version("1.7");
        let root = document.new_object_id();
        Self {
            document,
            pages: Vec::new(),
            catalog: dictionary! { "Type" => "Catalog", "Pages" => root },
            root,
        }
    }

    pub(crate) fn of(pages: impl IntoIterator<Item = Page>) -> Self {
        let mut pdf = Self::new();
        for page in pages {
            pdf.push(page);
        }
        pdf
    }

    pub(crate) fn add(&mut self, object: impl Into<Object>) -> ObjectId {
        self.document.add_object(object)
    }

    pub(crate) fn push(&mut self, page: Page) -> ObjectId {
        let mut resources = page.resources;
        let font = self.add(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        resources.set("Font", dictionary! { "F" => font });
        if let Some(image) = page.image {
            let image = match image {
                Object::Reference(id) => id,
                image => self.add(image),
            };
            let mut objects = match resources.remove(b"XObject") {
                Some(Object::Dictionary(objects)) => objects,
                _ => Dictionary::new(),
            };
            objects.set("I", image);
            resources.set("XObject", objects);
        }
        let content = self.add(Stream::new(Dictionary::new(), page.content.into_bytes()));
        let mut entries = page.entries;
        entries.set("Type", "Page");
        entries.set("Parent", self.root);
        entries.set("Resources", resources);
        entries.set("Contents", content);
        if !page.annotations.is_empty() {
            entries.set("Annots", page.annotations);
        }
        let id = self.add(entries);
        self.pages.push(id.into());
        id
    }

    /// Documento terminado, sin guardar.
    pub(crate) fn finish(self) -> Document {
        let count = self.pages.len() as i64;
        self.finish_with_count(count)
    }

    pub(crate) fn finish_with_count(mut self, count: i64) -> Document {
        let pages = dictionary! { "Type" => "Pages", "Kids" => self.pages, "Count" => count };
        self.document.objects.insert(self.root, pages.into());
        let catalog = self.document.add_object(self.catalog);
        self.document.trailer.set("Root", catalog);
        self.document
    }

    pub(crate) fn bytes(self) -> Vec<u8> {
        save(self.finish())
    }
}

pub(crate) fn save(mut document: Document) -> Vec<u8> {
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}
