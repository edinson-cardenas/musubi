//! Número de grupos de códigos Huffman de un flujo WEBP sin pérdida (VP8L).
//!
//! `image-webp` reserva las tablas de todos los grupos que anuncia el flujo,
//! hasta 65 536, sin contrastarlos con el tamaño de la imagen: un archivo de
//! 3 MB con un solo píxel ocuparía cientos de MiB. Aquí se averigua cuántos son
//! antes de decodificar.
//!
//! El número es el mayor valor de la imagen de entropía más uno. Para llegar a
//! él hay que recorrer las transformaciones, pero no reconstruir sus píxeles:
//! las copias y la caché de color solo repiten valores ya leídos.

/// Símbolos del canal verde: valores, longitudes de copia y caché de color.
const LITERALS: usize = 256;
const LENGTHS: usize = 24;
const DISTANCES: usize = 40;

const MAX_CODE_LENGTH: usize = 15;
const CODE_LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// Grupos de códigos del flujo, sin su cabecera de dimensiones. `None` si está
/// mal formado o se acaba antes de saberlo.
pub(crate) fn code_groups(stream: &[u8], width: usize, height: usize) -> Option<usize> {
    let mut bits = Bits { stream, at: 0 };
    let mut width = width;
    let mut seen = [false; 4];
    while bits.flag()? {
        let kind = bits.read(2)?;
        // Cada transformación aparece una vez como mucho. El decodificador también
        // lo comprueba, pero aquí acota el tiempo.
        if std::mem::replace(&mut seen[kind], true) {
            return None;
        }
        match kind {
            // Predictor y color: un valor por bloque.
            0 | 1 => {
                let side = 4 << bits.read(3)?;
                largest_index(&mut bits, width.div_ceil(side), height.div_ceil(side))?;
            }
            // Verde restado: no tiene datos.
            2 => {}
            // Paleta: con pocos colores, varios píxeles comparten un valor.
            _ => {
                let colors = bits.read(8)? + 1;
                largest_index(&mut bits, colors, 1)?;
                width = width.div_ceil(match colors {
                    1..=2 => 8,
                    3..=4 => 4,
                    5..=16 => 2,
                    _ => 1,
                });
            }
        }
    }

    cache_size(&mut bits)?;
    if !bits.flag()? {
        return Some(1);
    }
    let side = 4 << bits.read(3)?;
    Some(largest_index(&mut bits, width.div_ceil(side), height.div_ceil(side))? + 1)
}

/// Recorre una imagen auxiliar y devuelve el mayor índice de grupo que pueden
/// formar el rojo y el verde de sus píxeles.
fn largest_index(bits: &mut Bits, width: usize, height: usize) -> Option<usize> {
    let cache = cache_size(bits)?;
    let green = Code::read(bits, LITERALS + LENGTHS + cache)?;
    let red = Code::read(bits, LITERALS)?;
    let blue = Code::read(bits, LITERALS)?;
    let alpha = Code::read(bits, LITERALS)?;
    let distance = Code::read(bits, DISTANCES)?;

    let mut largest = 0;
    let mut remaining = width * height;
    while remaining > 0 {
        let symbol = green.symbol(bits)?;
        let count = if symbol < LITERALS {
            largest = largest.max(red.symbol(bits)? << 8 | symbol);
            blue.symbol(bits)?;
            alpha.symbol(bits)?;
            1
        } else if symbol < LITERALS + LENGTHS {
            let length = bits.prefixed(symbol - LITERALS)?;
            let distance = distance.symbol(bits)?;
            bits.prefixed(distance)?;
            length
        } else {
            1
        };
        remaining = remaining.checked_sub(count)?;
    }
    Some(largest)
}

/// Entradas de la caché de color, o 0 si no se usa. El decodificador rechaza los
/// tamaños que no valen.
fn cache_size(bits: &mut Bits) -> Option<usize> {
    if !bits.flag()? {
        return Some(0);
    }
    Some(1 << bits.read(4)?)
}

struct Bits<'a> {
    stream: &'a [u8],
    /// Posición en bits.
    at: usize,
}

impl Bits<'_> {
    fn flag(&mut self) -> Option<bool> {
        let byte = self.stream.get(self.at / 8)?;
        let bit = byte >> (self.at % 8) & 1;
        self.at += 1;
        Some(bit != 0)
    }

    /// Entero que empieza por su bit menos significativo.
    fn read(&mut self, count: usize) -> Option<usize> {
        (0..count).try_fold(0, |value, bit| {
            Some(value | usize::from(self.flag()?) << bit)
        })
    }

    /// Longitud o distancia con sus bits adicionales.
    fn prefixed(&mut self, symbol: usize) -> Option<usize> {
        if symbol < 4 {
            return Some(symbol + 1);
        }
        let extra = (symbol - 2) >> 1;
        Some(((2 + (symbol & 1)) << extra) + self.read(extra)? + 1)
    }
}

/// Código Huffman canónico.
struct Code {
    /// Símbolos de cada longitud.
    counts: [usize; MAX_CODE_LENGTH + 1],
    /// Por longitud y valor. Uno solo no ocupa ningún bit.
    symbols: Vec<usize>,
}

impl Code {
    fn read(bits: &mut Bits, alphabet: usize) -> Option<Self> {
        let mut lengths = vec![0; alphabet];
        if bits.flag()? {
            let has_two = bits.flag()?;
            let first_bits = if bits.flag()? { 8 } else { 1 };
            let mut symbols = vec![bits.read(first_bits)?];
            if has_two {
                symbols.push(bits.read(8)?);
            }
            if symbols.iter().any(|&symbol| symbol >= alphabet) {
                return None;
            }
            let mut counts = [0; MAX_CODE_LENGTH + 1];
            counts[1] = symbols.len();
            return Some(Self { counts, symbols });
        }

        let mut code_lengths = [0; CODE_LENGTH_ORDER.len()];
        let count = 4 + bits.read(4)?;
        for &symbol in CODE_LENGTH_ORDER.get(..count)? {
            code_lengths[symbol] = bits.read(3)?;
        }
        let code = Self::new(&code_lengths)?;
        let mut remaining = if bits.flag()? {
            let size = 2 + 2 * bits.read(3)?;
            2 + bits.read(size)?
        } else {
            alphabet
        };
        if remaining > alphabet {
            return None;
        }

        let mut previous = 8;
        let mut at = 0;
        while at < alphabet && remaining > 0 {
            remaining -= 1;
            let (length, count) = match code.symbol(bits)? {
                16 => (previous, 3 + bits.read(2)?),
                17 => (0, 3 + bits.read(3)?),
                18 => (0, 11 + bits.read(7)?),
                length => (length, 1),
            };
            if length != 0 {
                previous = length;
            }
            lengths.get_mut(at..at + count)?.fill(length);
            at += count;
        }
        Self::new(&lengths)
    }

    /// Código con las longitudes indicadas, que lo tienen que completar.
    fn new(lengths: &[usize]) -> Option<Self> {
        let mut counts = [0; MAX_CODE_LENGTH + 1];
        let mut symbols = Vec::new();
        let mut used = 0;
        for (length, count) in counts.iter_mut().enumerate().skip(1) {
            let first = symbols.len();
            symbols.extend((0..lengths.len()).filter(|&symbol| lengths[symbol] == length));
            *count = symbols.len() - first;
            used += *count << (MAX_CODE_LENGTH - length);
        }
        (symbols.len() == 1 || used == 1 << MAX_CODE_LENGTH).then_some(Self { counts, symbols })
    }

    fn symbol(&self, bits: &mut Bits) -> Option<usize> {
        if let [only] = self.symbols[..] {
            return Some(only);
        }
        // Primer código de cada longitud y posición de su símbolo.
        let (mut code, mut first, mut position) = (0, 0, 0);
        for &count in &self.counts[1..] {
            code = code << 1 | usize::from(bits.flag()?);
            if code < first + count {
                return self.symbols.get(position + code - first).copied();
            }
            position += count;
            first = (first + count) << 1;
        }
        None
    }
}
