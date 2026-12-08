//! Texto editorial con `Debug` que no revela su contenido.
//!
//! El guion, las traducciones, las notas y los nombres de personajes no deben
//! aparecer en logs ni informes (§3.2, §6.5). [`EditorialText`] solo muestra
//! su longitud en `Debug` y no implementa `Display`: leer el contenido exige
//! llamar a [`EditorialText::as_str`] de forma explícita.

use std::fmt;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct EditorialText(String);

impl EditorialText {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Cantidad de caracteres Unicode.
    pub fn char_count(&self) -> usize {
        self.0.chars().count()
    }
}

impl fmt::Debug for EditorialText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EditorialText({} bytes)", self.0.len())
    }
}

impl From<String> for EditorialText {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for EditorialText {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shows_only_the_length() {
        let text = EditorialText::new("先輩、遅いですよ！");
        let debug = format!("{text:?}");
        assert!(!debug.contains("先輩"));
        assert_eq!(debug, format!("EditorialText({} bytes)", text.len()));
        assert_eq!(text.as_str(), "先輩、遅いですよ！");
        assert_eq!(text.char_count(), 9);
    }
}
