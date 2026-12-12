//! Baseline sequential JPEG, Plan 9's `jpg/jpg`: Huffman entropy coding,
//! 8x8 DCT and YCbCr colour.  The encoder writes 4:4:4 JFIF at quality
//! 90 with the standard tables.

use crate::pixel::{Image, Rgba};

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
    20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58,
    59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const LUMA_QUANT: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69,
    56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81,
    104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const CHROMA_QUANT: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99,
    99, 47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];

const AC_LUMA_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
    0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52,
    0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25,
    0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
    0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64,
    0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
    0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
    0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3,
    0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8,
    0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];

const AC_CHROMA_VALUES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
    0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33,
    0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18,
    0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44,
    0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
    0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
    0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
    0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
    0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca,
    0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
    0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
];

#[derive(Clone, Debug)]
struct Huffman {
    entries: Vec<(u16, u8, u8)>,
    max_length: u8,
}

impl Huffman {
    fn from_bits(bits: &[u8; 16], values: &[u8]) -> Self {
        let mut entries = Vec::new();
        let mut code = 0u16;
        let mut index = 0usize;
        for (length_index, count) in bits.iter().enumerate() {
            let length = (length_index + 1) as u8;
            for _ in 0..*count {
                if let Some(symbol) = values.get(index) {
                    entries.push((code, length, *symbol));
                }
                code += 1;
                index += 1;
            }
            code <<= 1;
        }
        let max_length = bits.iter().rposition(|count| *count > 0).map_or(0, |index| index as u8 + 1);
        Self { entries, max_length }
    }

    fn decode(&self, bits: &mut BitReader<'_>) -> Result<u8, String> {
        let mut code = 0u16;
        for length in 1..=self.max_length {
            code = (code << 1) | bits.read(1)? as u16;
            if let Some((_, _, symbol)) =
                self.entries.iter().find(|(value, len, _)| *len == length && *value == code)
            {
                return Ok(*symbol);
            }
        }
        Err("bad JPEG Huffman code".into())
    }

    fn encode(&self, writer: &mut BitWriter, symbol: u8) -> Result<(), String> {
        if let Some((code, length, _)) =
            self.entries.iter().find(|(_, _, value)| *value == symbol)
        {
            writer.write(*code as u32, *length);
            Ok(())
        } else {
            Err(format!("JPEG symbol {symbol:#x} has no code"))
        }
    }
}

#[derive(Clone, Debug)]
struct Component {
    id: u8,
    h: u8,
    v: u8,
    quant: usize,
    dc_table: usize,
    ac_table: usize,
}

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 2 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err("not a JPEG file".into());
    }
    let mut pos = 2;
    let mut quant = [[1u16; 64]; 4];
    let mut components: Vec<Component> = Vec::new();
    let mut dc_tables: [Option<Huffman>; 4] = [None, None, None, None];
    let mut ac_tables: [Option<Huffman>; 4] = [None, None, None, None];
    let mut width = 0u32;
    let mut height = 0u32;
    let mut restart_interval = 0u32;
    let mut entropy = None;
    while pos + 1 < data.len() {
        if data[pos] != 0xFF {
            return Err("JPEG marker expected".into());
        }
        let mut marker = data[pos + 1];
        pos += 2;
        while marker == 0xFF {
            marker = *data.get(pos).ok_or("truncated JPEG")?;
            pos += 1;
        }
        match marker {
            0xD8 | 0xD9 => {}
            0xDB => {
                let length = segment_length(data, pos)?;
                let end = pos + length;
                let mut at = pos + 2;
                while at < end {
                    let pq = data[at] >> 4;
                    let tq = (data[at] & 0x0F) as usize;
                    at += 1;
                    if tq >= 4 {
                        return Err("bad JPEG quant table".into());
                    }
                    for slot in &mut quant[tq] {
                        let value = if pq == 0 {
                            let value = *data.get(at).ok_or("truncated DQT")? as u16;
                            at += 1;
                            value
                        } else {
                            let value = u16::from_be_bytes([
                                *data.get(at).ok_or("truncated DQT")?,
                                *data.get(at + 1).ok_or("truncated DQT")?,
                            ]);
                            at += 2;
                            value
                        };
                        *slot = value.max(1);
                    }
                }
                pos = end;
            }
            0xC0 | 0xC1 => {
                let length = segment_length(data, pos)?;
                let end = pos + length;
                let precision = data[pos + 2];
                height = u16::from_be_bytes([data[pos + 3], data[pos + 4]]) as u32;
                width = u16::from_be_bytes([data[pos + 5], data[pos + 6]]) as u32;
                let count = data[pos + 7] as usize;
                if precision != 8 || count == 0 || count > 4 {
                    return Err("unsupported JPEG frame".into());
                }
                components.clear();
                let mut at = pos + 8;
                for _ in 0..count {
                    let id = data[at];
                    let hv = data[at + 1];
                    components.push(Component {
                        id,
                        h: hv >> 4,
                        v: hv & 0x0F,
                        quant: data[at + 2] as usize,
                        dc_table: 0,
                        ac_table: 0,
                    });
                    at += 3;
                }
                pos = end;
            }
            0xC2 | 0xC3 | 0xC5 | 0xC6 | 0xC7 | 0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF => {
                return Err("progressive or lossless JPEG is not supported".into());
            }
            0xC4 => {
                let length = segment_length(data, pos)?;
                let end = pos + length;
                let mut at = pos + 2;
                while at < end {
                    let class = data[at] >> 4;
                    let id = (data[at] & 0x0F) as usize;
                    at += 1;
                    if id >= 4 {
                        return Err("bad JPEG Huffman table id".into());
                    }
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(data.get(at..at + 16).ok_or("truncated DHT")?);
                    at += 16;
                    let total: usize = counts.iter().map(|count| *count as usize).sum();
                    let values = data.get(at..at + total).ok_or("truncated DHT values")?;
                    at += total;
                    let table = Huffman::from_bits(&counts, values);
                    if class == 0 {
                        dc_tables[id] = Some(table);
                    } else {
                        ac_tables[id] = Some(table);
                    }
                }
                pos = end;
            }
            0xDD => {
                let length = segment_length(data, pos)?;
                restart_interval = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as u32;
                pos += length;
            }
            0xDA => {
                let _length = segment_length(data, pos)?;
                let count = data[pos + 2] as usize;
                let mut at = pos + 3;
                for _ in 0..count {
                    let id = data[at];
                    let tables = data[at + 1];
                    if let Some(component) = components.iter_mut().find(|component| component.id == id)
                    {
                        component.dc_table = (tables >> 4) as usize;
                        component.ac_table = (tables & 0x0F) as usize;
                    }
                    at += 2;
                }
                entropy = Some(at + 3);
                break;
            }
            _ => {
                let length = segment_length(data, pos)?;
                pos += length;
            }
        }
    }
    let entropy = entropy.ok_or("JPEG has no scan")?;
    if width == 0 || height == 0 || components.is_empty() {
        return Err("JPEG has no frame header".into());
    }
    let max_h = components.iter().map(|component| component.h).max().unwrap_or(1).max(1);
    let max_v = components.iter().map(|component| component.v).max().unwrap_or(1).max(1);
    let mcu_w = 8 * max_h as u32;
    let mcu_h = 8 * max_v as u32;
    let mcus_x = width.div_ceil(mcu_w);
    let mcus_y = height.div_ceil(mcu_h);
    let mut planes: Vec<Vec<u8>> = components
        .iter()
        .map(|component| {
            vec![128u8; (mcus_x * component.h as u32 * 8 * mcus_y * component.v as u32 * 8) as usize]
        })
        .collect();
    let plane_w: Vec<usize> =
        components.iter().map(|component| (mcus_x * component.h as u32 * 8) as usize).collect();
    let mut bits = BitReader { data, pos: entropy, accumulator: 0, count: 0 };
    let mut predictors = vec![0i32; components.len()];
    let mut mcu_index = 0u32;
    for mcu_y in 0..mcus_y {
        for mcu_x in 0..mcus_x {
            if restart_interval > 0 && mcu_index > 0 && mcu_index.is_multiple_of(restart_interval) {
                bits.restart()?;
                predictors.fill(0);
            }
            for (component_index, component) in components.iter().enumerate() {
                let dc_table =
                    dc_tables[component.dc_table].as_ref().ok_or("JPEG missing DC table")?;
                let ac_table =
                    ac_tables[component.ac_table].as_ref().ok_or("JPEG missing AC table")?;
                for block_y in 0..component.v {
                    for block_x in 0..component.h {
                        let mut coefficients = [0i32; 64];
                        let dc = dc_table.decode(&mut bits)?;
                        let difference = extend(bits.read(dc)?, dc);
                        predictors[component_index] += difference;
                        coefficients[0] = predictors[component_index];
                        let mut index = 1usize;
                        while index < 64 {
                            let symbol = ac_table.decode(&mut bits)?;
                            let run = (symbol >> 4) as usize;
                            let size = symbol & 0x0F;
                            if size == 0 {
                                if run == 15 {
                                    index += 16;
                                    continue;
                                }
                                break;
                            }
                            index += run;
                            if index >= 64 {
                                break;
                            }
                            let value = extend(bits.read(size)?, size);
                            coefficients[ZIGZAG[index]] = value;
                            index += 1;
                        }
                        let mut samples = [0u8; 64];
                        idct(&coefficients, &quant[component.quant], &mut samples);
                        let pw = plane_w[component_index];
                        let origin_x =
                            (mcu_x * component.h as u32 + block_x as u32) as usize * 8;
                        let origin_y =
                            (mcu_y * component.v as u32 + block_y as u32) as usize * 8;
                        for y in 0..8 {
                            for x in 0..8 {
                                let at = (origin_y + y) * pw + origin_x + x;
                                if at < planes[component_index].len() {
                                    planes[component_index][at] = samples[y * 8 + x];
                                }
                            }
                        }
                    }
                }
            }
            mcu_index += 1;
        }
    }
    let mut image = Image::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let sample = |component_index: usize| -> f32 {
                let component = &components[component_index];
                let sx = (x as usize * component.h as usize / max_h as usize)
                    .min(plane_w[component_index] - 1);
                let sy = (y as usize * component.v as usize / max_v as usize)
                    .min(planes[component_index].len() / plane_w[component_index] - 1);
                planes[component_index][sy * plane_w[component_index] + sx] as f32
            };
            let pixel = if components.len() >= 3 {
                let luma = sample(0);
                let cb = sample(1) - 128.0;
                let cr = sample(2) - 128.0;
                let r = luma + 1.402 * cr;
                let g = luma - 0.344_136 * cb - 0.714_136 * cr;
                let b = luma + 1.772 * cb;
                Rgba::new(clamp(r), clamp(g), clamp(b))
            } else {
                let value = clamp(sample(0));
                Rgba::new(value, value, value)
            };
            image.set(x, y, pixel);
        }
    }
    Ok(image)
}

fn clamp(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

fn segment_length(data: &[u8], pos: usize) -> Result<usize, String> {
    if pos + 2 > data.len() {
        return Err("truncated JPEG segment".into());
    }
    let length = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
    if length < 2 || pos + length > data.len() {
        return Err("bad JPEG segment length".into());
    }
    Ok(length)
}

fn extend(bits: u32, size: u8) -> i32 {
    if size == 0 {
        return 0;
    }
    let threshold = 1u32 << (size - 1);
    if bits < threshold { bits as i32 - ((1i32 << size) - 1) } else { bits as i32 }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    accumulator: u32,
    count: u8,
}

impl<'a> BitReader<'a> {
    fn fill(&mut self) -> Result<(), String> {
        if self.pos >= self.data.len() {
            return Err("truncated JPEG entropy data".into());
        }
        let byte = self.data[self.pos];
        self.pos += 1;
        if byte == 0xFF {
            let next = *self.data.get(self.pos).ok_or("truncated JPEG entropy data")?;
            if next == 0x00 {
                self.pos += 1;
            } else {
                return Err(format!("unexpected JPEG marker {next:#x} in scan"));
            }
        }
        if self.count > 24 {
            return Err("JPEG bit accumulator overflow".into());
        }
        self.accumulator = (self.accumulator << 8) | byte as u32;
        self.count += 8;
        Ok(())
    }

    fn read(&mut self, width: u8) -> Result<u32, String> {
        while self.count < width {
            self.fill()?;
        }
        let shift = self.count - width;
        let value = (self.accumulator >> shift) & ((1u32 << width) - 1);
        self.count -= width;
        Ok(value)
    }

    fn restart(&mut self) -> Result<(), String> {
        self.count = 0;
        self.accumulator = 0;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return Ok(());
            }
            self.pos += 1;
        }
        Err("JPEG restart marker missing".into())
    }
}

fn cosine_table() -> [[f32; 8]; 8] {
    let mut table = [[0.0f32; 8]; 8];
    for (u, row) in table.iter_mut().enumerate() {
        for (x, value) in row.iter_mut().enumerate() {
            *value = (((2 * x + 1) as f32) * u as f32 * std::f32::consts::PI / 16.0).cos();
        }
    }
    table
}

fn idct(coefficients: &[i32; 64], quant: &[u16; 64], out: &mut [u8; 64]) {
    let cos = cosine_table();
    let mut dequantized = [0f32; 64];
    for zigzag_index in 0..64 {
        let natural = ZIGZAG[zigzag_index];
        dequantized[natural] = coefficients[natural] as f32 * quant[zigzag_index] as f32;
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0f32;
            for v in 0..8 {
                let cv = if v == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
                for u in 0..8 {
                    let cu = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
                    sum += cu
                        * cv
                        * dequantized[v * 8 + u]
                        * cos[u][x]
                        * cos[v][y];
                }
            }
            out[y * 8 + x] = clamp(0.25 * sum + 128.0);
        }
    }
}

fn fdct(samples: &[f32; 64], out: &mut [f32; 64]) {
    let cos = cosine_table();
    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0f32;
            for y in 0..8 {
                for x in 0..8 {
                    sum += samples[y * 8 + x] * cos[u][x] * cos[v][y];
                }
            }
            let cu = if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            let cv = if v == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            out[v * 8 + u] = 0.25 * cu * cv * sum;
        }
    }
}

struct BitWriter {
    out: Vec<u8>,
    accumulator: u32,
    count: u8,
}

impl BitWriter {
    fn new() -> Self {
        Self { out: Vec::new(), accumulator: 0, count: 0 }
    }

    fn write(&mut self, bits: u32, width: u8) {
        self.accumulator = (self.accumulator << width) | (bits & ((1u32 << width) - 1));
        self.count += width;
        while self.count >= 8 {
            let byte = (self.accumulator >> (self.count - 8)) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            let byte = (self.accumulator << (8 - self.count)) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
        self.out
    }
}

fn scaled_quant(base: &[u8; 64], quality: u32) -> [u16; 64] {
    let quality = quality.clamp(1, 100);
    let scale = if quality < 50 { 5000 / quality } else { 200 - 2 * quality };
    let mut table = [0u16; 64];
    for index in 0..64 {
        table[index] = (((base[index] as u32 * scale + 50) / 100).clamp(1, 255)) as u16;
    }
    table
}

pub fn encode(image: &Image) -> Vec<u8> {
    let quality = 90;
    let luma_quant = scaled_quant(&LUMA_QUANT, quality);
    let chroma_quant = scaled_quant(&CHROMA_QUANT, quality);
    let dc_luma = Huffman::from_bits(&DC_LUMA_BITS, &DC_VALUES);
    let dc_chroma = Huffman::from_bits(&DC_CHROMA_BITS, &DC_VALUES);
    let ac_luma = Huffman::from_bits(&AC_LUMA_BITS, &AC_LUMA_VALUES);
    let ac_chroma = Huffman::from_bits(&AC_CHROMA_BITS, &AC_CHROMA_VALUES);
    let mut out = Vec::new();
    out.extend_from_slice(&[0xFF, 0xD8]);
    out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x10]);
    out.extend_from_slice(b"JFIF\0");
    out.extend_from_slice(&[1, 1, 0, 0, 1, 0, 1, 0, 0]);
    write_dqt(&mut out, 0, &luma_quant);
    write_dqt(&mut out, 1, &chroma_quant);
    write_sof(&mut out, image.width as u16, image.height as u16);
    write_dht(&mut out, 0x00, &DC_LUMA_BITS, &DC_VALUES);
    write_dht(&mut out, 0x10, &AC_LUMA_BITS, &AC_LUMA_VALUES);
    write_dht(&mut out, 0x01, &DC_CHROMA_BITS, &DC_VALUES);
    write_dht(&mut out, 0x11, &AC_CHROMA_BITS, &AC_CHROMA_VALUES);
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x0C, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
    let width = image.width as usize;
    let height = image.height as usize;
    let mut luma = [0f32; 64];
    let mut cb = [0f32; 64];
    let mut cr = [0f32; 64];
    let mut predictors = [0i32; 3];
    let mut writer = BitWriter::new();
    let blocks_x = width.div_ceil(8);
    let blocks_y = height.div_ceil(8);
    for block_y in 0..blocks_y {
        for block_x in 0..blocks_x {
            for y in 0..8 {
                for x in 0..8 {
                    let px = (block_x * 8 + x).min(width - 1);
                    let py = (block_y * 8 + y).min(height - 1);
                    let pixel = image.pixel(px as u32, py as u32);
                    let r = pixel.r as f32;
                    let g = pixel.g as f32;
                    let b = pixel.b as f32;
                    luma[y * 8 + x] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    cb[y * 8 + x] = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
                    cr[y * 8 + x] = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
                }
            }
            encode_block(&mut writer, &luma, &luma_quant, &dc_luma, &ac_luma, &mut predictors[0]);
            encode_block(&mut writer, &cb, &chroma_quant, &dc_chroma, &ac_chroma, &mut predictors[1]);
            encode_block(&mut writer, &cr, &chroma_quant, &dc_chroma, &ac_chroma, &mut predictors[2]);
        }
    }
    out.extend_from_slice(&writer.finish());
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

fn write_dqt(out: &mut Vec<u8>, id: u8, table: &[u16; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id]);
    for value in table.iter().take(64) {
        out.push((*value).min(255) as u8);
    }
}

fn write_sof(out: &mut Vec<u8>, width: u16, height: u16) {
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 17, 8]);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
}

fn write_dht(out: &mut Vec<u8>, class_id: u8, bits: &[u8; 16], values: &[u8]) {
    let length = 2 + 1 + 16 + values.len();
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&(length as u16).to_be_bytes());
    out.push(class_id);
    out.extend_from_slice(bits);
    out.extend_from_slice(values);
}

fn encode_block(
    writer: &mut BitWriter,
    samples: &[f32; 64],
    quant: &[u16; 64],
    dc: &Huffman,
    ac: &Huffman,
    predictor: &mut i32,
) {
    let mut coefficients = [0f32; 64];
    fdct(samples, &mut coefficients);
    let mut quantized = [0i32; 64];
    for zigzag_index in 0..64 {
        let natural = ZIGZAG[zigzag_index];
        quantized[natural] =
            (coefficients[natural] / quant[zigzag_index] as f32).round() as i32;
    }
    let difference = quantized[0] - *predictor;
    *predictor = quantized[0];
    write_value(writer, dc, difference);
    let mut run = 0usize;
    for zigzag_index in 1..64 {
        let value = quantized[ZIGZAG[zigzag_index]];
        if value == 0 {
            run += 1;
            continue;
        }
        while run > 15 {
            let _ = ac.encode(writer, 0xF0);
            run -= 16;
        }
        let size = bit_size(value);
        let _ = ac.encode(writer, ((run as u8) << 4) | size);
        writer.write(amplitude(value, size), size);
        run = 0;
    }
    if run > 0 {
        let _ = ac.encode(writer, 0x00);
    }
}

fn write_value(writer: &mut BitWriter, table: &Huffman, value: i32) {
    let size = bit_size(value);
    let _ = table.encode(writer, size);
    writer.write(amplitude(value, size), size);
}

fn bit_size(value: i32) -> u8 {
    let mut magnitude = value.unsigned_abs();
    let mut size = 0u8;
    while magnitude > 0 {
        size += 1;
        magnitude >>= 1;
    }
    size
}

fn amplitude(value: i32, size: u8) -> u32 {
    if size == 0 {
        return 0;
    }
    if value < 0 {
        ((1i32 << size) - 1 + value) as u32
    } else {
        value as u32
    }
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    #[test]
    fn baseline_round_trip_is_close() {
        let mut image = Image::new(24, 16);
        for y in 0..16 {
            for x in 0..24 {
                image.set(x, y, Rgba::new((x * 10) as u8, (y * 12) as u8, 128));
            }
        }
        let jpeg = encode(&image);
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        assert_eq!(&jpeg[jpeg.len() - 2..], &[0xFF, 0xD9]);
        let decoded = decode(&jpeg).unwrap();
        assert_eq!((decoded.width, decoded.height), (24, 16));
        let mut total = 0u64;
        for (a, b) in image.pixels.iter().zip(&decoded.pixels) {
            total += a.r.abs_diff(b.r) as u64;
            total += a.g.abs_diff(b.g) as u64;
            total += a.b.abs_diff(b.b) as u64;
        }
        let mean = total as f64 / (24.0 * 16.0 * 3.0);
        assert!(mean < 12.0, "mean error {mean}");
    }

    #[test]
    fn small_images_pad_to_the_mcu() {
        let image = Image::filled(1, 1, Rgba::new(200, 100, 50));
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq_size(&decoded);
        let pixel = decoded.pixel(0, 0);
        assert!(pixel.r > 170 && pixel.g > 70 && pixel.b > 20);
    }

    fn assert_eq_size(decoded: &Image) {
        assert_eq!((decoded.width, decoded.height), (1, 1));
    }

    #[test]
    fn rejects_non_jpeg_and_progressive() {
        assert!(decode(b"P6").is_err());
        assert!(decode(&[0xFF, 0xD8, 0xFF, 0xC2, 0x00, 0x02]).is_err());
    }
}
