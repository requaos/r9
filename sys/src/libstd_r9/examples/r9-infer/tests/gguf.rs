mod common;

use common::*;
use r9_infer::gguf::{
    GgufError, GgufFile, MetaArray, MetaValue, QuantizedMatrix, TensorKind, dequantize, f16_to_f32,
};
use r9_infer::model::{InferError, ModelWeights};
use r9_infer::tokenizer::Tokenizer;

#[test]
fn gguf_v3_round_trips_metadata_and_tensors() {
    let words = ["alpha", "beta", "gamma"];
    let mut builder = GgufBuilder::default()
        .meta("general.architecture", MetaValue::String("llama".into()))
        .meta("general.alignment", MetaValue::U32(32))
        .meta("test.u8", MetaValue::U8(7))
        .meta("test.i8", MetaValue::I8(-7))
        .meta("test.u16", MetaValue::U16(513))
        .meta("test.i16", MetaValue::I16(-513))
        .meta("test.u32", MetaValue::U32(70_000))
        .meta("test.i32", MetaValue::I32(-70_000))
        .meta("test.f32", MetaValue::F32(1.5))
        .meta("test.bool", MetaValue::Bool(true))
        .meta("test.u64", MetaValue::U64(1 << 40))
        .meta("test.i64", MetaValue::I64(-(1 << 40)))
        .meta("test.f64", MetaValue::F64(-2.25))
        .meta("test.strings", array_of_strings(&words))
        .meta("test.ints", array_of_i32(&[1, -2, 3]))
        .meta("test.floats", array_of_f32(&[0.25, 0.5]));
    let f32_values = [1.0f32, -2.0, 0.5, 3.25, 0.0, -0.0, 7.0, -8.5];
    builder = builder.tensor(TensorSpec::f32("plain.weight", &[4, 2], &f32_values));
    let q8_values: [i8; 32] = std::array::from_fn(|index| index as i8 - 16);
    builder = builder.tensor(TensorSpec::raw(
        "quant.weight",
        &[32],
        TensorKind::Q8_0,
        q8_block(0.5, &q8_values),
    ));
    let bytes = builder.build();
    let file = GgufFile::parse(&bytes).expect("fixture parses");

    assert_eq!(file.version(), 3);
    assert_eq!(file.alignment(), 32);
    assert_eq!(file.get_u64("test.u8"), Some(7));
    assert_eq!(file.get("test.i8"), Some(&MetaValue::I8(-7)));
    assert_eq!(file.get("test.i16"), Some(&MetaValue::I16(-513)));
    assert_eq!(file.get_u64("test.u32"), Some(70_000));
    assert_eq!(file.get("test.i32"), Some(&MetaValue::I32(-70_000)));
    assert_eq!(file.get_f32("test.f32"), Some(1.5));
    assert_eq!(file.get("test.bool"), Some(&MetaValue::Bool(true)));
    assert_eq!(file.get_u64("test.u64"), Some(1 << 40));
    assert_eq!(file.get("test.i64"), Some(&MetaValue::I64(-(1 << 40))));
    assert_eq!(file.get("test.f64"), Some(&MetaValue::F64(-2.25)));
    let strings = file.get("test.strings").and_then(MetaValue::as_array).unwrap();
    assert_eq!(strings.elem_type, 8);
    assert_eq!(strings.as_strings().unwrap(), words);
    let ints = file.get("test.ints").and_then(MetaValue::as_array).unwrap();
    assert_eq!(ints.as_i32s().unwrap(), vec![1, -2, 3]);
    let floats = file.get("test.floats").and_then(MetaValue::as_array).unwrap();
    assert_eq!(floats.as_f32s().unwrap(), vec![0.25, 0.5]);

    assert_eq!(file.tensors().len(), 2);
    assert_eq!(file.tensor("plain.weight").unwrap().dims, vec![4, 2]);
    assert_eq!(file.tensor("plain.weight").unwrap().byte_size, 32);
    assert_eq!(file.tensor("quant.weight").unwrap().byte_size, 34);
    assert_eq!(file.tensor_f32_by_name("plain.weight").unwrap(), f32_values);
    let quant = file.tensor_f32_by_name("quant.weight").unwrap();
    for (index, value) in quant.iter().enumerate() {
        assert_eq!(*value, 0.5 * (index as i8 - 16) as f32);
    }
}

#[test]
fn gguf_v2_uses_the_same_record_layout() {
    let mut builder = simple_llama();
    builder.version = 2;
    let bytes = builder.build();
    let file = GgufFile::parse(&bytes).expect("v2 fixture parses");
    assert_eq!(file.version(), 2);
    let weights = ModelWeights::from_gguf(&file).expect("v2 weights");
    assert_eq!(weights.config.n_layers, 2);
}

#[test]
fn f16_conversion_covers_normals_subnormals_and_specials() {
    assert_eq!(f16_to_f32(0x0000), 0.0);
    assert!(f16_to_f32(0x8000).is_sign_negative());
    assert_eq!(f16_to_f32(0x3c00), 1.0);
    assert_eq!(f16_to_f32(0xc000), -2.0);
    assert_eq!(f16_to_f32(0x3800), 0.5);
    assert_eq!(f16_to_f32(0x7bff), 65504.0);
    assert_eq!(f16_to_f32(0x0001), 2.0f32.powi(-24));
    assert_eq!(f16_to_f32(0x03ff), 1023.0 * 2.0f32.powi(-24));
    assert_eq!(f16_to_f32(0x0400), 2.0f32.powi(-14));
    assert!(f16_to_f32(0x7c00).is_infinite());
    assert!(f16_to_f32(0xfc00).is_infinite() && f16_to_f32(0xfc00).is_sign_negative());
    assert!(f16_to_f32(0x7e01).is_nan());
}

#[test]
fn q8_and_q4_dequantize_to_the_block_definition() {
    let q8_values: [i8; 32] = std::array::from_fn(|index| (index as i8) * 3 - 40);
    let q8 = dequantize(TensorKind::Q8_0, &q8_block(-0.25, &q8_values), 32).unwrap();
    for (index, value) in q8.iter().enumerate() {
        assert_eq!(*value, -0.25 * q8_values[index] as f32);
    }

    let q4_values: [i8; 32] = std::array::from_fn(|index| (index as i8 % 16) - 8);
    let q4 = dequantize(TensorKind::Q4_0, &q4_block(0.125, &q4_values), 32).unwrap();
    for (index, value) in q4.iter().enumerate() {
        assert_eq!(*value, 0.125 * q4_values[index] as f32, "element {index}");
    }

    let f16 = dequantize(TensorKind::F16, &[0x00, 0x3c, 0x00, 0xc0], 2).unwrap();
    assert_eq!(f16, vec![1.0, -2.0]);
    let f32 = dequantize(TensorKind::F32, &1.5f32.to_le_bytes(), 1).unwrap();
    assert_eq!(f32, vec![1.5]);

    assert!(dequantize(TensorKind::Q8_0, &[0u8; 33], 32).is_err());
    assert!(dequantize(TensorKind::Q8_0, &[0u8; 34], 33).is_err());
    assert!(dequantize(TensorKind::F32, &[0u8; 3], 1).is_err());
}

#[test]
fn malformed_gguf_is_refused_without_panicking() {
    let valid = simple_llama().build();
    assert!(GgufFile::parse(&valid).is_ok());

    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    assert_eq!(GgufFile::parse(&bad_magic).unwrap_err(), GgufError::BadMagic);

    for version in [0u32, 1, 4, 0xffff_ffff] {
        let mut bytes = valid.clone();
        bytes[4..8].copy_from_slice(&version.to_le_bytes());
        assert_eq!(GgufFile::parse(&bytes).unwrap_err(), GgufError::UnsupportedVersion(version));
    }

    // Every truncation is an error, and none panics.
    for len in 0..valid.len() {
        assert!(GgufFile::parse(&valid[..len]).is_err(), "prefix of {len} bytes parsed");
    }

    let bad_type = {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        put_string(&mut bytes, "bad");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&32u64.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.resize(align_up(bytes.len() as u64, 32) as usize, 0);
        bytes.extend_from_slice(&[0u8; 34]);
        bytes
    };
    assert!(matches!(GgufFile::parse(&bad_type).unwrap_err(), GgufError::UnsupportedTensorType(7)));

    let dims =
        GgufBuilder::default().tensor(TensorSpec::f32("wide", &[2, 2, 1, 1, 1], &[0.0; 4])).build();
    assert!(matches!(GgufFile::parse(&dims).unwrap_err(), GgufError::TooManyDims(5)));

    let misaligned = GgufBuilder { alignment: 16, ..GgufBuilder::default() }
        .tensor(TensorSpec::f32("first", &[1], &[1.0]))
        .tensor(TensorSpec::f32("second", &[1], &[2.0]))
        .build();
    assert!(matches!(
        GgufFile::parse(&misaligned).unwrap_err(),
        GgufError::BadTensor("offset is not aligned")
    ));

    let bad_alignment = GgufBuilder::default().meta("general.alignment", MetaValue::U32(3)).build();
    assert_eq!(GgufFile::parse(&bad_alignment).unwrap_err(), GgufError::BadAlignment(3));

    let truncated_tensor = {
        let mut bytes = valid.clone();
        bytes.truncate(bytes.len() - 4);
        bytes
    };
    assert!(matches!(
        GgufFile::parse(&truncated_tensor).unwrap_err(),
        GgufError::Truncated | GgufError::BadTensor(_)
    ));

    let not_blocks = GgufBuilder::default()
        .tensor(TensorSpec::raw("odd", &[33], TensorKind::Q8_0, vec![0u8; 34]))
        .build();
    assert!(matches!(
        GgufFile::parse(&not_blocks).unwrap_err(),
        GgufError::BadTensor("element count is not a whole number of blocks")
    ));

    let bad_utf8 = {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.push(0xff);
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes
    };
    assert_eq!(GgufFile::parse(&bad_utf8).unwrap_err(), GgufError::BadString);

    let huge_array = {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        put_string(&mut bytes, "boom");
        bytes.extend_from_slice(&9u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&(u64::MAX / 2).to_le_bytes());
        bytes
    };
    assert!(matches!(
        GgufFile::parse(&huge_array).unwrap_err(),
        GgufError::Truncated | GgufError::ArrayTooLarge(_)
    ));
}

#[test]
fn llama_weights_and_tokenizer_load_from_metadata() {
    let mut builder = simple_llama()
        .meta("tokenizer.ggml.tokens", array_of_strings(&["<unk>", "h", "i", "<s>", "</s>"]));
    builder = builder
        .meta("tokenizer.ggml.token_type", array_of_i32(&[2, 1, 1, 3, 3]))
        .meta("tokenizer.ggml.bos_token_id", MetaValue::U32(3))
        .meta("tokenizer.ggml.eos_token_id", MetaValue::U32(4));
    let bytes = builder.build();
    let file = GgufFile::parse(&bytes).unwrap();
    let weights = ModelWeights::from_gguf(&file).expect("weights");
    assert_eq!(weights.config.n_layers, 2);
    assert_eq!(weights.config.hidden, 8);
    assert_eq!(weights.config.vocab, 32);
    assert_eq!(weights.layers.len(), 2);
    assert_eq!(weights.layers[0].attn_q.len(), 64);
    assert_eq!(weights.token_embd.len(), 256);

    let tokenizer = Tokenizer::from_gguf(&file).expect("tokenizer");
    assert_eq!(tokenizer.bos(), Some(3));
    assert_eq!(tokenizer.eos(), Some(4));
    assert_eq!(tokenizer.kind(0), r9_infer::tokenizer::TokenKind::Unknown);
    assert_eq!(tokenizer.encode("hi", false), vec![1, 2]);
    assert_eq!(tokenizer.encode("hi", true), vec![3, 1, 2]);
    assert_eq!(tokenizer.decode(&[3, 1, 2, 4]), "hi");
}

#[test]
fn byte_level_bpe_merges_by_declared_rank() {
    let bytes = GgufBuilder::default()
        .meta(
            "tokenizer.ggml.tokens",
            array_of_strings(&["h", "e", "l", "o", "he", "hel", "hell", "hello", "<unk>"]),
        )
        .meta("tokenizer.ggml.merges", array_of_strings(&["h e", "he l", "hel l", "hell o"]))
        .meta("tokenizer.ggml.unknown_token_id", MetaValue::U32(8))
        .build();
    let file = GgufFile::parse(&bytes).unwrap();
    let tokenizer = Tokenizer::from_gguf(&file).unwrap();
    assert_eq!(tokenizer.encode("hello", false), vec![7]);
    assert_eq!(tokenizer.encode("help", false), vec![5, 8]);
    assert_eq!(tokenizer.decode(&[7]), "hello");
    assert_eq!(tokenizer.decode(&[5, 3]), "helo");
    assert_eq!(tokenizer.unknown(), Some(8));
}

#[test]
fn byte_level_demo_round_trips_utf8() {
    let tokenizer = Tokenizer::byte_level_demo();
    for text in ["hello", "héllo", "日本語", "line\nspace tab\t"] {
        let ids = tokenizer.encode(text, false);
        assert!(!ids.is_empty());
        assert_eq!(tokenizer.decode(&ids), text);
        assert_eq!(tokenizer.decode_bytes(&ids), text.as_bytes());
    }
}

fn set_meta(builder: &mut GgufBuilder, key: &str, value: MetaValue) {
    match builder.metadata.iter_mut().find(|(name, _)| name == key) {
        Some((_, slot)) => *slot = value,
        None => builder.metadata.push((key.to_owned(), value)),
    }
}

fn remove_meta(builder: &mut GgufBuilder, key: &str) {
    builder.metadata.retain(|(name, _)| name != key);
}

fn reshape(builder: &mut GgufBuilder, name: &str, dims: &[u64]) {
    let tensor = builder.tensors.iter_mut().find(|tensor| tensor.name == name).expect("tensor");
    tensor.dims = dims.to_vec();
}

fn remove_tensor(builder: &mut GgufBuilder, name: &str) {
    builder.tensors.retain(|tensor| tensor.name != name);
}

fn load_err(builder: &GgufBuilder, what: &str) -> InferError {
    let bytes = builder.build();
    let file = GgufFile::parse(&bytes).unwrap_or_else(|error| panic!("{what}: {error}"));
    match ModelWeights::from_gguf(&file) {
        Ok(_) => panic!("{what}: model unexpectedly loaded"),
        Err(error) => error,
    }
}

#[test]
fn dense_weight_tensors_must_match_their_declared_shape() {
    let config = TinyLlama::default();
    let hidden = config.hidden as u64;
    let kv = (config.kv_heads * (config.hidden / config.heads)) as u64;
    let ffn = config.ffn as u64;
    let vocab = config.vocab as u64;

    let file = GgufFile::parse(&simple_llama().build()).unwrap();
    ModelWeights::from_gguf(&file).expect("valid fixture loads");

    let cases: Vec<(&str, Vec<u64>)> = vec![
        ("output.weight", vec![vocab, hidden]),
        ("blk.0.attn_q.weight", vec![hidden * 2, hidden / 2]),
        ("blk.0.attn_k.weight", vec![kv, hidden]),
        ("blk.0.attn_v.weight", vec![kv, hidden]),
        ("blk.0.attn_output.weight", vec![hidden * 2, hidden / 2]),
        ("blk.0.ffn_gate.weight", vec![ffn, hidden]),
        ("blk.0.ffn_up.weight", vec![ffn, hidden]),
        ("blk.0.ffn_down.weight", vec![hidden, ffn]),
        ("blk.0.attn_norm.weight", vec![2, hidden / 2]),
        ("blk.0.ffn_norm.weight", vec![hidden / 2, 2]),
        ("blk.1.attn_norm.weight", vec![hidden / 2, 2]),
        ("output_norm.weight", vec![hidden / 2, 2]),
    ];
    for (name, dims) in cases {
        let mut builder = simple_llama();
        reshape(&mut builder, name, &dims);
        let error = load_err(&builder, &format!("{name} with dims {dims:?}"));
        assert!(
            matches!(error, InferError::Config(_)),
            "{name} with dims {dims:?}: {error}"
        );
    }

    let mut tied = simple_llama();
    remove_tensor(&mut tied, "output.weight");
    let file = GgufFile::parse(&tied.build()).unwrap();
    let weights = ModelWeights::from_gguf(&file).expect("tied output falls back to the embedding");
    assert_eq!(weights.output, weights.token_embd);
}

#[test]
fn missing_required_tensors_are_refused() {
    for name in [
        "token_embd.weight",
        "output_norm.weight",
        "blk.0.attn_norm.weight",
        "blk.0.attn_q.weight",
        "blk.0.attn_k.weight",
        "blk.0.attn_v.weight",
        "blk.0.attn_output.weight",
        "blk.0.ffn_norm.weight",
        "blk.0.ffn_gate.weight",
        "blk.0.ffn_up.weight",
        "blk.0.ffn_down.weight",
        "blk.1.attn_q.weight",
        "blk.1.ffn_down.weight",
    ] {
        let mut builder = simple_llama();
        remove_tensor(&mut builder, name);
        let error = load_err(&builder, name);
        assert!(matches!(error, InferError::Config(_)), "missing {name}: {error}");
    }
}

#[test]
fn malformed_model_metadata_types_are_refused() {
    let cases: Vec<(&str, MetaValue)> = vec![
        ("general.architecture", MetaValue::U32(7)),
        ("llama.attention.layer_norm_rms_epsilon", MetaValue::String("1e-5".into())),
        ("llama.rope.freq_base", MetaValue::String("10000".into())),
    ];
    for (key, value) in cases {
        let mut builder = simple_llama();
        set_meta(&mut builder, key, value);
        let error = load_err(&builder, key);
        assert!(matches!(error, InferError::Config(_)), "{key}: {error}");
    }

    let mut missing_arch = simple_llama();
    remove_meta(&mut missing_arch, "general.architecture");
    let file = GgufFile::parse(&missing_arch.build()).unwrap();
    ModelWeights::from_gguf(&file).expect("missing architecture defaults to llama");

    for (key, value) in [
        ("llama.attention.layer_norm_rms_epsilon", MetaValue::F32(0.0)),
        ("llama.attention.layer_norm_rms_epsilon", MetaValue::F32(f32::NAN)),
        ("llama.rope.freq_base", MetaValue::F32(1.0)),
        ("llama.rope.freq_base", MetaValue::F32(f32::NAN)),
        ("llama.attention.head_count_kv", MetaValue::U32(3)),
    ] {
        let mut builder = simple_llama();
        set_meta(&mut builder, key, value);
        let error = load_err(&builder, key);
        assert!(matches!(error, InferError::Config(_)), "{key}: {error}");
    }
}

#[test]
fn oversized_model_metadata_is_refused_without_overallocating() {
    let mut huge_layers = simple_llama();
    set_meta(&mut huge_layers, "llama.block_count", MetaValue::U64(u64::MAX));
    let error = load_err(&huge_layers, "huge block_count");
    assert!(matches!(error, InferError::Config(_)), "{error}");

    let mut huge_ffn = simple_llama();
    set_meta(&mut huge_ffn, "llama.feed_forward_length", MetaValue::U64(u64::MAX));
    let error = load_err(&huge_ffn, "huge feed_forward_length");
    assert!(matches!(error, InferError::Config(_)), "{error}");
}

#[test]
fn quantized_model_contracts_fail_closed() {
    let config =
        TinyLlama { layers: 1, heads: 2, kv_heads: 1, hidden: 32, ffn: 64, vocab: 8, max_seq: 8 };
    let valid = quantized_llama(config, 0x88, TensorKind::Q8_0).build();
    let file = GgufFile::parse(&valid).unwrap();
    ModelWeights::from_gguf(&file).expect("valid quantized fixture");

    let mut transposed = quantized_llama(config, 0x88, TensorKind::Q8_0);
    reshape(&mut transposed, "blk.0.attn_k.weight", &[16, 32]);
    let error = load_err(&transposed, "transposed quantized attn_k");
    assert!(matches!(error, InferError::Config(_)), "{error}");

    let bad_row_width =
        TinyLlama { layers: 1, heads: 2, kv_heads: 1, hidden: 48, ffn: 64, vocab: 8, max_seq: 8 };
    let bytes = quantized_llama(bad_row_width, 0x99, TensorKind::Q8_0).build();
    let file = GgufFile::parse(&bytes).unwrap();
    let error = match ModelWeights::from_gguf(&file) {
        Ok(_) => panic!("bad row width unexpectedly loaded"),
        Err(error) => error,
    };
    assert!(matches!(error, InferError::Gguf(GgufError::BadDequant(_))), "{error}");

    let matrix = GgufBuilder::default()
        .tensor(TensorSpec::raw("q", &[48, 2], TensorKind::Q8_0, vec![0u8; 102]))
        .build();
    let file = GgufFile::parse(&matrix).unwrap();
    let tensor = file.tensor("q").unwrap();
    let error = QuantizedMatrix::from_tensor(&file, tensor).unwrap_err();
    assert!(matches!(error, GgufError::BadDequant(_)), "{error}");

    let truncated = GgufBuilder::default()
        .tensor(TensorSpec::raw("q", &[32, 1], TensorKind::Q8_0, vec![0u8; 33]))
        .build();
    assert!(matches!(
        GgufFile::parse(&truncated).unwrap_err(),
        GgufError::BadTensor("data reaches past the section")
    ));
}

#[test]
fn duplicate_tensor_names_are_refused() {
    let mut builder = simple_llama();
    let duplicate = TensorSpec::f32(
        "token_embd.weight",
        &[TinyLlama::default().hidden as u64, TinyLlama::default().vocab as u64],
        &vec![0.0; TinyLlama::default().hidden * TinyLlama::default().vocab],
    );
    builder = builder.tensor(duplicate);
    let bytes = builder.build();
    let error = match GgufFile::parse(&bytes) {
        Ok(_) => panic!("duplicate tensor names unexpectedly parsed"),
        Err(error) => error,
    };
    assert!(
        matches!(error, GgufError::BadTensor("duplicate tensor name")),
        "{error}"
    );
}

#[test]
fn unsupported_gguf_tensor_types_are_refused() {
    for type_id in [3u32, 6, 7, 9, 10, 30, u32::MAX] {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GGUF");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        put_string(&mut bytes, "bad");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&32u64.to_le_bytes());
        bytes.extend_from_slice(&type_id.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.resize(align_up(bytes.len() as u64, 32) as usize, 0);
        bytes.extend_from_slice(&[0u8; 34]);
        assert_eq!(
            GgufFile::parse(&bytes).unwrap_err(),
            GgufError::UnsupportedTensorType(type_id)
        );
    }
}

#[test]
fn synthetic_tiny_llama_fixtures_are_small_and_in_memory() {
    let config = TinyLlama::default();
    let plain = llama_builder(config, 7, None).build();
    let quantized = quantized_llama(config, 7, TensorKind::Q8_0).build();
    assert_eq!(plain, llama_builder(config, 7, None).build());
    assert_eq!(quantized, quantized_llama(config, 7, TensorKind::Q8_0).build());
    assert!(plain.len() < 16 * 1024, "plain fixture is {} bytes", plain.len());
    assert!(quantized.len() < 16 * 1024, "quantized fixture is {} bytes", quantized.len());
    let file = GgufFile::parse(&plain).unwrap();
    let weights = ModelWeights::from_gguf(&file).unwrap();
    assert_eq!(weights.config.n_layers, config.layers);
    assert_eq!(weights.config.hidden, config.hidden);
    assert_eq!(file.get_str("general.architecture"), Some("llama"));
}

#[test]
fn typed_arrays_decode_element_by_element() {
    let value = MetaValue::Array(MetaArray {
        elem_type: 10,
        values: vec![MetaValue::U64(1), MetaValue::U64(2)],
    });
    let mut bytes = Vec::new();
    encode_value(&mut bytes, &value);
    assert_eq!(&bytes[..4], &9u32.to_le_bytes());
    assert_eq!(&bytes[4..8], &10u32.to_le_bytes());
    assert_eq!(&bytes[8..16], &2u64.to_le_bytes());
    let mut expected = Vec::new();
    expected.extend_from_slice(&1u64.to_le_bytes());
    expected.extend_from_slice(&2u64.to_le_bytes());
    assert_eq!(&bytes[16..], expected);
}
