//! Filtros de los datos de una imagen.
//!
//! Como PDFium, se quedan con lo que hayan podido leer: quien los usa comprueba
//! si falta algo.

use flate2::{Decompress, FlushDecompress, Status};

/// Quita un filtro. Deja de leer al llegar a `limit` bytes, que puede superar
/// por poco. `None` si no se conoce.
pub(super) fn expand(filter: &str, data: &[u8], limit: usize) -> Option<Vec<u8>> {
    Some(match filter {
        "FlateDecode" | "Fl" => {
            let mut expanded = Vec::new();
            inflate(data, limit, |block| expanded.extend_from_slice(block));
            expanded
        }
        "LZWDecode" | "LZW" => lzw(data, limit, 1),
        "RunLengthDecode" | "RL" => run_length(data, limit),
        "ASCIIHexDecode" | "AHx" => ascii_hex(data, limit),
        "ASCII85Decode" | "A85" => ascii85(data, limit),
        _ => return None,
    })
}

/// Descomprime por bloques, sin guardarlos. Devuelve los bytes que hay, también
/// si hay errores, y si el flujo termina bien, con la suma final correcta. No se
/// sabe si termina bien cuando se llega a `limit`.
pub(super) fn inflate(
    mut data: &[u8],
    limit: usize,
    mut block: impl FnMut(&[u8]),
) -> (usize, bool) {
    let mut decompress = Decompress::new(true);
    let mut buffer = vec![0; 64 * 1024];
    let mut total = 0;
    let mut has_ended = false;
    while total < limit {
        let (before_in, before_out) = (decompress.total_in(), decompress.total_out());
        let status = decompress.decompress(data, &mut buffer, FlushDecompress::None);
        // También hay bytes válidos antes de un error.
        let read = (decompress.total_in() - before_in) as usize;
        let written = (decompress.total_out() - before_out) as usize;
        block(&buffer[..written]);
        total += written;
        data = &data[read..];
        has_ended = matches!(status, Ok(Status::StreamEnd));
        let is_stuck = read == 0 && written == 0;
        if is_stuck || !matches!(status, Ok(Status::Ok)) {
            break;
        }
    }
    (total, has_ended)
}

/// `early_change` es 1 por defecto: los códigos crecen una entrada antes.
pub(super) fn lzw(data: &[u8], limit: usize, early_change: usize) -> Vec<u8> {
    const CLEAR: usize = 256;
    const END: usize = 257;
    const FIRST: usize = 258;
    const MAX_ENTRIES: usize = 4096 - FIRST;

    let mut expanded = Vec::new();
    // Cada entrada es una secuencia que ya está en la salida: inicio y longitud.
    let mut entries: Vec<(usize, usize)> = Vec::new();
    let mut previous: Option<(usize, usize)> = None;
    let (mut buffer, mut count) = (0_u32, 0);
    for &byte in data {
        buffer = buffer << 8 | u32::from(byte);
        count += 8;
        let width = ((FIRST + entries.len() + early_change).ilog2() + 1).clamp(9, 12);
        if count < width {
            continue;
        }
        count -= width;
        let code = (buffer >> count) as usize & ((1 << width) - 1);
        if code == CLEAR {
            entries.clear();
            previous = None;
            continue;
        }
        if code == END || expanded.len() >= limit {
            break;
        }
        // La secuencia anterior y el primer byte de esta, que va detrás.
        if let Some((start, length)) = previous
            && entries.len() < MAX_ENTRIES
        {
            entries.push((start, length + 1));
        }
        let start = expanded.len();
        if let Ok(literal) = u8::try_from(code) {
            expanded.push(literal);
        } else {
            let Some(&(from, length)) = entries.get(code - FIRST) else {
                break;
            };
            // Byte a byte: puede incluir el primero que se escribe.
            for at in from..from + length {
                expanded.push(expanded[at]);
            }
        }
        previous = Some((start, expanded.len() - start));
    }
    expanded
}

fn run_length(mut data: &[u8], limit: usize) -> Vec<u8> {
    let mut expanded = Vec::new();
    while let Some((&length, rest)) = data.split_first()
        && length != 128
        && expanded.len() < limit
    {
        let length = usize::from(length);
        if length < 128 {
            let (literal, rest) = rest.split_at(rest.len().min(length + 1));
            expanded.extend_from_slice(literal);
            data = rest;
        } else {
            let Some((&byte, rest)) = rest.split_first() else {
                break;
            };
            expanded.resize(expanded.len() + 257 - length, byte);
            data = rest;
        }
    }
    expanded
}

fn ascii_hex(data: &[u8], limit: usize) -> Vec<u8> {
    let digits: Vec<u8> = data
        .iter()
        .take_while(|&&byte| byte != b'>')
        .filter_map(|&byte| char::from(byte).to_digit(16))
        .map(|digit| digit as u8)
        .take(limit.saturating_mul(2))
        .collect();
    // Si falta el último dígito, es un cero.
    digits
        .chunks(2)
        .map(|pair| pair[0] << 4 | pair.get(1).unwrap_or(&0))
        .collect()
}

fn ascii85(data: &[u8], limit: usize) -> Vec<u8> {
    let mut decoded = Vec::new();
    let mut group = [0; 5];
    let mut count = 0;
    let value = |group: [u8; 5]| {
        let value = group.iter().fold(0_u32, |value, &digit| {
            value.wrapping_mul(85).wrapping_add(digit.into())
        });
        value.to_be_bytes()
    };
    for &byte in data {
        match byte {
            _ if decoded.len() >= limit => break,
            b'z' if count == 0 => decoded.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[count] = byte - b'!';
                count += 1;
                if count == group.len() {
                    decoded.extend_from_slice(&value(group));
                    count = 0;
                }
            }
            _ if byte.is_ascii_whitespace() => {}
            _ => break,
        }
    }
    // Un grupo de `n` caracteres completado con `u` tiene `n - 1` bytes.
    if count > 1 {
        group[count..].fill(84);
        decoded.extend_from_slice(&value(group)[..count - 1]);
    }
    decoded
}
