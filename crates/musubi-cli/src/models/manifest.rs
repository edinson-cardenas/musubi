use super::is_redirected;
use anyhow::{Context, Result, anyhow, ensure};
use serde::Deserialize;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use ureq::http::Uri;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    model: Vec<Artifact>,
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

pub(super) fn load(path: &Path) -> Result<Vec<Artifact>> {
    let metadata = fs::symlink_metadata(path).context("No se pudo abrir models/manifest.toml")?;
    ensure!(
        metadata.is_file() && !is_redirected(&metadata),
        "models/manifest.toml debe ser un archivo regular local"
    );
    let raw = fs::read_to_string(path).context("No se pudo leer models/manifest.toml")?;
    parse(&raw)
}

fn parse(raw: &str) -> Result<Vec<Artifact>> {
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
    let mut ids = HashSet::new();
    for (index, artifact) in manifest.model.iter().enumerate() {
        ensure!(
            safe_id(&artifact.id),
            "ID no válido en la entrada {}",
            index + 1
        );
        ensure!(
            ids.insert(artifact.id.as_str()),
            "ID duplicado: {}",
            artifact.id
        );
        for (field, text) in [
            ("role", &artifact.role),
            ("version", &artifact.version),
            ("license", &artifact.license),
        ] {
            ensure!(
                !text.is_empty() && text.trim() == text && !text.chars().any(char::is_control),
                "{}: {field} debe ser texto no vacío, sin caracteres de control",
                artifact.id
            );
        }
        ensure!(
            artifact.sha256.len() == 64
                && artifact.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "{}: SHA-256 debe tener 64 dígitos hexadecimales",
            artifact.id
        );
        for (field, url) in [
            ("url", &artifact.url),
            ("license_url", &artifact.license_url),
        ] {
            ensure!(
                public_https_url(url),
                "{}: {field} debe ser una URL HTTPS absoluta sin credenciales",
                artifact.id
            );
        }
    }
    Ok(manifest.model)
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
    use super::safe_id;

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
}
