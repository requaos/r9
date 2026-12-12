//! A safe GGUF v2/v3 reader: header, metadata, tensor table and
//! dequantization.
//!
//! Every count and length is checked against the bytes that remain before
//! it is used, so a truncated or hostile file is an error, never an index
//! panic or a huge allocation.  The quantized formats are the four the
//! engine accepts — `F32`, `F16`, `Q8_0` and `Q4_0` — with the block
//! layouts llama.cpp defines.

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
}

impl TensorKind {
    /// The type tag the file carries.
    pub const fn type_id(self) -> u32 {
        match self {
            TensorKind::F32 => 0,
            TensorKind::F16 => 1,
            TensorKind::Q4_0 => 2,
            TensorKind::Q8_0 => 8,
        }
    }

    /// The kind a tag names, or `None`.
    pub const fn from_type_id(id: u32) -> Option<TensorKind> {
        match id {
            0 => Some(TensorKind::F32),
            1 => Some(TensorKind::F16),
            2 => Some(TensorKind::Q4_0),
            8 => Some(TensorKind::Q8_0),
            _ => None,
        }
    }

    /// How many tensor elements one block holds.
    pub const fn block_elements(self) -> u64 {
        match self {
            TensorKind::F32 | TensorKind::F16 => 1,
            TensorKind::Q8_0 | TensorKind::Q4_0 => 32,
        }
    }

    /// How many bytes one block occupies.
    pub const fn block_bytes(self) -> u64 {
        match self {
            TensorKind::F32 => 4,
            TensorKind::F16 => 2,
            TensorKind::Q8_0 => 34,
            TensorKind::Q4_0 => 18,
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
