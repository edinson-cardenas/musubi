//! Del resultado del reconocedor al texto de una región.

use std::fmt;

/// Clase del blanco de CTC.
const BLANK: usize = 0;

/// Probabilidad desde la que un espacio que no llega a ganar separa dos letras. El modelo
/// duda en los huecos estrechos, como los de «TRUST A STRANGER», y casi nunca la alcanza
/// dentro de una palabra.
const SPACE_THRESHOLD: f32 = 0.1;

/// Certeza (confianza por puntuación del detector) desde la que una línea es texto sin duda.
const SOLID: f64 = 0.4;

/// Un carácter solo en su fila, o una fila de cifras repetidas, tiene que medir esta parte
/// del alto de las líneas seguras.
/// En un mismo texto las letras miden lo mismo, y el borde de un globo, menos.
const LEAST_HEIGHT: f64 = 0.75;

/// Duda mínima de un carácter descartado que se leyó con seguridad. Sin ella, uno con
/// probabilidad 1 bajaría la confianza mucho más que otro con 0,99.
const LEAST_DOUBT: f32 = 0.01;

/// Clases del reconocedor que se admiten en inglés.
pub(crate) struct Alphabet {
    /// Clases con carácter y ese carácter, en orden.
    symbols: Vec<(usize, char)>,
    space: usize,
}

/// Lectura de una línea, sin espacios en los extremos.
#[derive(Default, Clone, PartialEq)]
pub(crate) struct Reading {
    pub(crate) text: String,
    /// Probabilidad que dio el modelo a cada decisión, menos los espacios.
    pub(crate) probabilities: Vec<f32>,
}

/// No muestra el texto, que es del guion.
impl fmt::Debug for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reading")
            .field("characters", &self.text.chars().count())
            .field("probabilities", &self.probabilities)
            .finish()
    }
}

/// Lectura de una línea, puntuación del detector y alto de la línea.
pub(crate) struct LineReading {
    pub(crate) reading: Reading,
    pub(crate) score: f64,
    pub(crate) height: f64,
}

impl Alphabet {
    /// `characters` es la lista del modelo: ocupa las clases entre el blanco y el espacio.
    pub(crate) fn new(characters: &[char]) -> Self {
        let classes = (1..).zip(characters.iter().copied());
        Self {
            symbols: classes.filter(|&(_, symbol)| is_english(symbol)).collect(),
            space: characters.len() + 1,
        }
    }

    /// Descodificación voraz de CTC entre las clases admitidas. `None` si algún valor no es
    /// una probabilidad.
    ///
    /// Donde el modelo ve un carácter que no se admite, la decisión que lo sustituye cuenta
    /// con su probabilidad, aunque sea no escribir nada: un texto en otra escritura sale con
    /// confianza baja y no como si faltara.
    pub(crate) fn decode(&self, probabilities: &[f32]) -> Option<Reading> {
        let mut reading = Reading::default();
        let mut last = BLANK;
        let mut last_left_out = None;
        let mut separated = false;
        for step in probabilities.chunks_exact(self.space + 1) {
            let highest = highest(step)?;
            let (class, symbol) = self.most_likely(step);
            let probability = step[class];
            let left_out = (highest > probability)
                .then(|| step.iter().position(|&value| value == highest))
                .flatten();
            match symbol {
                Some(symbol) if class != last => {
                    if separated && !reading.text.is_empty() {
                        reading.text.push(' ');
                    }
                    separated = false;
                    reading.text.push(symbol);
                    reading.probabilities.push(probability);
                }
                _ => {
                    separated |= step[self.space] >= SPACE_THRESHOLD;
                    if left_out.is_some() && left_out != last_left_out {
                        reading.probabilities.push(probability);
                    }
                }
            }
            (last, last_left_out) = (class, left_out);
        }
        Some(reading)
    }

    /// La primera clase admitida con la probabilidad más alta, y su carácter.
    fn most_likely(&self, step: &[f32]) -> (usize, Option<char>) {
        let mut best = (BLANK, None);
        for &(class, symbol) in &self.symbols {
            if step[class] > step[best.0] {
                best = (class, Some(symbol));
            }
        }
        if step[self.space] > step[best.0] {
            best = (self.space, None);
        }
        best
    }
}

/// La probabilidad más alta de un paso, o `None` si algún valor no lo es. Hay 18 710 por paso:
/// no sale antes de tiempo para que el compilador compare varios a la vez.
fn highest(step: &[f32]) -> Option<f32> {
    // El modelo redondea algunas sumas por encima de 1.
    let is_probability = |value: f32| (0.0..=1.001).contains(&value);
    let valid = step
        .iter()
        .fold(true, |valid, &value| valid & is_probability(value));
    let larger = |a: f32, b: f32| if b > a { b } else { a };
    valid.then(|| step.iter().copied().fold(0.0, larger))
}

/// Latín con su puntuación y los símbolos de los cómics en inglés.
fn is_english(character: char) -> bool {
    matches!(character,
        '!'..='~'
        // Latín con acentos, sin los signos de multiplicar y dividir.
        | 'À'..='Ö' | 'Ø'..='ö' | 'ø'..='ſ'
        | '¡' | '¿' | '«' | '»' | '°' | '·' | '£' | '€' | '¢' | '©' | '®' | '™' | '½'
        | '–' | '—' | '―' | '‘' | '’' | '“' | '”' | '•' | '…'
        | '♩' | '♪' | '♫' | '♬' | '♥' | '♡' | '❤' | '★' | '☆')
}

/// Signos que pueden quedar fuera de la caja de su línea por ser pequeños.
fn is_edge_mark(character: char) -> bool {
    matches!(
        character,
        ' ' | '.'
            | ','
            | '!'
            | '?'
            | '-'
            | '–'
            | '—'
            | '…'
            | ':'
            | ';'
            | '~'
            | '"'
            | '\''
            | '‘'
            | '’'
            | '“'
            | '”'
            | '♪'
            | '♥'
    )
}

impl Reading {
    /// Elige entre la lectura de la caja del detector y la de otra más ancha. La ancha solo
    /// vale si conserva todo lo leído y solo añade signos en los extremos: también puede
    /// haber cogido el borde del globo.
    pub(crate) fn or_wider(self, wider: Self) -> Self {
        let around = wider.text.split_once(&self.text);
        let only_marks =
            |(left, right): (&str, &str)| (left.chars().chain(right.chars())).all(is_edge_mark);
        if self.text != wider.text && around.is_some_and(only_marks) {
            wider
        } else {
            self
        }
    }

    /// Media geométrica de las probabilidades, o 0 si no se leyó nada.
    pub(crate) fn confidence(&self) -> f64 {
        confidence(self.probabilities.iter().copied())
    }
}

impl LineReading {
    fn certainty(&self) -> f64 {
        self.reading.confidence() * self.score
    }

    /// Una línea en la que no se escribe nada no sirve para descartar las demás.
    fn is_solid(&self) -> bool {
        !self.reading.text.is_empty() && self.certainty() >= SOLID
    }

    /// Un trazo del dibujo, una trama o el borde de un globo. `usual` es el alto de las líneas
    /// seguras. Una línea dudosa y variada se conserva: es más probable que sea texto.
    fn is_stray(&self, usual: f64) -> bool {
        let text = self.reading.text.chars();
        let characters: Vec<char> = text.filter(|&character| character != ' ').collect();
        if characters.is_empty() {
            return false;
        }
        let mut distinct = characters.clone();
        distinct.sort_unstable();
        distinct.dedup();
        let repeats = distinct.len() <= 2 || distinct.len() * 4 <= characters.len();
        if !self.is_solid() {
            let letters = characters.iter().filter(|x| x.is_alphanumeric()).count();
            return characters.len() <= 3 || repeats || letters * 2 < characters.len();
        }
        // Los signos son pequeños de por sí: una fila de «...» se conserva.
        let is_small = self.height < LEAST_HEIGHT * usual;
        let is_lone = characters.len() == 1 && characters[0].is_alphanumeric();
        let has_digits_only = characters.len() > 3 && characters.iter().all(char::is_ascii_digit);
        is_small && (is_lone || (has_digits_only && repeats))
    }
}

/// Une las líneas con un espacio y calcula la confianza del conjunto.
///
/// Si hay alguna línea segura, los trazos sueltos no se escriben, pero bajan la confianza:
/// podían ser texto y nada más lo señala (decisión del usuario del 2026-12-31). Cada uno de
/// sus caracteres cuenta con su probabilidad o con la contraria, la menor de las dos: tan
/// dudoso es descartar algo leído con seguridad como no saber leerlo.
///
/// El guion al final de una línea se conserva, con su espacio: «SOME-» y «THING» dan
/// «SOME- THING». Unirlas acierta con una palabra partida, pero estropea «WELL-» y «KNOWN» o
/// una frase interrumpida, y la imagen no dice cuál es.
pub(crate) fn join(lines: &[LineReading]) -> (String, f64) {
    let solid = lines.iter().filter(|line| line.is_solid());
    let mut heights: Vec<_> = solid.map(|line| line.height).collect();
    heights.sort_unstable_by(f64::total_cmp);
    // Sin ninguna línea segura no hay con qué comparar: la dudosa puede ser el texto.
    let usual = heights.get(heights.len() / 2);
    let mut texts = Vec::with_capacity(lines.len());
    let mut probabilities = Vec::new();
    for line in lines {
        let read = line.reading.probabilities.iter().copied();
        if usual.is_some_and(|&usual| line.is_stray(usual)) {
            probabilities.extend(read.map(|value| value.min((1.0 - value).max(LEAST_DOUBT))));
        } else {
            texts.push(line.reading.text.as_str());
            probabilities.extend(read);
        }
    }
    texts.retain(|text| !text.is_empty());
    if texts.is_empty() {
        return (String::new(), 0.0);
    }
    (texts.join(" "), confidence(probabilities.into_iter()))
}

fn confidence(probabilities: impl Iterator<Item = f32>) -> f64 {
    let (mut sum, mut count) = (0.0, 0_u32);
    for probability in probabilities {
        // Una probabilidad de 0 anularía el resto.
        sum += f64::from(probability).clamp(1e-9, 1.0).ln();
        count += 1;
    }
    if count == 0 {
        return 0.0;
    }
    (sum / f64::from(count)).exp()
}
