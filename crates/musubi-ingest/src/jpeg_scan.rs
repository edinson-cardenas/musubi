//! Comprobación de los datos comprimidos de un JPEG (ITU-T T.81).
//!
//! Recorre los códigos Huffman de cada pasada sin reconstruir la imagen.
//! Detecta que faltan bloques, que un código no existe, que los marcadores de
//! reinicio no están en su sitio o que sobran datos. En un JPEG progresivo
//! exige también que las pasadas completen todos los coeficientes: un archivo
//! cortado entre dos pasadas se vería, pero borroso.

use musubi_domain::stages::ingest::PageFailure;

use crate::page::damaged;

/// Un codificador usa como mucho una docena. `zune-jpeg` tiene el mismo límite,
/// pero se aplica después: este acota el tiempo de la validación.
const MAX_SCANS: usize = 100;
/// `zune-jpeg` solo lo comprueba en su modo estricto.
const MAX_BLOCKS_PER_MCU: usize = 10;
const COEFFICIENTS: usize = 64;

/// Marcador en `at`, precedido o no de bytes de relleno, y posición siguiente.
pub(crate) fn next_marker(bytes: &[u8], at: usize) -> Option<(u8, usize)> {
    let rest = bytes.get(at..)?;
    let fill = rest.iter().take_while(|&&byte| byte == 0xFF).count();
    let marker = *rest.get(fill)?;
    (fill > 0 && marker != 0).then_some((marker, at + fill + 1))
}

pub(crate) struct Component {
    pub(crate) id: u8,
    pub(crate) horizontal: usize,
    pub(crate) vertical: usize,
}

pub(crate) struct Frame {
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) is_progressive: bool,
    pub(crate) components: Vec<Component>,
}

/// Tablas vigentes para la próxima pasada.
#[derive(Default)]
pub(crate) struct Tables {
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    restart_interval: usize,
}

impl Tables {
    pub(crate) fn define_huffman(&mut self, mut body: &[u8]) -> Result<(), PageFailure> {
        while let Some((&selector, rest)) = body.split_first() {
            let (counts, rest) = rest.split_first_chunk::<16>().ok_or_else(damaged)?;
            let length = counts.iter().map(|&count| usize::from(count)).sum();
            let (symbols, rest) = rest.split_at_checked(length).ok_or_else(damaged)?;
            let tables = match selector >> 4 {
                0 => &mut self.dc,
                1 => &mut self.ac,
                _ => return Err(damaged()),
            };
            let table = tables
                .get_mut(usize::from(selector & 0xF))
                .ok_or_else(damaged)?;
            *table = Some(Huffman::new(counts, symbols).ok_or_else(damaged)?);
            body = rest;
        }
        Ok(())
    }

    pub(crate) fn define_restart_interval(&mut self, body: &[u8]) -> Result<(), PageFailure> {
        let &[high, low] = body else {
            return Err(damaged());
        };
        self.restart_interval = usize::from(u16::from_be_bytes([high, low]));
        Ok(())
    }
}

/// Tabla de códigos canónicos.
struct Huffman {
    /// Longitud y símbolo de los códigos de hasta 8 bits, por los 8 primeros
    /// bits de la entrada. Longitud 0 si el código es más largo.
    short: [(u8, u8); 256],
    /// Por longitud: límite superior de los códigos, alineado a 16 bits, y
    /// valor que se suma al código para obtener la posición del símbolo.
    limits: [u32; 17],
    offsets: [i32; 17],
    symbols: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8; 16], symbols: &[u8]) -> Option<Self> {
        if symbols.len() > 256 {
            return None;
        }
        let mut table = Self {
            short: [(0, 0); 256],
            limits: [0; 17],
            offsets: [0; 17],
            symbols: symbols.to_vec(),
        };
        let (mut code, mut position) = (0_u32, 0_usize);
        for (length, &count) in (1..=16_u8).zip(counts) {
            table.offsets[usize::from(length)] = position as i32 - code as i32;
            for _ in 0..count {
                // Un código fuera de rango significa que la tabla asigna más
                // códigos de los que existen.
                if code >> length != 0 {
                    return None;
                }
                if length <= 8 {
                    let first = (code << (8 - length)) as usize;
                    table.short[first..first + (1 << (8 - length))]
                        .fill((length, symbols[position]));
                }
                code += 1;
                position += 1;
            }
            table.limits[usize::from(length)] = code << (16 - length);
            code <<= 1;
        }
        Some(table)
    }

    /// Longitud y símbolo del código al principio de `bits`.
    fn lookup(&self, bits: u16) -> Option<(u8, u8)> {
        let (length, symbol) = self.short[usize::from(bits >> 8)];
        if length > 0 {
            return Some((length, symbol));
        }
        (9..=16).find_map(|length| {
            let index = usize::from(length);
            if u32::from(bits) >= self.limits[index] {
                return None;
            }
            let position = i32::from(bits >> (16 - length)) + self.offsets[index];
            let symbol = self.symbols.get(usize::try_from(position).ok()?)?;
            Some((length, *symbol))
        })
    }
}

/// Bits de un tramo de datos comprimidos, hasta el siguiente marcador.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    /// Bits pendientes, alineados a la derecha.
    buffer: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8], at: usize) -> Self {
        Self {
            bytes,
            at,
            buffer: 0,
            count: 0,
        }
    }

    /// Siguiente byte de datos, o `None` al llegar a un marcador o al final.
    fn next_byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        if byte == 0xFF {
            if self.bytes.get(self.at + 1) != Some(&0) {
                return None;
            }
            self.at += 1;
        }
        self.at += 1;
        Some(byte)
    }

    fn fill(&mut self) {
        while self.count <= 56 {
            let Some(byte) = self.next_byte() else {
                break;
            };
            self.buffer = self.buffer << 8 | u64::from(byte);
            self.count += 8;
        }
    }

    /// Lee hasta 16 bits. Falla si el tramo se acaba antes.
    fn read(&mut self, bits: u8) -> Result<u32, PageFailure> {
        let bits = u32::from(bits);
        if self.count < bits {
            self.fill();
        }
        self.count = self.count.checked_sub(bits).ok_or_else(damaged)?;
        Ok((self.buffer >> self.count) as u32 & ((1 << bits) - 1))
    }

    fn symbol(&mut self, table: &Huffman) -> Result<u8, PageFailure> {
        if self.count < 16 {
            self.fill();
        }
        let ahead = if self.count >= 16 {
            self.buffer >> (self.count - 16)
        } else {
            self.buffer << (16 - self.count)
        };
        let (length, symbol) = table.lookup(ahead as u16).ok_or_else(damaged)?;
        self.count = self
            .count
            .checked_sub(u32::from(length))
            .ok_or_else(damaged)?;
        Ok(symbol)
    }

    /// Posición del marcador que cierra el tramo. Se admiten los bytes de
    /// relleno que añaden algunos codificadores, pero no datos sin leer.
    fn finish(mut self) -> Result<usize, PageFailure> {
        // Los bits que completan el último byte leído. Lo demás son bytes.
        self.count -= self.count % 8;
        loop {
            while self.count >= 8 {
                self.count -= 8;
                if !matches!((self.buffer >> self.count) as u8, 0 | 0xFF) {
                    return Err(damaged());
                }
            }
            self.count = 0;
            match self.next_byte() {
                Some(byte) => {
                    self.buffer = byte.into();
                    self.count = 8;
                }
                None => return Ok(self.at),
            }
        }
    }
}

/// Coeficientes que envía una pasada.
#[derive(Clone, Copy)]
enum Pass {
    /// Todos, de una vez.
    Sequential,
    DcFirst,
    DcRefinement,
    /// Banda de coeficientes, con el primero y el último.
    AcFirst(usize, usize),
    AcRefinement(usize, usize),
}

/// Componente de una pasada con las tablas que usa.
struct Selected<'a> {
    index: usize,
    /// Bloques de la componente en cada MCU de la pasada.
    horizontal: usize,
    vertical: usize,
    dc: Option<&'a Huffman>,
    ac: Option<&'a Huffman>,
}

/// Estado de una componente entre pasadas.
struct Progress {
    /// Bit más bajo recibido de cada coeficiente. `None` si no ha llegado.
    precision: [Option<u8>; COEFFICIENTS],
    /// Coeficientes distintos de cero de cada bloque, un bit por posición.
    /// Vacío si la imagen no es progresiva.
    nonzero: Vec<u64>,
    blocks_per_row: usize,
}

/// Pasadas de una imagen.
pub(crate) struct Scans {
    frame: Frame,
    largest_horizontal: usize,
    largest_vertical: usize,
    mcus_per_row: usize,
    mcu_rows: usize,
    progress: Vec<Progress>,
    count: usize,
    /// Lo que ocupa cada coeficiente en el decodificador.
    coefficient_bytes: usize,
}

impl Scans {
    pub(crate) fn new(frame: Frame, coefficient_bytes: usize) -> Self {
        let components = &frame.components;
        let largest_horizontal = components.iter().map(|c| c.horizontal).max().unwrap_or(1);
        let largest_vertical = components.iter().map(|c| c.vertical).max().unwrap_or(1);
        let mcus_per_row = usize::from(frame.width).div_ceil(8 * largest_horizontal);
        let mcu_rows = usize::from(frame.height).div_ceil(8 * largest_vertical);
        let progress = components
            .iter()
            .map(|component| {
                let blocks_per_row = mcus_per_row * component.horizontal;
                let blocks = blocks_per_row * mcu_rows * component.vertical;
                Progress {
                    precision: [None; COEFFICIENTS],
                    nonzero: vec![0; if frame.is_progressive { blocks } else { 0 }],
                    blocks_per_row,
                }
            })
            .collect();
        Self {
            largest_horizontal,
            largest_vertical,
            mcus_per_row,
            mcu_rows,
            progress,
            count: 0,
            coefficient_bytes,
            frame,
        }
    }

    /// Recorre la pasada con cabecera `header` cuyos datos empiezan en `at`.
    /// Devuelve la posición del marcador siguiente.
    pub(crate) fn read(
        &mut self,
        header: &[u8],
        bytes: &[u8],
        at: usize,
        tables: &Tables,
        coefficients_limit: usize,
    ) -> Result<usize, PageFailure> {
        self.count += 1;
        if self.count > MAX_SCANS {
            return Err(damaged());
        }
        let (selected, pass) = self.parse_header(header, tables)?;
        let is_partial = self.frame.is_progressive || selected.len() < self.frame.components.len();
        if is_partial && self.retained_bytes() > coefficients_limit {
            return Err(PageFailure::TooLarge);
        }

        let (columns, rows) = match selected.as_slice() {
            // Una componente sola no se entrelaza: la pasada solo recorre los
            // bloques que cubren la imagen, no los que completan la MCU.
            [only] => {
                let component = &self.frame.components[only.index];
                let blocks = |side: u16, sampling: usize, largest: usize| {
                    (usize::from(side) * sampling).div_ceil(largest).div_ceil(8)
                };
                (
                    blocks(
                        self.frame.width,
                        component.horizontal,
                        self.largest_horizontal,
                    ),
                    blocks(self.frame.height, component.vertical, self.largest_vertical),
                )
            }
            _ => (self.mcus_per_row, self.mcu_rows),
        };

        let mut bits = Bits::new(bytes, at);
        let mut end_of_band_run = 0;
        for mcu in 0..columns * rows {
            let interval = tables.restart_interval;
            if interval > 0 && mcu > 0 && mcu % interval == 0 {
                if end_of_band_run > 0 {
                    return Err(damaged());
                }
                let restart = 0xD0 + ((mcu / interval - 1) % 8) as u8;
                match next_marker(bytes, bits.finish()?) {
                    Some((marker, at)) if marker == restart => bits = Bits::new(bytes, at),
                    _ => return Err(damaged()),
                }
            }
            for component in &selected {
                let progress = &mut self.progress[component.index];
                for block in 0..component.vertical * component.horizontal {
                    if let Pass::Sequential = pass {
                        bits.sequential_block(component)?;
                        continue;
                    }
                    let row = mcu / columns * component.vertical + block / component.horizontal;
                    let column =
                        mcu % columns * component.horizontal + block % component.horizontal;
                    let nonzero = progress
                        .nonzero
                        .get_mut(row * progress.blocks_per_row + column)
                        .ok_or_else(damaged)?;
                    bits.progressive_block(component, pass, nonzero, &mut end_of_band_run)?;
                }
            }
        }
        if end_of_band_run > 0 {
            return Err(damaged());
        }
        bits.finish()
    }

    /// Comprueba que han llegado todos los coeficientes con toda su precisión.
    pub(crate) fn finish(&self) -> Result<(), PageFailure> {
        let is_complete = self
            .progress
            .iter()
            .all(|progress| progress.precision == [Some(0); COEFFICIENTS]);
        if is_complete { Ok(()) } else { Err(damaged()) }
    }

    /// Bytes de coeficientes que retiene el decodificador si la imagen no
    /// llega en una sola pasada.
    fn retained_bytes(&self) -> usize {
        let blocks_per_mcu: usize = self
            .frame
            .components
            .iter()
            .map(|component| component.horizontal * component.vertical)
            .sum();
        let coefficients = self.mcus_per_row * self.mcu_rows * blocks_per_mcu * COEFFICIENTS;
        coefficients * self.coefficient_bytes
    }

    /// Lee la cabecera de una pasada, comprueba que sigue a las anteriores y
    /// anota los coeficientes que trae.
    fn parse_header<'t>(
        &mut self,
        header: &[u8],
        tables: &'t Tables,
    ) -> Result<(Vec<Selected<'t>>, Pass), PageFailure> {
        let (&count, rest) = header.split_first().ok_or_else(damaged)?;
        let (selectors, parameters) = rest
            .split_at_checked(2 * usize::from(count))
            .ok_or_else(damaged)?;
        let &[start, end, approximation] = parameters else {
            return Err(damaged());
        };
        let (start, end) = (usize::from(start), usize::from(end));
        let (high, low) = (approximation >> 4, approximation & 0xF);

        let pass = if !self.frame.is_progressive {
            Pass::Sequential
        } else {
            match (start, high) {
                (0, _) if end != 0 => return Err(damaged()),
                (0, 0) => Pass::DcFirst,
                (0, _) => Pass::DcRefinement,
                _ if end < start || end >= COEFFICIENTS || count != 1 => return Err(damaged()),
                (_, 0) => Pass::AcFirst(start, end),
                _ => Pass::AcRefinement(start, end),
            }
        };
        let (needs_dc, needs_ac) = match pass {
            Pass::Sequential => (true, true),
            Pass::DcFirst => (true, false),
            Pass::DcRefinement => (false, false),
            Pass::AcFirst(..) | Pass::AcRefinement(..) => (false, true),
        };
        // Solo cuentan los parámetros de una imagen progresiva.
        let (band, previous, low) = match pass {
            Pass::Sequential => (0..=COEFFICIENTS - 1, None, 0),
            _ if high == 0 => (start..=end, None, low),
            _ if high == low + 1 => (start..=end, Some(high), low),
            _ => return Err(damaged()),
        };

        let table = |tables: &'t [Option<Huffman>; 4], index: u8, is_needed: bool| {
            let table = tables.get(usize::from(index)).and_then(Option::as_ref);
            if is_needed && table.is_none() {
                Err(damaged())
            } else {
                Ok(table)
            }
        };
        let mut selected = Vec::with_capacity(usize::from(count));
        for &[id, destinations] in selectors.as_chunks::<2>().0 {
            let index = self
                .frame
                .components
                .iter()
                .position(|component| component.id == id)
                .ok_or_else(damaged)?;
            for precision in &mut self.progress[index].precision[band.clone()] {
                // También rechaza una componente repetida en la pasada.
                if *precision != previous {
                    return Err(damaged());
                }
                *precision = Some(low);
            }
            let component = &self.frame.components[index];
            let is_alone = count == 1;
            selected.push(Selected {
                index,
                horizontal: if is_alone { 1 } else { component.horizontal },
                vertical: if is_alone { 1 } else { component.vertical },
                dc: table(&tables.dc, destinations >> 4, needs_dc)?,
                ac: table(&tables.ac, destinations & 0xF, needs_ac)?,
            });
        }
        let blocks: usize = selected
            .iter()
            .map(|component| component.horizontal * component.vertical)
            .sum();
        if selected.is_empty() || blocks > MAX_BLOCKS_PER_MCU {
            return Err(damaged());
        }
        Ok((selected, pass))
    }
}

/// Recorrido de los bloques.
impl Bits<'_> {
    fn sequential_block(&mut self, component: &Selected) -> Result<(), PageFailure> {
        self.dc_difference(component)?;
        let table = component.ac.ok_or_else(damaged)?;
        let mut position = 1;
        while position < COEFFICIENTS {
            let symbol = self.symbol(table)?;
            let (zeros, size) = (usize::from(symbol >> 4), symbol & 0xF);
            if size == 0 {
                if zeros < 15 {
                    break;
                }
                position += 16;
            } else {
                position += zeros;
                if position >= COEFFICIENTS {
                    return Err(damaged());
                }
                self.read(size)?;
                position += 1;
            }
        }
        Ok(())
    }

    fn dc_difference(&mut self, component: &Selected) -> Result<(), PageFailure> {
        let size = self.symbol(component.dc.ok_or_else(damaged)?)?;
        if size > 15 {
            return Err(damaged());
        }
        self.read(size).map(drop)
    }

    fn progressive_block(
        &mut self,
        component: &Selected,
        pass: Pass,
        nonzero: &mut u64,
        end_of_band_run: &mut u32,
    ) -> Result<(), PageFailure> {
        let (start, end) = match pass {
            Pass::DcFirst => return self.dc_difference(component),
            Pass::DcRefinement => return self.read(1).map(drop),
            Pass::AcFirst(start, end) | Pass::AcRefinement(start, end) => (start, end),
            Pass::Sequential => return Err(damaged()),
        };
        let is_refinement = matches!(pass, Pass::AcRefinement(..));
        let table = component.ac.ok_or_else(damaged)?;
        let mut position = start;
        while *end_of_band_run == 0 && position <= end {
            let symbol = self.symbol(table)?;
            let (mut zeros, size) = (symbol >> 4, symbol & 0xF);
            if size == 0 && zeros < 15 {
                *end_of_band_run = (1 << zeros) + self.read(zeros)?;
                break;
            }
            if is_refinement && size > 1 {
                return Err(damaged());
            }
            self.read(size)?;
            // Salta los ceros anteriores al coeficiente. En un refinamiento,
            // los que ya eran distintos de cero traen un bit y no cuentan.
            loop {
                if position > end {
                    if size == 0 {
                        break;
                    }
                    return Err(damaged());
                }
                if is_refinement && *nonzero >> position & 1 != 0 {
                    self.read(1)?;
                } else if zeros == 0 {
                    break;
                } else {
                    zeros -= 1;
                }
                position += 1;
            }
            if size > 0 {
                *nonzero |= 1 << position;
            }
            position += 1;
        }
        if *end_of_band_run > 0 {
            if is_refinement && position <= end {
                let band = u64::MAX >> (63 - end) & u64::MAX << position;
                for _ in 0..(*nonzero & band).count_ones() {
                    self.read(1)?;
                }
            }
            *end_of_band_run -= 1;
        }
        Ok(())
    }
}
