use super::is_redirected;
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use std::collections::HashSet;
use std::env::consts::{ARCH, OS};
use std::fs;
use std::path::Path;
use ureq::http::Uri;

/// Plataformas que puede nombrar una biblioteca. Una lista cerrada evita que
/// una errata se confunda con la biblioteca de otro sistema y se omita.
const PLATFORMS: [&str; 6] = [
    "windows-x86_64",
    "windows-aarch64",
    "linux-x86_64",
    "linux-aarch64",
    "macos-x86_64",
    "macos-aarch64",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    #[serde(rename = "model")]
    pub(super) models: Vec<Artifact>,
    #[serde(rename = "library", default)]
    pub(super) libraries: Vec<Library>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Artifact {
    pub(super) id: String,
    role: String,
    pub(super) url: String,
    pub(super) sha256: String,
    version: String,
    pub(super) license: String,
    license_url: String,
    pub(super) optional: bool,
}

/// Biblioteca nativa que se extrae de un archivo comprimido. En `downloads`, el
/// archivo comprimido se llama `id` y la biblioteca, `file`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Library {
    pub(super) id: String,
    pub(super) platform: String,
    pub(super) url: String,
    pub(super) sha256: String,
    pub(super) entry: String,
    pub(super) entry_sha256: String,
    pub(super) file: String,
    version: String,
    pub(super) license: String,
    license_url: String,
}

impl Library {
    pub(super) fn is_for_this_platform(&self) -> bool {
        self.platform == format!("{OS}-{ARCH}")
    }
}

pub(super) fn load(path: &Path) -> Result<Manifest> {
    let metadata = fs::symlink_metadata(path).context("No se pudo abrir models/manifest.toml")?;
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        "models/manifest.toml debe ser un archivo regular local"
    );
    let raw = fs::read_to_string(path).context("No se pudo leer models/manifest.toml")?;
    parse(&raw)
}

fn parse(raw: &str) -> Result<Manifest> {
    let manifest: Manifest = toml::from_str(raw).map_err(|error| {
        let line = error
            .span()
            .and_then(|span| raw.as_bytes().get(..span.start))
            .map(|prefix| prefix.iter().filter(|&&byte| byte == b'\n').count() + 1);
        match line {
            Some(line) => anyhow!("Manifiesto TOML inválido cerca de la línea {line} (Apéndice B)"),
            None => anyhow!("Manifiesto TOML inválido (Apéndice B)"),
        }
    })?;
    let ids = manifest
        .models
        .iter()
        .map(|model| &model.id)
        .chain(manifest.libraries.iter().map(|library| &library.id));
    let mut seen = HashSet::new();
    for (index, id) in ids.enumerate() {
        ensure!(safe_id(id), "ID no válido en la entrada {}", index + 1);
        ensure!(seen.insert(id.as_str()), "ID duplicado: {id}");
    }
    for model in &manifest.models {
        check_text(&model.id, "role", &model.role)?;
        check_text(&model.id, "version", &model.version)?;
        check_text(&model.id, "license", &model.license)?;
        check_sha256(&model.id, "sha256", &model.sha256)?;
        check_url(&model.id, "url", &model.url)?;
        check_url(&model.id, "license_url", &model.license_url)?;
    }
    let mut files = HashSet::new();
    for library in &manifest.libraries {
        let id = &library.id;
        ensure!(
            PLATFORMS.contains(&library.platform.as_str()),
            "{id}: platform no es una plataforma conocida"
        );
        check_text(id, "version", &library.version)?;
        check_text(id, "license", &library.license)?;
        check_sha256(id, "sha256", &library.sha256)?;
        check_sha256(id, "entry_sha256", &library.entry_sha256)?;
        check_url(id, "url", &library.url)?;
        check_url(id, "license_url", &library.license_url)?;
        ensure!(
            safe_entry(&library.entry),
            "{id}: entry debe ser una ruta relativa con separadores /"
        );
        ensure!(
            safe_file(&library.file),
            "{id}: file debe ser un nombre de archivo con extensión, en minúsculas"
        );
        ensure!(
            files.insert((&library.platform, &library.file)),
            "{id}: file está repetido para la misma plataforma"
        );
    }
    Ok(manifest)
}

fn check_text(id: &str, field: &str, text: &str) -> Result<()> {
    ensure!(
        !text.is_empty() && text.trim() == text && !text.chars().any(char::is_control),
        "{id}: {field} debe ser texto no vacío, sin caracteres de control"
    );
    Ok(())
}

fn check_sha256(id: &str, field: &str, digest: &str) -> Result<()> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{id}: {field} debe tener 64 dígitos hexadecimales"
    );
    Ok(())
}

fn check_url(id: &str, field: &str, url: &str) -> Result<()> {
    ensure!(
        public_https_url(url),
        "{id}: {field} debe ser una URL HTTPS absoluta sin credenciales"
    );
    Ok(())
}

fn safe_entry(entry: &str) -> bool {
    !entry.contains(|character: char| character == '\\' || character.is_control())
        && entry
            .split('/')
            .all(|component| !matches!(component, "" | "." | ".."))
}

/// Exige una extensión, que un ID no puede tener: así una biblioteca nunca
/// comparte nombre con un modelo ni con un archivo comprimido.
fn safe_file(file: &str) -> bool {
    file.split_once('.').is_some_and(|(stem, extension)| {
        safe_id(stem)
            && !extension.is_empty()
            && extension
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn safe_id(id: &str) -> bool {
    let alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let windows_device = matches!(id, "con" | "prn" | "aux" | "nul")
        || matches!(
            id.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        );

    !windows_device
        && id.len() <= 128
        && id.bytes().next().is_some_and(alphanumeric)
        && id
            .bytes()
            .all(|byte| alphanumeric(byte) || matches!(byte, b'-' | b'_'))
}

fn public_https_url(value: &str) -> bool {
    value.parse::<Uri>().is_ok_and(|uri| {
        uri.scheme() == Some(&ureq::http::uri::Scheme::HTTPS)
            && uri.host().is_some_and(|host| !host.is_empty())
            && uri
                .authority()
                .is_some_and(|authority| !authority.as_str().contains('@'))
    })
}

#[cfg(test)]
mod tests {
    use super::{safe_entry, safe_file, safe_id};

    #[test]
    fn ids_are_single_portable_file_components() {
        for id in [
            "",
            "..",
            "../../modelo",
            "models\\other",
            "C:model",
            "Model",
            "a.",
            "nul",
            "aux",
            "prn",
            "con",
            "com1",
            "lpt9",
        ] {
            assert!(!safe_id(id), "accepted invalid ID {id}");
        }
        assert!(safe_id("s0-inference_identity"));
    }

    #[test]
    fn library_files_are_portable_and_never_collide_with_an_id() {
        for file in [
            "",
            "pdfium",
            ".dll",
            "pdfium.",
            "../pdfium.dll",
            "bin/pdfium.dll",
            "bin\\pdfium.dll",
            "c:pdfium.dll",
            "Pdfium.dll",
            "pdfium.dll.",
            "pdfium..dll",
            "nul.dll",
            "pdfium.dll:stream",
        ] {
            assert!(!safe_file(file), "accepted invalid file {file}");
        }
        assert!(safe_file("pdfium.dll"));
        assert!(safe_file("libpdfium.so"));
    }

    #[test]
    fn library_entries_are_plain_relative_paths() {
        for entry in [
            "",
            "/bin/pdfium.dll",
            "./pdfium.dll",
            "bin/../pdfium.dll",
            "bin//pdfium.dll",
            "bin/",
            "bin\\pdfium.dll",
            "bin/pdf\nium.dll",
        ] {
            assert!(!safe_entry(entry), "accepted invalid entry {entry}");
        }
        assert!(safe_entry("bin/pdfium.dll"));
        assert!(safe_entry("pdfium.dll"));
    }
}
