//! Minimal PNG decoder: zlib inflate, row filters, 8-bit RGB/grey/palette.
//!
//! Supports what the demo pages need: non-interlaced images with bit depth 8,
//! colour types 0/2/3/4/6, and a size cap that keeps the heap safe. CRC
//! values are skipped, tRNS is ignored (alpha is composited away by dropping
//! the channel).

use alloc::vec;
use alloc::vec::Vec;

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const MAX_PIXELS: usize = 262_144;
const MAX_INFLATE: usize = 4 * 1024 * 1024;

pub fn decode(data: &[u8]) -> Option<(usize, usize, Vec<(u8, u8, u8)>)> {
    if data.len() < 8 || data[..8] != SIGNATURE {
        return None;
    }
    let mut pos = 8usize;
    let mut width = 0usize;
    let mut height = 0usize;
    let mut depth = 0u8;
    let mut color = 0u8;
    let mut interlace = 0u8;
    let mut seen_header = false;
    let mut palette: Vec<(u8, u8, u8)> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();

    while pos + 8 <= data.len() {
        let length = be32(&data[pos..])? as usize;
        pos += 4;
        let kind = &data[pos..pos + 4];
        pos += 4;
        if pos + length + 4 > data.len() {
            return None;
        }
        let chunk = &data[pos..pos + length];
        pos += length + 4; // skip the CRC
        match kind {
            b"IHDR" => {
                if length < 13 {
                    return None;
                }
                width = be32(&chunk[0..])? as usize;
                height = be32(&chunk[4..])? as usize;
                depth = chunk[8];
                color = chunk[9];
                if chunk[10] != 0 || chunk[11] != 0 {
                    return None;
                }
                interlace = chunk[12];
                seen_header = true;
            }
            b"PLTE" => {
                let mut index = 0usize;
                while index + 3 <= chunk.len() {
                    palette.push((chunk[index], chunk[index + 1], chunk[index + 2]));
                    index += 3;
                }
            }
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
    }

    if !seen_header || width == 0 || height == 0 || depth != 8 || interlace != 0 {
        return None;
    }
    if width.saturating_mul(height) > MAX_PIXELS {
        return None;
    }
    let channels = match color {
        0 => 1, // grey
        2 => 3, // RGB
        3 => 1, // palette index
        4 => 2, // grey + alpha
        6 => 4, // RGBA
        _ => return None,
    };
    if color == 3 && palette.is_empty() {
        return None;
    }

    let raw = inflate_zlib(&idat)?;
    let stride = width * channels;
    if raw.len() < (stride + 1) * height {
        return None;
    }

    let mut pixels = Vec::with_capacity(width * height);
    let mut previous = vec![0u8; stride];
    let mut current = vec![0u8; stride];
    let mut offset = 0usize;
    for _row in 0..height {
        let filter = raw[offset];
        offset += 1;
        current.copy_from_slice(&raw[offset..offset + stride]);
        offset += stride;
        for index in 0..stride {
            let left = if index >= channels {
                current[index - channels]
            } else {
                0
            };
            let up = previous[index];
            let upper_left = if index >= channels {
                previous[index - channels]
            } else {
                0
            };
            let predictor = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => paeth(left, up, upper_left),
                _ => return None,
            };
            current[index] = current[index].wrapping_add(predictor);
        }
        for x in 0..width {
            let pixel = &current[x * channels..x * channels + channels];
            let rgb = match color {
                0 | 4 => (pixel[0], pixel[0], pixel[0]),
                2 | 6 => (pixel[0], pixel[1], pixel[2]),
                3 => *palette.get(pixel[0] as usize)?,
                _ => return None,
            };
            pixels.push(rgb);
        }
        core::mem::swap(&mut previous, &mut current);
    }
    Some((width, height, pixels))
}

fn be32(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 4 {
        return None;
    }
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let pa = (p - i16::from(a)).abs();
    let pb = (p - i16::from(b)).abs();
    let pc = (p - i16::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

// ---------------------------------------------------------------------------
// zlib / DEFLATE
// ---------------------------------------------------------------------------

fn inflate_zlib(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 6 {
        return None;
    }
    let cmf = data[0];
    if cmf & 0x0f != 8 {
        return None;
    }
    inflate(&data[2..])
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            pos: 0,
            buffer: 0,
            count: 0,
        }
    }

    fn take(&mut self, need: u32) -> Option<u32> {
        if need == 0 {
            return Some(0);
        }
        let mut value = self.buffer;
        while self.count < need {
            if self.pos >= self.data.len() {
                return None;
            }
            value |= u32::from(self.data[self.pos]) << self.count;
            self.pos += 1;
            self.count += 8;
        }
        self.buffer = value >> need;
        self.count -= need;
        Some(value & ((1u32 << need) - 1))
    }

    fn align(&mut self) {
        self.buffer = 0;
        self.count = 0;
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn build(lengths: &[u8]) -> Option<Huffman> {
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length as usize > 15 {
                return None;
            }
            counts[length as usize] += 1;
        }
        counts[0] = 0;
        let mut left = 1i32;
        for count in counts.iter().skip(1) {
            left = (left << 1) - i32::from(*count);
            if left < 0 {
                return None;
            }
        }
        let mut offsets = [0u16; 16];
        for length in 1..15 {
            offsets[length + 1] = offsets[length] + counts[length];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let slot = offsets[length as usize] as usize;
                if slot >= symbols.len() {
                    return None;
                }
                symbols[slot] = symbol as u16;
                offsets[length as usize] += 1;
            }
        }
        Some(Huffman { counts, symbols })
    }

    fn decode(&self, bits: &mut Bits) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for length in 1..16 {
            code |= bits.take(1)? as i32;
            let count = i32::from(self.counts[length]);
            if code - count < first {
                let slot = index + (code - first);
                if slot < 0 {
                    return None;
                }
                return self.symbols.get(slot as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn fixed_tables() -> (Huffman, Huffman) {
    let mut literal_lengths = [0u8; 288];
    for (symbol, length) in literal_lengths.iter_mut().enumerate() {
        *length = match symbol {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let distance_lengths = [5u8; 30];
    (
        Huffman::build(&literal_lengths).expect("fixed literal table"),
        Huffman::build(&distance_lengths).expect("fixed distance table"),
    )
}

fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut bits = Bits::new(data);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1)?;
        let kind = bits.take(2)?;
        match kind {
            0 => {
                bits.align();
                let length = bits.take(16)? as usize;
                let complement = bits.take(16)?;
                if (length as u32) != (!complement & 0xffff) {
                    return None;
                }
                for _ in 0..length {
                    out.push(bits.take(8)? as u8);
                    if out.len() > MAX_INFLATE {
                        return None;
                    }
                }
            }
            1 => {
                let (literals, distances) = fixed_tables();
                inflate_block(&mut bits, &literals, &distances, &mut out)?;
            }
            2 => {
                let (literals, distances) = dynamic_tables(&mut bits)?;
                inflate_block(&mut bits, &literals, &distances, &mut out)?;
            }
            _ => return None,
        }
        if out.len() > MAX_INFLATE {
            return None;
        }
        if last == 1 {
            break;
        }
    }
    Some(out)
}

fn inflate_block(
    bits: &mut Bits,
    literals: &Huffman,
    distances: &Huffman,
    out: &mut Vec<u8>,
) -> Option<()> {
    loop {
        let symbol = literals.decode(bits)?;
        if symbol < 256 {
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Some(());
        } else {
            let index = (symbol - 257) as usize;
            if index >= LENGTH_BASE.len() {
                return None;
            }
            let extra = bits.take(u32::from(LENGTH_EXTRA[index]))? as usize;
            let length = LENGTH_BASE[index] as usize + extra;
            let distance_symbol = distances.decode(bits)? as usize;
            if distance_symbol >= DIST_BASE.len() {
                return None;
            }
            let extra = bits.take(u32::from(DIST_EXTRA[distance_symbol]))? as usize;
            let distance = DIST_BASE[distance_symbol] as usize + extra;
            if distance == 0 || distance > out.len() {
                return None;
            }
            for _ in 0..length {
                let byte = out[out.len() - distance];
                out.push(byte);
            }
        }
        if out.len() > MAX_INFLATE {
            return None;
        }
    }
}

fn dynamic_tables(bits: &mut Bits) -> Option<(Huffman, Huffman)> {
    let literal_count = bits.take(5)? as usize + 257;
    let distance_count = bits.take(5)? as usize + 1;
    let code_count = bits.take(4)? as usize + 4;
    if literal_count > 286 || distance_count > 30 {
        return None;
    }
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut code_lengths = [0u8; 19];
    for index in 0..code_count {
        code_lengths[ORDER[index]] = bits.take(3)? as u8;
    }
    let code_table = Huffman::build(&code_lengths)?;

    let total = literal_count + distance_count;
    let mut lengths = vec![0u8; total];
    let mut index = 0usize;
    while index < total {
        let symbol = code_table.decode(bits)?;
        match symbol {
            0..=15 => {
                lengths[index] = symbol as u8;
                index += 1;
            }
            16 => {
                if index == 0 {
                    return None;
                }
                let repeat = 3 + bits.take(2)? as usize;
                let value = lengths[index - 1];
                for _ in 0..repeat {
                    if index >= total {
                        return None;
                    }
                    lengths[index] = value;
                    index += 1;
                }
            }
            17 => {
                let repeat = 3 + bits.take(3)? as usize;
                if index + repeat > total {
                    return None;
                }
                index += repeat;
            }
            18 => {
                let repeat = 11 + bits.take(7)? as usize;
                if index + repeat > total {
                    return None;
                }
                index += repeat;
            }
            _ => return None,
        }
    }
    // A distance table may be empty; DEFLATE allows a single zero code.
    let literals = Huffman::build(&lengths[..literal_count])?;
    let distance_lengths = &lengths[literal_count..];
    let distances = if distance_lengths.iter().all(|&length| length == 0) {
        Huffman::build(&[5u8; 30])?
    } else {
        Huffman::build(distance_lengths)?
    };
    Some((literals, distances))
}
