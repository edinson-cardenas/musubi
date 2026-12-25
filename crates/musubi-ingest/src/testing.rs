//! Generadores de archivos de prueba.
//!
//! Escriben los contenedores byte a byte, sin los decodificadores que se
//! prueban, para que los valores esperados sean independientes y se pueda
//! construir lo que los codificadores disponibles no producen: PNG
//! entrelazados, JPEG progresivos o CMYK, WEBP animados y perfiles ICC.

#![allow(dead_code, reason = "la prueba de memoria solo usa una parte")]

/// Números pseudoaleatorios reproducibles (xorshift).
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, limit: usize) -> usize {
        (self.next() >> 16) as usize % limit
    }

    pub(crate) fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| (self.next() >> 24) as u8).collect()
    }
}

pub(crate) fn position(bytes: &[u8], pattern: &[u8]) -> usize {
    bytes
        .windows(pattern.len())
        .position(|window| window == pattern)
        .expect("el patrón está en el archivo")
}

// PNG

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

pub(crate) fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body = [kind, data].concat();
    let mut chunk = (data.len() as u32).to_be_bytes().to_vec();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    chunk
}

/// Flujo zlib con bloques sin comprimir.
pub(crate) fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut stream = vec![0x78, 0x01];
    let blocks: Vec<_> = data.chunks(0xFFFF).collect();
    for (index, block) in blocks.iter().enumerate() {
        stream.push(u8::from(index + 1 == blocks.len()));
        stream.extend_from_slice(&(block.len() as u16).to_le_bytes());
        stream.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        stream.extend_from_slice(block);
    }
    let (a, b) = data.iter().fold((1_u32, 0_u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    stream.extend_from_slice(&(b << 16 | a).to_be_bytes());
    stream
}

pub(crate) const GRAY: u8 = 0;
pub(crate) const RGB: u8 = 2;
pub(crate) const INDEXED: u8 = 3;
pub(crate) const GRAY_ALPHA: u8 = 4;
pub(crate) const RGBA: u8 = 6;

pub(crate) struct Png {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) color: u8,
    pub(crate) depth: u8,
    pub(crate) interlaced: bool,
    /// Filas de datos seguidas, sin byte de filtro.
    pub(crate) pixels: Vec<u8>,
    /// Bloques anteriores y posteriores a `IDAT`.
    pub(crate) before: Vec<Vec<u8>>,
    pub(crate) after: Vec<Vec<u8>>,
}

impl Png {
    pub(crate) fn new(width: u32, height: u32, color: u8, depth: u8, pixels: Vec<u8>) -> Self {
        Self {
            width,
            height,
            color,
            depth,
            interlaced: false,
            pixels,
            before: Vec::new(),
            after: Vec::new(),
        }
    }

    pub(crate) fn with(mut self, kind: &[u8; 4], data: &[u8]) -> Self {
        self.before.push(png_chunk(kind, data));
        self
    }

    pub(crate) fn with_profile(self, profile: &[u8]) -> Self {
        let data = [b"icc\0\0".as_slice(), &zlib_stored(profile)].concat();
        self.with(b"iCCP", &data)
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut header = [self.width.to_be_bytes(), self.height.to_be_bytes()].concat();
        header.extend_from_slice(&[self.depth, self.color, 0, 0, self.interlaced.into()]);

        let bits = usize::from(self.depth)
            * match self.color {
                GRAY | INDEXED => 1,
                GRAY_ALPHA => 2,
                RGB => 3,
                _ => 4,
            };
        let row_bytes = (self.width as usize * bits).div_ceil(8);
        let mut raw = Vec::new();
        if self.interlaced {
            assert_eq!(bits % 8, 0, "solo píxeles de bytes enteros");
            let bytes = bits / 8;
            for (x0, y0, dx, dy) in [
                (0, 0, 8, 8),
                (4, 0, 8, 8),
                (0, 4, 4, 8),
                (2, 0, 4, 4),
                (0, 2, 2, 4),
                (1, 0, 2, 2),
                (0, 1, 1, 2),
            ] {
                if x0 >= self.width as usize {
                    continue;
                }
                for y in (y0..self.height as usize).step_by(dy) {
                    raw.push(0);
                    for x in (x0..self.width as usize).step_by(dx) {
                        raw.extend_from_slice(&self.pixels[y * row_bytes + x * bytes..][..bytes]);
                    }
                }
            }
        } else {
            for row in self.pixels.chunks(row_bytes) {
                raw.push(0);
                raw.extend_from_slice(row);
            }
        }

        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        file.extend(png_chunk(b"IHDR", &header));
        file.extend(self.before.concat());
        file.extend(png_chunk(b"IDAT", &zlib_stored(&raw)));
        file.extend(self.after.concat());
        file.extend(png_chunk(b"IEND", b""));
        file
    }
}

// EXIF

/// Numerador y denominador de cada eje.
type Rationals = [(u32, u32); 2];

/// Bloque TIFF con las etiquetas indicadas. `resolution` son dos racionales y
/// la unidad.
pub(crate) fn tiff(
    big_endian: bool,
    orientation: Option<u16>,
    resolution: Option<(Rationals, Option<u16>)>,
) -> Vec<u8> {
    let short = |value: u16| {
        if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    };
    let long = |value: u32| {
        if big_endian {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    };
    let mut entries: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    let mut values = Vec::new();
    if let Some(orientation) = orientation {
        entries.push((0x0112, 3, [short(orientation), [0; 2]].concat()));
    }
    if let Some((axes, unit)) = resolution {
        let count = entries.len() + 2 + usize::from(unit.is_some());
        let values_at = 8 + 2 + 12 * count + 4;
        for (axis, (numerator, denominator)) in axes.into_iter().enumerate() {
            let at = (values_at + 8 * axis) as u32;
            entries.push((0x011A + axis as u16, 5, long(at).to_vec()));
            values.extend_from_slice(&long(numerator));
            values.extend_from_slice(&long(denominator));
        }
        if let Some(unit) = unit {
            entries.push((0x0128, 3, [short(unit), [0; 2]].concat()));
        }
    }
    let mut block = if big_endian {
        b"MM\0*".to_vec()
    } else {
        b"II*\0".to_vec()
    };
    block.extend_from_slice(&long(8));
    block.extend_from_slice(&short(entries.len() as u16));
    for (tag, kind, value) in entries {
        block.extend_from_slice(&short(tag));
        block.extend_from_slice(&short(kind));
        block.extend_from_slice(&long(1));
        block.extend_from_slice(&value);
    }
    block.extend_from_slice(&[0; 4]);
    block.extend_from_slice(&values);
    block
}

// ICC

/// Colorantes de sRGB adaptados a D50, como los publica el ICC.
pub(crate) const SRGB_COLORANTS: [[f64; 3]; 3] = [
    [0.436_065_67, 0.222_488_4, 0.013_916_02],
    [0.385_147_09, 0.716_873_17, 0.097_076_42],
    [0.143_066_41, 0.060_607_91, 0.714_096_07],
];

pub(crate) fn icc(color_space: &[u8; 4], tags: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut profile = vec![0; 128];
    profile[8..12].copy_from_slice(&[2, 0x40, 0, 0]);
    profile[12..16].copy_from_slice(b"mntr");
    profile[16..20].copy_from_slice(color_space);
    profile[20..24].copy_from_slice(b"XYZ ");
    // Fecha: 1 de enero de 2000.
    profile[24..30].copy_from_slice(&[0x07, 0xD0, 0, 1, 0, 1]);
    profile[36..40].copy_from_slice(b"acsp");
    // Iluminante D50.
    for (axis, value) in [0.964_2, 1.0, 0.824_9].into_iter().enumerate() {
        profile[68 + 4 * axis..][..4].copy_from_slice(&fixed(value));
    }
    profile.extend_from_slice(&(tags.len() as u32).to_be_bytes());
    let mut at = 132 + 12 * tags.len();
    for (signature, data) in tags {
        profile.extend_from_slice(*signature);
        profile.extend_from_slice(&(at as u32).to_be_bytes());
        profile.extend_from_slice(&(data.len() as u32).to_be_bytes());
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tags {
        profile.extend_from_slice(data);
        profile.resize(profile.len().next_multiple_of(4), 0);
    }
    let length = (profile.len() as u32).to_be_bytes();
    profile[..4].copy_from_slice(&length);
    profile
}

fn fixed(value: f64) -> [u8; 4] {
    ((value * 65_536.0).round() as i32).to_be_bytes()
}

pub(crate) fn xyz(value: [f64; 3]) -> Vec<u8> {
    let mut tag = b"XYZ \0\0\0\0".to_vec();
    for axis in value {
        tag.extend_from_slice(&fixed(axis));
    }
    tag
}

/// Curva identidad: el valor guardado es proporcional a la luz.
pub(crate) fn linear_curve() -> Vec<u8> {
    b"curv\0\0\0\0\0\0\0\0".to_vec()
}

/// Curva paramétrica exacta de sRGB.
pub(crate) fn srgb_curve() -> Vec<u8> {
    let mut tag = b"para\0\0\0\0\0\x03\0\0".to_vec();
    for value in [2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.040_45] {
        tag.extend_from_slice(&fixed(value));
    }
    tag
}

/// Perfil RGB de matriz con los colorantes en el orden indicado.
pub(crate) fn rgb_profile(colorants: [[f64; 3]; 3], curve: &[u8]) -> Vec<u8> {
    icc(
        b"RGB ",
        &[
            (b"rXYZ", xyz(colorants[0])),
            (b"gXYZ", xyz(colorants[1])),
            (b"bXYZ", xyz(colorants[2])),
            (b"rTRC", curve.to_vec()),
            (b"gTRC", curve.to_vec()),
            (b"bTRC", curve.to_vec()),
        ],
    )
}

/// Perfil cuyo canal rojo contiene el verde de sRGB, el verde el azul y el
/// azul el rojo: convertir `[r, g, b]` da `[b, r, g]`.
pub(crate) fn rotated_profile() -> Vec<u8> {
    let [red, green, blue] = SRGB_COLORANTS;
    rgb_profile([green, blue, red], &srgb_curve())
}

pub(crate) fn gray_profile(curve: Vec<u8>) -> Vec<u8> {
    icc(b"GRAY", &[(b"kTRC", curve)])
}

/// Codificación de sRGB de una intensidad lineal entre 0 y 1 (IEC 61966-2-1).
pub(crate) fn srgb_encode(linear: f64) -> f64 {
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

// WEBP

pub(crate) fn riff(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (kind, data) in chunks {
        body.extend_from_slice(*kind);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        body.resize(body.len().next_multiple_of(2), 0);
    }
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&(body.len() as u32).to_le_bytes());
    file.extend_from_slice(&body);
    file
}

pub(crate) fn vp8x(flags: u8, width: u32, height: u32) -> Vec<u8> {
    let mut data = vec![flags, 0, 0, 0];
    data.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    data.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    data
}

/// Fotograma VP8 cuyas dos particiones son ceros. Cada decisión que lee el
/// decodificador aritmético es entonces la rama 0: sin segmentos ni filtro,
/// predicción por la media y ningún coeficiente. El resultado es un gris
/// medio casi plano.
pub(crate) fn vp8(width: u16, height: u16, partitions: [usize; 2]) -> Vec<u8> {
    let [first, second] = partitions;
    // Fotograma clave, versión 0, visible y tamaño de la primera partición.
    let tag = (first as u32) << 5 | 1 << 4;
    let mut data = tag.to_le_bytes()[..3].to_vec();
    data.extend_from_slice(&[0x9D, 0x01, 0x2A]);
    data.extend_from_slice(&width.to_le_bytes());
    data.extend_from_slice(&height.to_le_bytes());
    data.resize(data.len() + first + second, 0);
    data
}

/// Bits de un flujo VP8L, del menos significativo al más significativo.
#[derive(Default, Clone)]
pub(crate) struct Vp8lWriter {
    bytes: Vec<u8>,
    count: usize,
}

impl Vp8lWriter {
    pub(crate) fn bits(&mut self, value: usize, count: usize) {
        for bit in 0..count {
            if self.count.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if value >> bit & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 1 << (self.count % 8);
            }
            self.count += 1;
        }
    }

    /// Los códigos Huffman empiezan por su bit más significativo.
    pub(crate) fn code(&mut self, code: usize, length: usize) {
        for bit in (0..length).rev() {
            self.bits(code >> bit & 1, 1);
        }
    }

    /// Código de un solo símbolo, que no ocupa bits en la imagen.
    pub(crate) fn single(&mut self, symbol: u8) {
        self.bits(0b101, 3);
        self.bits(symbol.into(), 8);
    }

    /// Código con la longitud de cada uno de sus primeros símbolos.
    pub(crate) fn lengths(&mut self, lengths: &[usize]) {
        self.bits(0, 1);
        // Las longitudes de 0 a 15 se escriben con su valor en 4 bits, y las
        // repeticiones (16, 17 y 18) no se usan.
        self.bits(15, 4);
        for symbol in [
            17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ] {
            self.bits(if symbol < 16 { 4 } else { 0 }, 3);
        }
        self.bits(1, 1);
        self.bits(4, 3);
        self.bits(lengths.len() - 2, 10);
        for &length in lengths {
            self.code(length, 4);
        }
    }

    /// Código de 11 símbolos con longitudes de 1 a 10. El decodificador
    /// necesita para él una tabla de 1 024 entradas, y el símbolo 0 es un bit
    /// a cero.
    pub(crate) fn deep(&mut self) {
        self.lengths(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 10]);
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Flujo VP8L sin su cabecera, como el de `ALPH`, con `groups` grupos de
/// códigos y bloques de `side` píxeles, potencia de 2 entre 4 y 512.
///
/// Cada grupo tiene cuatro códigos profundos. El rojo de cada bloque es el
/// número de su grupo, módulo 256, y los demás canales son 0. Con más grupos
/// que bloques, el primer bloque usa el último grupo.
pub(crate) fn vp8l_groups(width: usize, height: usize, side: usize, groups: usize) -> Vec<u8> {
    let mut writer = Vp8lWriter::default();
    // Sin transformaciones ni caché de color, y con varios grupos.
    writer.bits(0b100, 3);
    writer.bits(side.ilog2() as usize - 2, 3);

    // Imagen de entropía: el grupo está en el rojo y el verde.
    writer.bits(0, 1);
    writer.lengths(&[8; 256]);
    writer.lengths(&[8; 256]);
    for _ in 0..3 {
        writer.single(0);
    }
    for block in 0..width.div_ceil(side) * height.div_ceil(side) {
        let group = (groups - 1 + block) % groups;
        writer.code(group & 0xFF, 8);
        writer.code(group >> 8, 8);
    }

    for group in 0..groups {
        writer.deep();
        writer.single(group as u8);
        for _ in 0..3 {
            writer.deep();
        }
    }
    let mut stream = writer.finish();
    // Verde, azul y alfa: tres bits a cero por píxel.
    stream.resize(stream.len() + (3 * width * height).div_ceil(8) + 1, 0);
    stream
}

/// Bloque `VP8L` con el flujo indicado.
pub(crate) fn vp8l_chunk(width: usize, height: usize, stream: &[u8]) -> Vec<u8> {
    let header = ((width - 1) | ((height - 1) << 14)) as u32;
    [&[0x2F][..], &header.to_le_bytes(), stream].concat()
}

// JPEG

pub(crate) fn jpeg_segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut segment = vec![0xFF, marker];
    segment.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    segment.extend_from_slice(body);
    segment
}

/// Inserta segmentos justo detrás de `SOI`.
pub(crate) fn with_segments(jpeg: &[u8], segments: &[Vec<u8>]) -> Vec<u8> {
    [&jpeg[..2], &segments.concat(), &jpeg[2..]].concat()
}

pub(crate) fn jfif(unit: u8, x: u16, y: u16) -> Vec<u8> {
    let mut body = b"JFIF\0\x01\x02".to_vec();
    body.push(unit);
    body.extend_from_slice(&x.to_be_bytes());
    body.extend_from_slice(&y.to_be_bytes());
    body.extend_from_slice(&[0, 0]);
    jpeg_segment(0xE0, &body)
}

/// Segmentos `APP2` con el perfil partido en `parts` trozos.
pub(crate) fn icc_segments(profile: &[u8], parts: usize) -> Vec<Vec<u8>> {
    let chunk = profile.len().div_ceil(parts);
    profile
        .chunks(chunk)
        .enumerate()
        .map(|(index, data)| {
            let mut body = b"ICC_PROFILE\0".to_vec();
            body.extend_from_slice(&[index as u8 + 1, parts as u8]);
            body.extend_from_slice(data);
            jpeg_segment(0xE2, &body)
        })
        .collect()
}

pub(crate) struct Plane {
    pub(crate) horizontal: usize,
    pub(crate) vertical: usize,
    /// Coeficientes en orden de zigzag, con cuantificación 1. Una fila tras
    /// otra, incluidos los bloques que completan la MCU.
    pub(crate) blocks: Vec<[i16; 64]>,
}

/// Imagen en coeficientes, que se puede escribir de varias maneras.
pub(crate) struct Jpeg {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) planes: Vec<Plane>,
    pub(crate) restart_interval: usize,
}

/// Banda y aproximación de una pasada: componentes, `Ss`, `Se`, `Ah` y `Al`.
pub(crate) type Pass = (&'static [usize], usize, usize, u8, u8);

/// Pasadas de un JPEG progresivo con refinamientos de DC y AC, como las de
/// `libjpeg`, para una sola componente y para tres.
pub(crate) const GRAY_PASSES: &[Pass] = &[
    (&[0], 0, 0, 0, 1),
    (&[0], 1, 5, 0, 2),
    (&[0], 6, 63, 0, 2),
    (&[0], 1, 63, 2, 1),
    (&[0], 0, 0, 1, 0),
    (&[0], 1, 63, 1, 0),
];
pub(crate) const COLOR_PASSES: &[Pass] = &[
    (&[0, 1, 2], 0, 0, 0, 1),
    (&[0], 1, 5, 0, 2),
    (&[2], 1, 63, 0, 1),
    (&[1], 1, 63, 0, 1),
    (&[0], 6, 63, 0, 2),
    (&[0], 1, 63, 2, 1),
    (&[0, 1, 2], 0, 0, 1, 0),
    (&[2], 1, 63, 1, 0),
    (&[1], 1, 63, 1, 0),
    (&[0], 1, 63, 1, 0),
];

impl Jpeg {
    /// Imagen con un valor plano por bloque de 8×8: `value(plano, x, y)`.
    pub(crate) fn flat(
        width: usize,
        height: usize,
        planes: usize,
        value: impl Fn(usize, usize, usize) -> u8,
    ) -> Self {
        let (columns, rows) = (width.div_ceil(8), height.div_ceil(8));
        let planes = (0..planes)
            .map(|plane| Plane {
                horizontal: 1,
                vertical: 1,
                blocks: (0..columns * rows)
                    .map(|index| {
                        let mut block = [0; 64];
                        // La media de un bloque de 8×8 es DC / 8.
                        let level = value(plane, index % columns, index / columns);
                        block[0] = (i16::from(level) - 128) * 8;
                        block
                    })
                    .collect(),
            })
            .collect();
        Self {
            width,
            height,
            planes,
            restart_interval: 0,
        }
    }

    /// Imagen con coeficientes de todas las frecuencias.
    pub(crate) fn noisy(
        width: usize,
        height: usize,
        sampling: &[(usize, usize)],
        random: &mut Random,
    ) -> Self {
        let columns = width.div_ceil(8 * sampling.iter().map(|s| s.0).max().unwrap());
        let rows = height.div_ceil(8 * sampling.iter().map(|s| s.1).max().unwrap());
        let planes = sampling
            .iter()
            .map(|&(horizontal, vertical)| Plane {
                horizontal,
                vertical,
                blocks: (0..columns * rows * horizontal * vertical)
                    .map(|_| {
                        let mut block = [0; 64];
                        block[0] = random.below(800) as i16 - 400;
                        // Algunos bloques quedan sin AC para formar series.
                        if random.below(3) > 0 {
                            for _ in 0..random.below(12) {
                                block[1 + random.below(63)] = random.below(41) as i16 - 20;
                            }
                        }
                        block
                    })
                    .collect(),
            })
            .collect();
        Self {
            width,
            height,
            planes,
            restart_interval: 0,
        }
    }

    fn header(&self, frame: u8) -> Vec<u8> {
        let mut file = vec![0xFF, 0xD8];
        file.extend(jpeg_segment(0xDB, &[&[0; 1], &[1; 64][..]].concat()));
        let mut body = vec![8];
        body.extend_from_slice(&(self.height as u16).to_be_bytes());
        body.extend_from_slice(&(self.width as u16).to_be_bytes());
        body.push(self.planes.len() as u8);
        for (index, plane) in self.planes.iter().enumerate() {
            let sampling = (plane.horizontal << 4 | plane.vertical) as u8;
            body.extend_from_slice(&[self.id(index), sampling, 0]);
        }
        file.extend(jpeg_segment(frame, &body));
        // Todos los códigos miden 8 bits y coinciden con su símbolo.
        for (class, symbols) in [(0x00, 16), (0x10, 255)] {
            let mut body = vec![class];
            body.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, symbols, 0, 0, 0, 0, 0, 0, 0, 0]);
            body.extend(0..symbols);
            file.extend(jpeg_segment(0xC4, &body));
        }
        if self.restart_interval > 0 {
            let interval = (self.restart_interval as u16).to_be_bytes();
            file.extend(jpeg_segment(0xDD, &interval));
        }
        file
    }

    /// `R`, `G` y `B`: con tres componentes evita la conversión desde YCbCr.
    fn id(&self, plane: usize) -> u8 {
        b"RGBK"[plane]
    }

    pub(crate) fn sequential(&self) -> Vec<u8> {
        let all: Vec<usize> = (0..self.planes.len()).collect();
        self.write(0xC0, &[(&all, 0, 63, 0, 0)])
    }

    /// Una pasada por componente.
    pub(crate) fn separate(&self) -> Vec<u8> {
        let all: Vec<[usize; 1]> = (0..self.planes.len()).map(|plane| [plane]).collect();
        let passes: Vec<_> = all.iter().map(|p| (p.as_slice(), 0, 63, 0, 0)).collect();
        self.write(0xC0, &passes)
    }

    pub(crate) fn progressive(&self, passes: &[Pass]) -> Vec<u8> {
        self.write(0xC2, passes)
    }

    fn write(&self, frame: u8, passes: &[(&[usize], usize, usize, u8, u8)]) -> Vec<u8> {
        let mut file = self.header(frame);
        for &(planes, start, end, high, low) in passes {
            let mut header = vec![planes.len() as u8];
            for &plane in planes {
                header.extend_from_slice(&[self.id(plane), 0]);
            }
            header.extend_from_slice(&[start as u8, end as u8, high << 4 | low]);
            file.extend(jpeg_segment(0xDA, &header));
            file.extend(self.scan(frame, planes, start..=end, high, low));
        }
        file.extend_from_slice(&[0xFF, 0xD9]);
        file
    }

    fn scan(
        &self,
        frame: u8,
        planes: &[usize],
        band: std::ops::RangeInclusive<usize>,
        high: u8,
        low: u8,
    ) -> Vec<u8> {
        let largest = |side: fn(&Plane) -> usize| self.planes.iter().map(side).max().unwrap();
        let (largest_h, largest_v) = (largest(|p| p.horizontal), largest(|p| p.vertical));
        let per_row = self.width.div_ceil(8 * largest_h);
        let (columns, rows) = if let &[plane] = planes {
            let plane = &self.planes[plane];
            (
                (self.width * plane.horizontal)
                    .div_ceil(largest_h)
                    .div_ceil(8),
                (self.height * plane.vertical)
                    .div_ceil(largest_v)
                    .div_ceil(8),
            )
        } else {
            (per_row, self.height.div_ceil(8 * largest_v))
        };

        let mut writer = ScanWriter::default();
        let mut predictions = [0; 4];
        for mcu in 0..columns * rows {
            let interval = self.restart_interval;
            if interval > 0 && mcu > 0 && mcu % interval == 0 {
                writer.finish();
                writer
                    .bytes
                    .extend_from_slice(&[0xFF, 0xD0 + ((mcu / interval - 1) % 8) as u8]);
                predictions = [0; 4];
            }
            for &index in planes {
                let plane = &self.planes[index];
                let (h, v) = if planes.len() == 1 {
                    (1, 1)
                } else {
                    (plane.horizontal, plane.vertical)
                };
                for block in 0..h * v {
                    let row = mcu / columns * v + block / h;
                    let column = mcu % columns * h + block % h;
                    let block = &plane.blocks[row * per_row * plane.horizontal + column];
                    let prediction = &mut predictions[index];
                    if frame == 0xC0 {
                        writer.dc(block[0], prediction);
                        writer.ac_first(block, 1..=63, 0);
                        // En secuencial no hay series de bloques vacíos.
                        writer.flush_run();
                    } else if *band.start() == 0 && high == 0 {
                        writer.dc(block[0] >> low, prediction);
                    } else if *band.start() == 0 {
                        writer.bits(u32::from(block[0] >> low & 1 != 0), 1);
                    } else if high == 0 {
                        writer.ac_first(block, band.clone(), low);
                    } else {
                        writer.ac_refinement(block, band.clone(), low);
                    }
                }
            }
        }
        writer.finish();
        writer.bytes
    }
}

/// Codificador de datos comprimidos (T.81, F.1.2 y G.1.2).
#[derive(Default)]
struct ScanWriter {
    bytes: Vec<u8>,
    buffer: u32,
    count: u32,
    /// Bloques sin más coeficientes pendientes de anunciar y sus bits de
    /// corrección.
    run: u32,
    corrections: Vec<bool>,
}

impl ScanWriter {
    fn bits(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            self.buffer = self.buffer << 1 | (value >> bit & 1);
            self.count += 1;
            if self.count == 8 {
                self.bytes.push(self.buffer as u8);
                if self.buffer as u8 == 0xFF {
                    self.bytes.push(0);
                }
                (self.buffer, self.count) = (0, 0);
            }
        }
    }

    /// Los códigos de las tablas de prueba son el propio símbolo.
    fn symbol(&mut self, symbol: u32) {
        self.bits(symbol, 8);
    }

    fn value(&mut self, value: i32, size: u32) {
        let value = if value < 0 { value - 1 } else { value };
        self.bits(value as u32 & ((1 << size) - 1), size);
    }

    fn size(value: i32) -> u32 {
        32 - value.unsigned_abs().leading_zeros()
    }

    fn dc(&mut self, value: i16, prediction: &mut i32) {
        let difference = i32::from(value) - *prediction;
        *prediction = value.into();
        let size = Self::size(difference);
        self.symbol(size);
        self.value(difference, size);
    }

    fn flush_run(&mut self) {
        if self.run > 0 {
            let size = 31 - self.run.leading_zeros();
            self.symbol(size << 4);
            self.bits(self.run & ((1 << size) - 1), size);
            self.run = 0;
        }
        for bit in std::mem::take(&mut self.corrections) {
            self.bits(bit.into(), 1);
        }
    }

    fn end_block(&mut self) {
        self.run += 1;
        if self.run == 0x7FFF {
            self.flush_run();
        }
    }

    fn ac_first(&mut self, block: &[i16; 64], band: std::ops::RangeInclusive<usize>, low: u8) {
        let mut zeros = 0;
        for position in band {
            let value = i32::from(block[position]);
            let value = value.signum() * (value.abs() >> low);
            if value == 0 {
                zeros += 1;
                continue;
            }
            self.flush_run();
            while zeros > 15 {
                self.symbol(0xF0);
                zeros -= 16;
            }
            let size = Self::size(value);
            self.symbol(zeros << 4 | size);
            self.value(value, size);
            zeros = 0;
        }
        if zeros > 0 {
            self.end_block();
        }
    }

    fn ac_refinement(&mut self, block: &[i16; 64], band: std::ops::RangeInclusive<usize>, low: u8) {
        let magnitude = |position: usize| i32::from(block[position]).abs() >> low;
        let last_new = band
            .clone()
            .filter(|&position| magnitude(position) == 1)
            .max();
        let mut zeros = 0;
        let mut corrections = Vec::new();
        for position in band {
            let value = magnitude(position);
            if value == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 && last_new.is_some_and(|last| position <= last) {
                self.flush_run();
                self.symbol(0xF0);
                self.corrections.append(&mut corrections);
                self.flush_run();
                zeros -= 16;
            }
            if value > 1 {
                corrections.push(value & 1 != 0);
                continue;
            }
            self.flush_run();
            self.symbol(zeros << 4 | 1);
            self.bits(u32::from(block[position] > 0), 1);
            self.corrections.append(&mut corrections);
            self.flush_run();
            zeros = 0;
        }
        if zeros > 0 || !corrections.is_empty() {
            self.corrections.append(&mut corrections);
            self.end_block();
        }
    }

    /// Completa el último byte con unos.
    fn finish(&mut self) {
        self.flush_run();
        while self.count > 0 {
            self.bits(1, 1);
        }
    }
}
