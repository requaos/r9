//! A safe GGUF v2/v3 reader: header, metadata, tensor table,
//! dequantization and block dot products.
//!
//! Every count and length is checked against the bytes that remain before
//! it is used, so a truncated or hostile file is an error, never an index
//! panic or a huge allocation.  The formats the engine accepts are `F32`,
//! `F16`, `Q8_0`, `Q4_0` and `Q4_K`, with the block layouts llama.cpp
//! defines.  The block dot products are the scalar reference the SIMD
//! backends must reproduce.

use std::collections::HashSet;
use std::fmt;

/// `GGUF` in little-endian order.
pub const GGUF_MAGIC: u32 = 0x4655_4747;
/// The default alignment of the tensor data section.
pub const GGUF_DEFAULT_ALIGNMENT: u64 = 32;
/// The largest array a file may declare, in elements.
pub const MAX_ARRAY_LEN: u64 = 1 << 26;
/// The largest tensor table a file may declare.
pub const MAX_TENSOR_COUNT: u64 = 1 << 20;
/// The largest metadata table a file may declare.
pub const MAX_METADATA_COUNT: u64 = 1 << 20;
/// The largest number of elements one tensor may declare.
pub const MAX_TENSOR_ELEMENTS: u64 = 1 << 31;

/// Every refusal the GGUF reader reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GgufError {
    /// The first four bytes are not `GGUF`.
    BadMagic,
    /// The version is neither 2 nor 3.
    UnsupportedVersion(u32),
    /// A read or length reaches past the file.
    Truncated,
    /// A count or byte length overflows the host's `usize`.
    Overflow,
    /// A metadata string is not UTF-8.
    BadString,
    /// A metadata value type is outside the format's set.
    UnknownValueType(u32),
    /// A tensor type is not one this engine dequantizes.
    UnsupportedTensorType(u32),
    /// The declared alignment is not a small power of two.
    BadAlignment(u64),
    /// An array declares more elements than the cap.
    ArrayTooLarge(u64),
    /// A table declares more rows than the cap.
    TableTooLarge(&'static str),
    /// A tensor's dims, offset or byte size do not fit its data section.
    BadTensor(&'static str),
    /// A tensor has more dimensions than the format's four.
    TooManyDims(u32),
    /// The metadata record does not match the tensor table.
    BadMetadata(&'static str),
    /// A dequantizer was handed the wrong number of bytes or elements.
    BadDequant(&'static str),
}

impl fmt::Display for GgufError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GgufError::BadMagic => f.write_str("gguf: bad magic"),
            GgufError::UnsupportedVersion(v) => write!(f, "gguf: unsupported version {v}"),
            GgufError::Truncated => f.write_str("gguf: truncated"),
            GgufError::Overflow => f.write_str("gguf: length overflow"),
            GgufError::BadString => f.write_str("gguf: metadata string is not UTF-8"),
            GgufError::UnknownValueType(t) => write!(f, "gguf: unknown metadata type {t}"),
            GgufError::UnsupportedTensorType(t) => write!(f, "gguf: unsupported tensor type {t}"),
            GgufError::BadAlignment(a) => write!(f, "gguf: bad alignment {a}"),
            GgufError::ArrayTooLarge(n) => write!(f, "gguf: array of {n} elements is too large"),
            GgufError::TableTooLarge(what) => write!(f, "gguf: {what} table is too large"),
            GgufError::BadTensor(why) => write!(f, "gguf: bad tensor: {why}"),
            GgufError::TooManyDims(n) => write!(f, "gguf: tensor has {n} dimensions"),
            GgufError::BadMetadata(why) => write!(f, "gguf: bad metadata: {why}"),
            GgufError::BadDequant(why) => write!(f, "gguf: bad dequant input: {why}"),
        }
    }
}

impl std::error::Error for GgufError {}

/// The GGUF metadata value tags.
pub mod value_type {
    /// `uint8`.
    pub const UINT8: u32 = 0;
    /// `int8`.
    pub const INT8: u32 = 1;
    /// `uint16`.
    pub const UINT16: u32 = 2;
    /// `int16`.
    pub const INT16: u32 = 3;
    /// `uint32`.
    pub const UINT32: u32 = 4;
    /// `int32`.
    pub const INT32: u32 = 5;
    /// `float32`.
    pub const FLOAT32: u32 = 6;
    /// `bool`.
    pub const BOOL: u32 = 7;
    /// `string`.
    pub const STRING: u32 = 8;
    /// `array`.
    pub const ARRAY: u32 = 9;
    /// `uint64`.
    pub const UINT64: u32 = 10;
    /// `int64`.
    pub const INT64: u32 = 11;
    /// `float64`.
    pub const FLOAT64: u32 = 12;
}

/// One decoded metadata value.
#[derive(Clone, Debug, PartialEq)]
pub enum MetaValue {
    /// An unsigned 8-bit value.
    U8(u8),
    /// A signed 8-bit value.
    I8(i8),
    /// An unsigned 16-bit value.
    U16(u16),
    /// A signed 16-bit value.
    I16(i16),
    /// An unsigned 32-bit value.
    U32(u32),
    /// A signed 32-bit value.
    I32(i32),
    /// A 32-bit float.
    F32(f32),
    /// A boolean.
    Bool(bool),
    /// A UTF-8 string.
    String(String),
    /// A typed array.
    Array(MetaArray),
    /// An unsigned 64-bit value.
    U64(u64),
    /// A signed 64-bit value.
    I64(i64),
    /// A 64-bit float.
    F64(f64),
}

impl MetaValue {
    /// The value as an unsigned integer, when it is a non-negative one.
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            MetaValue::U8(v) => Some(u64::from(v)),
            MetaValue::U16(v) => Some(u64::from(v)),
            MetaValue::U32(v) => Some(u64::from(v)),
            MetaValue::U64(v) => Some(v),
            MetaValue::I8(v) => u64::try_from(v).ok(),
            MetaValue::I16(v) => u64::try_from(v).ok(),
            MetaValue::I32(v) => u64::try_from(v).ok(),
            MetaValue::I64(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }

    /// The value as a signed integer.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            MetaValue::U8(v) => Some(i64::from(v)),
            MetaValue::U16(v) => Some(i64::from(v)),
            MetaValue::U32(v) => Some(i64::from(v)),
            MetaValue::U64(v) => i64::try_from(v).ok(),
            MetaValue::I8(v) => Some(i64::from(v)),
            MetaValue::I16(v) => Some(i64::from(v)),
            MetaValue::I32(v) => Some(i64::from(v)),
            MetaValue::I64(v) => Some(v),
            _ => None,
        }
    }

    /// The value as a float, widening an integer when one is stored.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            MetaValue::F32(v) => Some(f64::from(v)),
            MetaValue::F64(v) => Some(v),
            _ => self.as_u64().map(|v| v as f64),
        }
    }

    /// The value as a boolean.
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            MetaValue::Bool(v) => Some(v),
            _ => None,
        }
    }

    /// The value as a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            MetaValue::String(v) => Some(v),
            _ => None,
        }
    }

    /// The value as an array.
    pub fn as_array(&self) -> Option<&MetaArray> {
        match self {
            MetaValue::Array(v) => Some(v),
            _ => None,
        }
    }
}

/// A typed metadata array.
#[derive(Clone, Debug, PartialEq)]
pub struct MetaArray {
    /// The element type tag.
    pub elem_type: u32,
    /// The elements.
    pub values: Vec<MetaValue>,
}

impl MetaArray {
    /// The elements as strings, when the array holds strings.
    pub fn as_strings(&self) -> Option<Vec<&str>> {
        self.values.iter().map(MetaValue::as_str).collect()
    }

    /// The elements as `f32`, when they are numeric.
    pub fn as_f32s(&self) -> Option<Vec<f32>> {
        self.values.iter().map(|v| v.as_f64().map(|x| x as f32)).collect()
    }

    /// The elements as `i32`, when they are integers.
    pub fn as_i32s(&self) -> Option<Vec<i32>> {
        self.values.iter().map(|v| v.as_i64().and_then(|x| i32::try_from(x).ok())).collect()
    }
}

/// The tensor element formats the engine reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TensorKind {
    /// A 32-bit float.
    F32,
    /// A 16-bit float.
    F16,
    /// A 32-element block: `f16` scale and `i8` values.
    Q8_0,
    /// A 32-element block: `f16` scale and sixteen packed nibbles.
    Q4_0,
    /// A 256-element super-block: two `f16` scales, twelve bytes of
    /// packed 6-bit scales and mins, and 128 bytes of 4-bit values.
    #[allow(non_camel_case_types)]
    Q4_K,
}

impl TensorKind {
    /// The type tag the file carries.
    pub const fn type_id(self) -> u32 {
        match self {
            TensorKind::F32 => 0,
            TensorKind::F16 => 1,
            TensorKind::Q4_0 => 2,
            TensorKind::Q8_0 => 8,
            TensorKind::Q4_K => 12,
        }
    }

    /// The kind a tag names, or `None`.
    pub const fn from_type_id(id: u32) -> Option<TensorKind> {
        match id {
            0 => Some(TensorKind::F32),
            1 => Some(TensorKind::F16),
            2 => Some(TensorKind::Q4_0),
            8 => Some(TensorKind::Q8_0),
            12 => Some(TensorKind::Q4_K),
            _ => None,
        }
    }

    /// Whether the format is a block-quantized format.
    pub const fn is_quantized(self) -> bool {
        matches!(self, TensorKind::Q8_0 | TensorKind::Q4_0 | TensorKind::Q4_K)
    }

    /// How many tensor elements one block holds.
    pub const fn block_elements(self) -> u64 {
        match self {
            TensorKind::F32 | TensorKind::F16 => 1,
            TensorKind::Q8_0 | TensorKind::Q4_0 => 32,
            TensorKind::Q4_K => 256,
        }
    }

    /// How many bytes one block occupies.
    pub const fn block_bytes(self) -> u64 {
        match self {
            TensorKind::F32 => 4,
            TensorKind::F16 => 2,
            TensorKind::Q8_0 => 34,
            TensorKind::Q4_0 => 18,
            TensorKind::Q4_K => 144,
        }
    }

    /// The stored byte size of `elements` values, or `None` where the
    /// count is not a whole number of blocks or overflows.
    pub fn byte_size(self, elements: u64) -> Option<u64> {
        let block = self.block_elements();
        if block != 1 && !elements.is_multiple_of(block) {
            return None;
        }
        let blocks = elements / block;
        blocks.checked_mul(self.block_bytes())
    }
}

/// One row of the GGUF tensor table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TensorInfo {
    /// The tensor's name.
    pub name: String,
    /// Its dimensions, fastest first.
    pub dims: Vec<u64>,
    /// Its stored format.
    pub kind: TensorKind,
    /// Its byte offset from the start of the data section.
    pub offset: u64,
    /// Its stored byte size, derived from [`TensorInfo::elements`].
    pub byte_size: u64,
}

impl TensorInfo {
    /// The total element count, or `None` on overflow.
    pub fn elements(&self) -> Option<u64> {
        let mut total: u64 = 1;
        for dim in &self.dims {
            total = total.checked_mul(*dim)?;
        }
        Some(total)
    }
}

/// A decoded GGUF file.
#[derive(Debug)]
pub struct GgufFile {
    version: u32,
    alignment: u64,
    metadata: Vec<(String, MetaValue)>,
    tensors: Vec<TensorInfo>,
    data_offset: usize,
    bytes: Vec<u8>,
}

impl GgufFile {
    /// Parse a byte image.
    pub fn parse(bytes: &[u8]) -> Result<GgufFile, GgufError> {
        Self::parse_owned(bytes.to_vec())
    }

    /// Parse an owned byte image.
    pub fn parse_owned(bytes: Vec<u8>) -> Result<GgufFile, GgufError> {
        let mut reader = Reader { bytes: &bytes, pos: 0 };
        let magic = reader.u32()?;
        if magic != GGUF_MAGIC {
            return Err(GgufError::BadMagic);
        }
        let version = reader.u32()?;
        if version != 2 && version != 3 {
            return Err(GgufError::UnsupportedVersion(version));
        }
        let tensor_count = reader.count()?;
        let metadata_count = reader.count()?;
        if tensor_count as u64 > MAX_TENSOR_COUNT {
            return Err(GgufError::TableTooLarge("tensor"));
        }
        if metadata_count as u64 > MAX_METADATA_COUNT {
            return Err(GgufError::TableTooLarge("metadata"));
        }

        // A name is at least an eight-byte length, and a value one byte.
        let minimum_kv = 9u64;
        if reader.remaining() < (metadata_count as u64).saturating_mul(minimum_kv) {
            return Err(GgufError::Truncated);
        }
        let mut metadata = Vec::new();
        metadata.try_reserve(metadata_count).map_err(|_| GgufError::Overflow)?;
        for _ in 0..metadata_count {
            let name = reader.string()?;
            let tag = reader.u32()?;
            let value = reader.value(tag, 0)?;
            metadata.push((name, value));
        }

        let mut alignment = GGUF_DEFAULT_ALIGNMENT;
        if let Some(value) = metadata.iter().find(|(key, _)| key == "general.alignment") {
            let Some(declared) = value.1.as_u64() else {
                return Err(GgufError::BadAlignment(0));
            };
            if declared == 0 || declared > (1 << 20) || !declared.is_power_of_two() {
                return Err(GgufError::BadAlignment(declared));
            }
            alignment = declared;
        }

        if reader.remaining() < (tensor_count as u64).saturating_mul(24) {
            return Err(GgufError::Truncated);
        }
        let mut tensors = Vec::new();
        tensors.try_reserve(tensor_count).map_err(|_| GgufError::Overflow)?;
        for _ in 0..tensor_count {
            let name = reader.string()?;
            let dim_count = reader.u32()?;
            if dim_count == 0 || dim_count > 4 {
                return Err(GgufError::TooManyDims(dim_count));
            }
            let mut dims = Vec::new();
            dims.try_reserve(dim_count as usize).map_err(|_| GgufError::Overflow)?;
            for _ in 0..dim_count {
                dims.push(reader.u64()?);
            }
            let type_id = reader.u32()?;
            let Some(kind) = TensorKind::from_type_id(type_id) else {
                return Err(GgufError::UnsupportedTensorType(type_id));
            };
            let offset = reader.u64()?;
            let elements = dims
                .iter()
                .try_fold(1u64, |total, dim| total.checked_mul(*dim))
                .ok_or(GgufError::Overflow)?;
            if elements > MAX_TENSOR_ELEMENTS {
                return Err(GgufError::BadTensor("element count is too large"));
            }
            let byte_size = kind
                .byte_size(elements)
                .ok_or(GgufError::BadTensor("element count is not a whole number of blocks"))?;
            tensors.push(TensorInfo { name, dims, kind, offset, byte_size });
        }
        let mut names = HashSet::new();
        for tensor in &tensors {
            if !names.insert(tensor.name.as_str()) {
                return Err(GgufError::BadTensor("duplicate tensor name"));
            }
        }

        let data_offset = align_up(reader.pos as u64, alignment)?;
        let data_offset = usize::try_from(data_offset).map_err(|_| GgufError::Overflow)?;
        if data_offset > bytes.len() {
            return Err(GgufError::Truncated);
        }
        let data_len = (bytes.len() - data_offset) as u64;
        for tensor in &tensors {
            if !tensor.offset.is_multiple_of(alignment) {
                return Err(GgufError::BadTensor("offset is not aligned"));
            }
            let end = tensor
                .offset
                .checked_add(tensor.byte_size)
                .ok_or(GgufError::BadTensor("offset overflows"))?;
            if end > data_len {
                return Err(GgufError::BadTensor("data reaches past the section"));
            }
        }

        Ok(GgufFile { version, alignment, metadata, tensors, data_offset, bytes })
    }

    /// The file's format version.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The tensor data section's alignment.
    pub fn alignment(&self) -> u64 {
        self.alignment
    }

    /// The tensor data section's offset in the file.
    pub fn data_offset(&self) -> usize {
        self.data_offset
    }

    /// The metadata records, in file order.
    pub fn metadata(&self) -> &[(String, MetaValue)] {
        &self.metadata
    }

    /// The tensor table, in file order.
    pub fn tensors(&self) -> &[TensorInfo] {
        &self.tensors
    }

    /// The value of a metadata key.
    pub fn get(&self, key: &str) -> Option<&MetaValue> {
        self.metadata.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    /// The string value of a metadata key.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(MetaValue::as_str)
    }

    /// The integer value of a metadata key.
    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(MetaValue::as_u64)
    }

    /// The float value of a metadata key.
    pub fn get_f32(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(MetaValue::as_f64).map(|value| value as f32)
    }

    /// One tensor's table row.
    pub fn tensor(&self, name: &str) -> Option<&TensorInfo> {
        self.tensors.iter().find(|tensor| tensor.name == name)
    }

    /// The stored bytes of a tensor.
    pub fn tensor_data(&self, tensor: &TensorInfo) -> Result<&[u8], GgufError> {
        let start = usize::try_from(tensor.offset).map_err(|_| GgufError::Overflow)?;
        let len = usize::try_from(tensor.byte_size).map_err(|_| GgufError::Overflow)?;
        let start = self.data_offset.checked_add(start).ok_or(GgufError::Overflow)?;
        let end = start.checked_add(len).ok_or(GgufError::Overflow)?;
        self.bytes.get(start..end).ok_or(GgufError::BadTensor("data is out of bounds"))
    }

    /// Dequantize one tensor to `f32`.
    pub fn tensor_f32(&self, tensor: &TensorInfo) -> Result<Vec<f32>, GgufError> {
        let elements = tensor.elements().ok_or(GgufError::Overflow)?;
        dequantize(tensor.kind, self.tensor_data(tensor)?, elements)
    }

    /// Dequantize the named tensor to `f32`.
    pub fn tensor_f32_by_name(&self, name: &str) -> Result<Vec<f32>, GgufError> {
        let tensor = self.tensor(name).ok_or(GgufError::BadMetadata("tensor is missing"))?;
        self.tensor_f32(tensor)
    }
}

/// Dequantize `elements` values of `kind` from `raw`.
pub fn dequantize(kind: TensorKind, raw: &[u8], elements: u64) -> Result<Vec<f32>, GgufError> {
    let expected = kind
        .byte_size(elements)
        .ok_or(GgufError::BadDequant("element count is not a whole number of blocks"))?;
    if expected != raw.len() as u64 {
        return Err(GgufError::BadDequant("byte length disagrees with the element count"));
    }
    let count = usize::try_from(elements).map_err(|_| GgufError::Overflow)?;
    let mut out = Vec::new();
    out.try_reserve(count).map_err(|_| GgufError::Overflow)?;
    match kind {
        TensorKind::F32 => {
            for chunk in raw.chunks_exact(4) {
                let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                out.push(f32::from_bits(word));
            }
        }
        TensorKind::F16 => {
            for chunk in raw.chunks_exact(2) {
                out.push(f16_to_f32(u16::from_le_bytes([chunk[0], chunk[1]])));
            }
        }
        TensorKind::Q8_0 => {
            for block in raw.chunks_exact(34) {
                let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                for &q in &block[2..34] {
                    out.push(scale * f32::from(q as i8));
                }
            }
        }
        TensorKind::Q4_0 => {
            for block in raw.chunks_exact(18) {
                let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                for &packed in &block[2..18] {
                    out.push(scale * f32::from((packed & 0x0f) as i8 - 8));
                }
                for &packed in &block[2..18] {
                    out.push(scale * f32::from((packed >> 4) as i8 - 8));
                }
            }
        }
        TensorKind::Q4_K => {
            for block in raw.chunks_exact(144) {
                let d = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                let dmin = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
                let scales = &block[4..16];
                let qs = &block[16..144];
                for group in 0..4 {
                    let packed = &qs[group * 32..(group + 1) * 32];
                    for half in 0..2 {
                        let (sc, min) = scale_min_k4(scales, group * 2 + half);
                        let d1 = d * f32::from(sc);
                        let m1 = dmin * f32::from(min);
                        for &byte in packed {
                            let q = if half == 0 { byte & 0x0f } else { byte >> 4 };
                            out.push(d1 * f32::from(q) - m1);
                        }
                    }
                }
            }
        }
    }
    if out.len() != count {
        return Err(GgufError::BadDequant("dequantized count disagrees with the tensor"));
    }
    Ok(out)
}

/// Convert an IEEE 754 binary16 to `f32` exactly.
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let mantissa = u32::from(bits & 0x03ff);
    let word = if exponent == 0 {
        if mantissa == 0 {
            sign
        } else {
            // Subnormal: normalize the mantissa into an f32 exponent.
            let mut exp = -14i32;
            let mut frac = mantissa;
            while frac & 0x0400 == 0 {
                frac <<= 1;
                exp -= 1;
            }
            let frac = frac & 0x03ff;
            sign | (((exp + 127) as u32) << 23) | (frac << 13)
        }
    } else if exponent == 0x1f {
        sign | 0x7f80_0000 | (mantissa << 13)
    } else {
        sign | ((exponent + (127 - 15)) << 23) | (mantissa << 13)
    };
    f32::from_bits(word)
}

/// Decode one of Q4_K's eight 6-bit sub-block scales and mins.
pub(crate) fn scale_min_k4(scales: &[u8], index: usize) -> (u8, u8) {
    debug_assert!(scales.len() >= 12 && index < 8);
    if index < 4 {
        (scales[index] & 0x3f, scales[index + 4] & 0x3f)
    } else {
        let base = index - 4;
        let low = scales[8 + base];
        ((low & 0x0f) | ((scales[base] >> 6) << 4), (low >> 4) | ((scales[4 + base] >> 6) << 4))
    }
}

/// Dot product of a stored block row against `x`, keeping the exact
/// dequantized order of [`dequantize`].
pub fn dot(kind: TensorKind, raw: &[u8], x: &[f32]) -> Result<f32, GgufError> {
    let expected = kind
        .byte_size(x.len() as u64)
        .ok_or(GgufError::BadDequant("input length is not a whole number of blocks"))?;
    if expected != raw.len() as u64 {
        return Err(GgufError::BadDequant("byte length disagrees with the input width"));
    }
    match kind {
        TensorKind::Q8_0 => dot_q8_0(raw, x),
        TensorKind::Q4_0 => dot_q4_0(raw, x),
        TensorKind::Q4_K => dot_q4_k(raw, x),
        TensorKind::F32 | TensorKind::F16 => {
            let values = dequantize(kind, raw, x.len() as u64)?;
            let mut total = 0.0f32;
            for (left, right) in values.iter().zip(x) {
                total += left * right;
            }
            Ok(total)
        }
    }
}

/// Exact scalar block dot for `Q8_0`.
pub fn dot_q8_0(raw: &[u8], x: &[f32]) -> Result<f32, GgufError> {
    if !x.len().is_multiple_of(32) || raw.len() != x.len() / 32 * 34 {
        return Err(GgufError::BadDequant("Q8_0 row shape mismatch"));
    }
    let mut total = 0.0f32;
    for (block, xb) in raw.chunks_exact(34).zip(x.chunks_exact(32)) {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        for index in 0..32 {
            total += (scale * f32::from(block[2 + index] as i8)) * xb[index];
        }
    }
    Ok(total)
}

/// Exact scalar block dot for `Q4_0`.
pub fn dot_q4_0(raw: &[u8], x: &[f32]) -> Result<f32, GgufError> {
    if !x.len().is_multiple_of(32) || raw.len() != x.len() / 32 * 18 {
        return Err(GgufError::BadDequant("Q4_0 row shape mismatch"));
    }
    let mut total = 0.0f32;
    for (block, xb) in raw.chunks_exact(18).zip(x.chunks_exact(32)) {
        let scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        for index in 0..16 {
            let low = f32::from((block[2 + index] & 0x0f) as i8 - 8);
            total += (scale * low) * xb[index];
        }
        for index in 0..16 {
            let high = f32::from((block[2 + index] >> 4) as i8 - 8);
            total += (scale * high) * xb[index + 16];
        }
    }
    Ok(total)
}

/// Exact scalar block dot for `Q4_K`.
pub fn dot_q4_k(raw: &[u8], x: &[f32]) -> Result<f32, GgufError> {
    if !x.len().is_multiple_of(256) || raw.len() != x.len() / 256 * 144 {
        return Err(GgufError::BadDequant("Q4_K row shape mismatch"));
    }
    let mut total = 0.0f32;
    for (block, xb) in raw.chunks_exact(144).zip(x.chunks_exact(256)) {
        let d = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
        let dmin = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
        let scales = &block[4..16];
        let qs = &block[16..144];
        for group in 0..4 {
            let packed = &qs[group * 32..(group + 1) * 32];
            for half in 0..2 {
                let (sc, min) = scale_min_k4(scales, group * 2 + half);
                let d1 = d * f32::from(sc);
                let m1 = dmin * f32::from(min);
                let offset = (group * 64) + half * 32;
                for (index, &byte) in packed.iter().enumerate() {
                    let q = if half == 0 { byte & 0x0f } else { byte >> 4 };
                    total += (d1 * f32::from(q) - m1) * xb[offset + index];
                }
            }
        }
    }
    Ok(total)
}

/// An activation vector quantized to signed 8-bit blocks of 32 values,
/// the layout the integer dot kernels (`sdot`, `smt.vmadot`) consume.
#[derive(Clone, Debug, PartialEq)]
pub struct QuantizedActivation {
    len: usize,
    scales: Vec<f32>,
    sums: Vec<i32>,
    quants: Vec<i8>,
}

impl QuantizedActivation {
    /// Quantize each 32-value block with a symmetric `f32` scale.
    pub fn quantize(x: &[f32]) -> Result<QuantizedActivation, GgufError> {
        if !x.len().is_multiple_of(32) {
            return Err(GgufError::BadDequant("activation length is not a multiple of 32"));
        }
        let blocks = x.len() / 32;
        let mut scales = Vec::with_capacity(blocks);
        let mut sums = Vec::with_capacity(blocks);
        let mut quants = Vec::with_capacity(x.len());
        for chunk in x.chunks_exact(32) {
            let mut max = 0.0f32;
            for value in chunk {
                if !value.is_finite() {
                    return Err(GgufError::BadDequant("activation contains a non-finite value"));
                }
                let magnitude = value.abs();
                if magnitude > max {
                    max = magnitude;
                }
            }
            let scale = if max == 0.0 { 0.0 } else { max / 127.0 };
            let mut sum = 0i32;
            for value in chunk {
                let quant = if scale == 0.0 {
                    0i8
                } else {
                    (value / scale).round().clamp(-127.0, 127.0) as i8
                };
                quants.push(quant);
                sum += i32::from(quant);
            }
            scales.push(scale);
            sums.push(sum);
        }
        Ok(QuantizedActivation { len: x.len(), scales, sums, quants })
    }

    /// The original activation width.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the activation carries no value.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The scale of each 32-value block.
    pub fn scales(&self) -> &[f32] {
        &self.scales
    }

    /// The integer sum of each 32-value block.
    pub fn sums(&self) -> &[i32] {
        &self.sums
    }

    /// The `i8` values, contiguous.
    pub fn quants(&self) -> &[i8] {
        &self.quants
    }
}

/// Integer-block dot of one quantized row against quantized activations.
///
/// The arithmetic order is fixed: each block's integer dot is converted
/// once, scaled, and accumulated in ascending block order.  The `sdot`
/// and `smt.vmadot` kernels must reproduce this exactly.
pub fn dot_row_activation(
    kind: TensorKind,
    raw_row: &[u8],
    act: &QuantizedActivation,
) -> Result<f32, GgufError> {
    let elements = act.len();
    let expected = kind
        .byte_size(elements as u64)
        .ok_or(GgufError::BadDequant("activation width is not a whole number of blocks"))?;
    if expected != raw_row.len() as u64 {
        return Err(GgufError::BadDequant("row bytes disagree with the activation width"));
    }
    match kind {
        TensorKind::Q8_0 => {
            let mut total = 0.0f32;
            for (block_index, (block, xb)) in
                raw_row.chunks_exact(34).zip(act.quants().chunks_exact(32)).enumerate()
            {
                let weight_scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                let mut dot = 0i32;
                for index in 0..32 {
                    dot += i32::from(block[2 + index] as i8) * i32::from(xb[index]);
                }
                total += (dot as f32) * (weight_scale * act.scales()[block_index]);
            }
            Ok(total)
        }
        TensorKind::Q4_0 => {
            let mut total = 0.0f32;
            for (block_index, (block, xb)) in
                raw_row.chunks_exact(18).zip(act.quants().chunks_exact(32)).enumerate()
            {
                let weight_scale = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                let mut dot = 0i32;
                for index in 0..16 {
                    let low = i32::from(block[2 + index] & 0x0f) - 8;
                    let high = i32::from(block[2 + index] >> 4) - 8;
                    dot += low * i32::from(xb[index]) + high * i32::from(xb[index + 16]);
                }
                total += (dot as f32) * (weight_scale * act.scales()[block_index]);
            }
            Ok(total)
        }
        TensorKind::Q4_K => {
            let mut total = 0.0f32;
            let mut block_index = 0usize;
            for block in raw_row.chunks_exact(144) {
                let d = f16_to_f32(u16::from_le_bytes([block[0], block[1]]));
                let dmin = f16_to_f32(u16::from_le_bytes([block[2], block[3]]));
                let scales = &block[4..16];
                let qs = &block[16..144];
                for group in 0..4 {
                    let packed = &qs[group * 32..(group + 1) * 32];
                    for half in 0..2 {
                        let (sc, min) = scale_min_k4(scales, group * 2 + half);
                        let weight_scale = d * f32::from(sc);
                        let weight_min = dmin * f32::from(min);
                        let xb = &act.quants()[block_index * 32..(block_index + 1) * 32];
                        let mut dot_quant = 0i32;
                        for (index, &byte) in packed.iter().enumerate() {
                            let q = i32::from(if half == 0 { byte & 0x0f } else { byte >> 4 });
                            dot_quant += q * i32::from(xb[index]);
                        }
                        let sum_x = act.sums()[block_index];
                        total += act.scales()[block_index]
                            * (weight_scale * dot_quant as f32 - weight_min * sum_x as f32);
                        block_index += 1;
                    }
                }
            }
            Ok(total)
        }
        TensorKind::F32 | TensorKind::F16 => {
            Err(GgufError::BadDequant("integer dot requires a block-quantized format"))
        }
    }
}

/// A row-major matrix of block-quantized weights.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuantizedMatrix {
    kind: TensorKind,
    rows: usize,
    cols: usize,
    data: Vec<u8>,
}

impl QuantizedMatrix {
    /// Build a matrix from stored block bytes.
    pub fn new(
        kind: TensorKind,
        rows: usize,
        cols: usize,
        data: Vec<u8>,
    ) -> Result<QuantizedMatrix, GgufError> {
        if !kind.is_quantized() {
            return Err(GgufError::BadDequant("not a block-quantized format"));
        }
        if rows == 0 || cols == 0 {
            return Err(GgufError::BadDequant("quantized matrix needs positive dimensions"));
        }
        let block = kind.block_elements();
        if !(cols as u64).is_multiple_of(block) {
            return Err(GgufError::BadDequant("row width is not a whole number of blocks"));
        }
        let blocks_per_row = (cols as u64) / block;
        let expected = (rows as u64)
            .checked_mul(blocks_per_row)
            .and_then(|blocks| blocks.checked_mul(kind.block_bytes()))
            .ok_or(GgufError::Overflow)?;
        if expected != data.len() as u64 {
            return Err(GgufError::BadDequant("matrix bytes disagree with its shape"));
        }
        Ok(QuantizedMatrix { kind, rows, cols, data })
    }

    /// Build a matrix from a tensor table row.
    pub fn from_tensor(file: &GgufFile, tensor: &TensorInfo) -> Result<QuantizedMatrix, GgufError> {
        if tensor.dims.len() != 2 {
            return Err(GgufError::BadDequant("quantized matrix tensor must be two-dimensional"));
        }
        let cols = usize::try_from(tensor.dims[0]).map_err(|_| GgufError::Overflow)?;
        let rows = usize::try_from(tensor.dims[1]).map_err(|_| GgufError::Overflow)?;
        let data = file.tensor_data(tensor)?.to_vec();
        QuantizedMatrix::new(tensor.kind, rows, cols, data)
    }

    /// The block format.
    pub fn kind(&self) -> TensorKind {
        self.kind
    }

    /// Output rows.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Input columns.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// The raw stored bytes.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// How many blocks one row holds.
    pub fn blocks_per_row(&self) -> usize {
        (self.cols as u64 / self.kind.block_elements()) as usize
    }

    /// One row's stored bytes.
    pub fn row_bytes(&self, row: usize) -> Result<&[u8], GgufError> {
        if row >= self.rows {
            return Err(GgufError::BadDequant("row index is out of bounds"));
        }
        let bytes = self
            .blocks_per_row()
            .checked_mul(self.kind.block_bytes() as usize)
            .ok_or(GgufError::Overflow)?;
        let start = row.checked_mul(bytes).ok_or(GgufError::Overflow)?;
        self.data
            .get(start..start + bytes)
            .ok_or(GgufError::BadDequant("row bytes are out of bounds"))
    }

    /// Dequantize the whole matrix to `f32`, row-major.
    pub fn dequantize(&self) -> Result<Vec<f32>, GgufError> {
        let elements =
            (self.rows as u64).checked_mul(self.cols as u64).ok_or(GgufError::Overflow)?;
        dequantize(self.kind, &self.data, elements)
    }

    /// Exact scalar dot of one row against an `f32` vector.
    pub fn dot_row(&self, row: usize, x: &[f32]) -> Result<f32, GgufError> {
        if x.len() != self.cols {
            return Err(GgufError::BadDequant("input width disagrees with the matrix"));
        }
        dot(self.kind, self.row_bytes(row)?, x)
    }

    /// Integer-block scalar dot of one row against quantized activations.
    pub fn dot_row_activation(
        &self,
        row: usize,
        act: &QuantizedActivation,
    ) -> Result<f32, GgufError> {
        if act.len() != self.cols {
            return Err(GgufError::BadDequant("activation width disagrees with the matrix"));
        }
        dot_row_activation(self.kind, self.row_bytes(row)?, act)
    }

    /// Exact scalar `f32` matrix-vector multiply (dequantize-and-dot order).
    pub fn matvec_f32_reference(&self, x: &[f32]) -> Result<Vec<f32>, GgufError> {
        if x.len() != self.cols {
            return Err(GgufError::BadDequant("input width disagrees with the matrix"));
        }
        let mut out = Vec::with_capacity(self.rows);
        for row in 0..self.rows {
            out.push(self.dot_row(row, x)?);
        }
        Ok(out)
    }

    /// Deterministic integer-block matrix-vector multiply.
    pub fn matvec_int8_reference(&self, x: &[f32]) -> Result<Vec<f32>, GgufError> {
        if x.len() != self.cols {
            return Err(GgufError::BadDequant("input width disagrees with the matrix"));
        }
        let act = QuantizedActivation::quantize(x)?;
        let mut out = Vec::with_capacity(self.rows);
        for row in 0..self.rows {
            out.push(self.dot_row_activation(row, &act)?);
        }
        Ok(out)
    }
}

/// Deterministic scalar quantized matrix-vector multiply.
pub fn matvec_quantized_scalar(weight: &QuantizedMatrix, x: &[f32]) -> Result<Vec<f32>, GgufError> {
    weight.matvec_int8_reference(x)
}

fn align_up(value: u64, alignment: u64) -> Result<u64, GgufError> {
    let mask = alignment.checked_sub(1).ok_or(GgufError::BadAlignment(alignment))?;
    let added = value.checked_add(mask).ok_or(GgufError::Overflow)?;
    Ok(added & !mask)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> u64 {
        (self.bytes.len() - self.pos) as u64
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], GgufError> {
        let end = self.pos.checked_add(len).ok_or(GgufError::Overflow)?;
        let slice = self.bytes.get(self.pos..end).ok_or(GgufError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, GgufError> {
        Ok(self.take(1)?[0])
    }

    fn i8(&mut self) -> Result<i8, GgufError> {
        Ok(self.u8()? as i8)
    }

    fn u16(&mut self) -> Result<u16, GgufError> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i16(&mut self) -> Result<i16, GgufError> {
        Ok(self.u16()? as i16)
    }

    fn u32(&mut self) -> Result<u32, GgufError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i32(&mut self) -> Result<i32, GgufError> {
        Ok(self.u32()? as i32)
    }

    fn u64(&mut self) -> Result<u64, GgufError> {
        let bytes = self.take(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn i64(&mut self) -> Result<i64, GgufError> {
        Ok(self.u64()? as i64)
    }

    fn f32(&mut self) -> Result<f32, GgufError> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn f64(&mut self) -> Result<f64, GgufError> {
        Ok(f64::from_bits(self.u64()?))
    }

    fn count(&mut self) -> Result<usize, GgufError> {
        let value = self.u64()?;
        let count = usize::try_from(value).map_err(|_| GgufError::Overflow)?;
        if count as u64 > self.remaining() {
            return Err(GgufError::Truncated);
        }
        Ok(count)
    }

    fn string(&mut self) -> Result<String, GgufError> {
        let len = self.u64()?;
        if len > self.remaining() {
            return Err(GgufError::Truncated);
        }
        let len = usize::try_from(len).map_err(|_| GgufError::Overflow)?;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| GgufError::BadString)
    }

    fn value(&mut self, tag: u32, depth: u32) -> Result<MetaValue, GgufError> {
        if depth > 1 {
            return Err(GgufError::BadMetadata("nested arrays are not part of GGUF"));
        }
        match tag {
            value_type::UINT8 => Ok(MetaValue::U8(self.u8()?)),
            value_type::INT8 => Ok(MetaValue::I8(self.i8()?)),
            value_type::UINT16 => Ok(MetaValue::U16(self.u16()?)),
            value_type::INT16 => Ok(MetaValue::I16(self.i16()?)),
            value_type::UINT32 => Ok(MetaValue::U32(self.u32()?)),
            value_type::INT32 => Ok(MetaValue::I32(self.i32()?)),
            value_type::FLOAT32 => Ok(MetaValue::F32(self.f32()?)),
            value_type::BOOL => Ok(MetaValue::Bool(self.u8()? != 0)),
            value_type::STRING => Ok(MetaValue::String(self.string()?)),
            value_type::ARRAY => {
                let elem_type = self.u32()?;
                if elem_type == value_type::ARRAY {
                    return Err(GgufError::BadMetadata("nested arrays are not part of GGUF"));
                }
                let len = self.u64()?;
                if len > MAX_ARRAY_LEN {
                    return Err(GgufError::ArrayTooLarge(len));
                }
                // One element occupies at least one byte.
                if len > self.remaining() {
                    return Err(GgufError::Truncated);
                }
                let len = usize::try_from(len).map_err(|_| GgufError::Overflow)?;
                let mut values = Vec::new();
                values.try_reserve(len).map_err(|_| GgufError::Overflow)?;
                for _ in 0..len {
                    values.push(self.value(elem_type, depth + 1)?);
                }
                Ok(MetaValue::Array(MetaArray { elem_type, values }))
            }
            value_type::UINT64 => Ok(MetaValue::U64(self.u64()?)),
            value_type::INT64 => Ok(MetaValue::I64(self.i64()?)),
            value_type::FLOAT64 => Ok(MetaValue::F64(self.f64()?)),
            other => Err(GgufError::UnknownValueType(other)),
        }
    }
}
