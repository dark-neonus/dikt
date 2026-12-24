//! Local embedding model: multilingual-e5-small, run on the CPU in pure Rust.
//!
//! The weights come from the published 8-bit ONNX file. Only its tensors are used: this
//! module implements the fixed architecture (a 12-layer BERT encoder with mean pooling)
//! directly, so DIKT needs no ONNX runtime and works in every build, static ones included.

use std::fs::File;
use std::path::Path;
use std::sync::LazyLock;

use memmap2::Mmap;
use rayon::prelude::*;

use crate::bail;
use crate::error::{Error, Result};
use crate::tokenizer::Tokenizer;

/// Embedding length.
pub const DIMENSIONS: usize = 384;
const HEADS: usize = 12;
const HEAD: usize = DIMENSIONS / HEADS;
const FEED_FORWARD: usize = 1536;
const LAYERS: usize = 12;
const MAX_TOKENS: usize = 512;
const VOCABULARY: usize = 250_037;

/// Weights are stored `inputs x outputs`, row-major.
struct Dense {
    weight: Vec<f32>,
    bias: Vec<f32>,
    inputs: usize,
}

struct Norm {
    weight: Vec<f32>,
    bias: Vec<f32>,
}

struct Layer {
    query: Dense,
    key: Dense,
    value: Dense,
    attention_output: Dense,
    attention_norm: Norm,
    expand: Dense,
    contract: Dense,
    output_norm: Norm,
}

/// 8-bit table, expanded one row at a time.
struct QuantizedRows {
    start: usize,
    scale: f32,
    zero: f32,
}

pub struct Model {
    map: Mmap,
    tokenizer: Tokenizer,
    words: QuantizedRows,
    positions: QuantizedRows,
    token_type: Vec<f32>,
    norm: Norm,
    layers: Vec<Layer>,
}

impl Model {
    pub fn load(weights: &Path, tokenizer: &Path) -> Result<Self> {
        let describe = |path: &Path, error: &dyn std::fmt::Display| {
            Error(format!("Semantic model {}: {error}", path.display()))
        };
        let file = File::open(weights).map_err(|error| describe(weights, &error))?;
        // SAFETY: the model lives in DIKT's own cache and is only ever replaced by renaming a
        // complete, verified file over it, so the mapped bytes do not change underneath us.
        let map = unsafe { Mmap::map(&file) }.map_err(|error| describe(weights, &error))?;
        let (parsed, tokens) = rayon::join(
            || onnx::tensors(&map).and_then(|tensors| Weights { tensors }.assemble(&map)),
            || Tokenizer::load(tokenizer).map_err(|error| describe(tokenizer, &error)),
        );
        let (words, positions, token_type, norm, layers) =
            parsed.map_err(|error| describe(weights, &error))?;
        Ok(Model {
            map,
            tokenizer: tokens?,
            words,
            positions,
            token_type,
            norm,
            layers,
        })
    }

    /// Unit-length embedding of a stored passage.
    pub fn passage(&self, text: &str) -> Result<Vec<f32>> {
        self.embed(&format!("passage: {text}"))
    }

    /// Unit-length embedding of a search query.
    pub fn query(&self, text: &str) -> Result<Vec<f32>> {
        self.embed(&format!("query: {text}"))
    }

    pub fn tokens(&self, text: &str) -> Vec<u32> {
        self.tokenizer.encode(text, MAX_TOKENS)
    }

    fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let ids = self.tokens(text);
        if ids.iter().any(|id| *id as usize >= VOCABULARY) {
            bail!("Tokenizer does not match the semantic model");
        }
        let hidden = self.forward(&ids);
        let mut mean = vec![0f32; DIMENSIONS];
        for row in hidden.chunks_exact(DIMENSIONS) {
            add(&mut mean, row);
        }
        let length = mean.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
        mean.iter_mut().for_each(|x| *x /= length);
        Ok(mean)
    }

    fn forward(&self, ids: &[u32]) -> Vec<f32> {
        let count = ids.len();
        let mut x = vec![0f32; count * DIMENSIONS];
        for (position, (row, id)) in x.chunks_exact_mut(DIMENSIONS).zip(ids).enumerate() {
            self.words.add(&self.map, *id as usize, row);
            self.positions.add(&self.map, position, row);
            add(row, &self.token_type);
        }
        self.norm.apply(&mut x);
        for layer in &self.layers {
            layer.apply(&mut x, count);
        }
        x
    }
}

/// Embed many passages in parallel, one per core.
pub fn passages(model: &Model, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
    texts.par_iter().map(|text| model.passage(text)).collect()
}

impl QuantizedRows {
    fn add(&self, map: &[u8], row: usize, into: &mut [f32]) {
        let start = self.start + row * DIMENSIONS;
        for (value, byte) in into.iter_mut().zip(&map[start..start + DIMENSIONS]) {
            *value += (f32::from(*byte) - self.zero) * self.scale;
        }
    }
}

impl Dense {
    fn outputs(&self) -> usize {
        self.bias.len()
    }

    fn apply(&self, input: &[f32], rows: usize) -> Vec<f32> {
        let outputs = self.outputs();
        let mut result = vec![0f32; rows * outputs];
        multiply(
            &mut result,
            (rows, outputs),
            (input, self.inputs),
            (&self.weight, outputs, 1),
            self.inputs,
        );
        for row in result.chunks_exact_mut(outputs) {
            add(row, &self.bias);
        }
        result
    }
}

impl Norm {
    fn apply(&self, x: &mut [f32]) {
        for row in x.chunks_exact_mut(DIMENSIONS) {
            let mean = row.iter().sum::<f32>() / DIMENSIONS as f32;
            let variance =
                row.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / DIMENSIONS as f32;
            let scale = 1.0 / (variance + 1e-12).sqrt();
            for ((value, weight), bias) in row.iter_mut().zip(&self.weight).zip(&self.bias) {
                *value = (*value - mean) * scale * weight + bias;
            }
        }
    }
}

impl Layer {
    fn apply(&self, x: &mut [f32], count: usize) {
        let query = self.query.apply(x, count);
        let key = self.key.apply(x, count);
        let value = self.value.apply(x, count);
        let mut context = vec![0f32; count * DIMENSIONS];
        let mut scores = vec![0f32; count * count];
        for head in 0..HEADS {
            let offset = head * HEAD;
            // scores = query x key^T
            multiply(
                &mut scores,
                (count, count),
                (&query[offset..], DIMENSIONS),
                (&key[offset..], 1, DIMENSIONS),
                HEAD,
            );
            for row in scores.chunks_exact_mut(count) {
                softmax(row, 1.0 / (HEAD as f32).sqrt());
            }
            let mut mixed = vec![0f32; count * HEAD];
            multiply(
                &mut mixed,
                (count, HEAD),
                (&scores, count),
                (&value[offset..], DIMENSIONS, 1),
                count,
            );
            for (row, part) in context
                .chunks_exact_mut(DIMENSIONS)
                .zip(mixed.chunks_exact(HEAD))
            {
                row[offset..offset + HEAD].copy_from_slice(part);
            }
        }
        add(x, &self.attention_output.apply(&context, count));
        self.attention_norm.apply(x);
        let mut wide = self.expand.apply(x, count);
        wide.iter_mut().for_each(|value| *value = gelu(*value));
        add(x, &self.contract.apply(&wide, count));
        self.output_norm.apply(x);
    }
}

/// `result = left x right`. `left` is row-major with the given stride; `right` has explicit
/// (row stride, column stride), so a transposed view costs nothing.
fn multiply(
    result: &mut [f32],
    (rows, columns): (usize, usize),
    (left, left_stride): (&[f32], usize),
    (right, right_rows, right_columns): (&[f32], usize, usize),
    inner: usize,
) {
    assert!(rows > 0 && columns > 0 && inner > 0);
    assert!(result.len() >= rows * columns);
    assert!(left.len() >= (rows - 1) * left_stride + inner);
    assert!(right.len() > (inner - 1) * right_rows + (columns - 1) * right_columns);
    // SAFETY: the assertions above bound every index gemm derives from these dimensions and
    // strides, and `result` is exclusively borrowed.
    unsafe {
        gemm::gemm(
            rows,
            columns,
            inner,
            result.as_mut_ptr(),
            1,
            columns as isize,
            false,
            left.as_ptr(),
            1,
            left_stride as isize,
            right.as_ptr(),
            right_columns as isize,
            right_rows as isize,
            0.0,
            1.0,
            false,
            false,
            false,
            gemm::Parallelism::None,
        );
    }
}

fn add(into: &mut [f32], other: &[f32]) {
    for (a, b) in into.iter_mut().zip(other) {
        *a += b;
    }
}

fn softmax(row: &mut [f32], scale: f32) {
    // Fixed-width lanes let the compiler vectorise the reductions.
    const LANES: usize = 8;
    let mut highest = [f32::MIN; LANES];
    let blocks = row.chunks_exact(LANES);
    let rest = blocks.remainder().iter().fold(f32::MIN, |a, b| a.max(*b));
    for block in blocks {
        for (best, value) in highest.iter_mut().zip(block) {
            *best = if *value > *best { *value } else { *best };
        }
    }
    let highest = highest.iter().fold(rest, |a, b| a.max(*b));
    let mut totals = [0f32; LANES];
    let mut blocks = row.chunks_exact_mut(LANES);
    for block in &mut blocks {
        for (total, value) in totals.iter_mut().zip(block) {
            *value = exp((*value - highest) * scale);
            *total += *value;
        }
    }
    let mut total = totals.iter().sum::<f32>();
    for value in blocks.into_remainder() {
        *value = exp((*value - highest) * scale);
        total += *value;
    }
    let inverse = 1.0 / total;
    row.iter_mut().for_each(|value| *value *= inverse);
}

/// e^x for x <= 0, accurate to about 1e-6. Branch- and cast-free so that it vectorises:
/// adding 1.5 * 2^23 leaves the rounded integer in the low mantissa bits.
#[inline(always)]
fn exp(x: f32) -> f32 {
    const ROUND: f32 = 12_582_912.0;
    let x = if x > -87.0 { x } else { -87.0 } * std::f32::consts::LOG2_E;
    let shifted = x + ROUND;
    let f = (x - (shifted - ROUND)) * std::f32::consts::LN_2;
    let series = 1.0
        + f * (1.0
            + f * (0.5 + f * (1.0 / 6.0 + f * (1.0 / 24.0 + f * (1.0 / 120.0 + f / 720.0)))));
    let exponent = shifted.to_bits().wrapping_add(127) << 23;
    f32::from_bits(exponent) * series
}

/// Exact (erf-based) GELU, read from a table with linear interpolation.
fn gelu(x: f32) -> f32 {
    const LIMIT: f32 = 6.0;
    const STEPS: usize = 4096;
    static TABLE: LazyLock<Vec<f32>> = LazyLock::new(|| {
        (0..=STEPS + 1)
            .map(|step| {
                let x = f64::from(LIMIT) * (2.0 * step as f64 / STEPS as f64 - 1.0);
                (x * normal_cdf(x)) as f32
            })
            .collect()
    });
    if x >= LIMIT {
        return x;
    }
    if x <= -LIMIT {
        return 0.0;
    }
    let position = (x + LIMIT) * (STEPS as f32 / (2.0 * LIMIT));
    let step = position as usize;
    let (low, high) = (TABLE[step], TABLE[step + 1]);
    low + (high - low) * (position - step as f32)
}

/// Standard normal CDF by its Taylor series around zero (converges well for |x| <= 6).
fn normal_cdf(x: f64) -> f64 {
    let (mut term, mut sum, mut n) = (x, x, 1.0);
    while term.abs() > 1e-17 * sum.abs().max(1e-300) && n < 400.0 {
        term *= x * x / (2.0 * n + 1.0);
        sum += term;
        n += 1.0;
    }
    0.5 + sum * (-x * x / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt()
}

struct Weights<'a> {
    tensors: std::collections::HashMap<&'a str, onnx::Tensor<'a>>,
}

type Parts = (QuantizedRows, QuantizedRows, Vec<f32>, Norm, Vec<Layer>);

impl Weights<'_> {
    fn assemble(&self, map: &[u8]) -> Result<Parts> {
        // The exporter named the weight matrices by graph position: six per layer, in the
        // order query, key, value, attention output, expand, contract.
        let mut numbers: Vec<u32> = self
            .tensors
            .keys()
            .filter_map(|name| {
                name.strip_prefix("onnx::MatMul_")?
                    .strip_suffix("_quantized")?
                    .parse()
                    .ok()
            })
            .collect();
        numbers.sort_unstable();
        if numbers.len() != LAYERS * 6 {
            bail!("unexpected model structure");
        }
        let layers = (0..LAYERS)
            .map(|layer| {
                let matrix = |index: usize, bias: &str, inputs, outputs| {
                    self.dense(
                        numbers[layer * 6 + index],
                        &format!("encoder.layer.{layer}.{bias}.bias"),
                        inputs,
                        outputs,
                    )
                };
                let norm = |name: &str| self.norm(&format!("encoder.layer.{layer}.{name}"));
                const D: usize = DIMENSIONS;
                Ok(Layer {
                    query: matrix(0, "attention.self.query", D, D)?,
                    key: matrix(1, "attention.self.key", D, D)?,
                    value: matrix(2, "attention.self.value", D, D)?,
                    attention_output: matrix(3, "attention.output.dense", D, D)?,
                    attention_norm: norm("attention.output.LayerNorm")?,
                    expand: matrix(4, "intermediate.dense", D, FEED_FORWARD)?,
                    contract: matrix(5, "output.dense", FEED_FORWARD, D)?,
                    output_norm: norm("output.LayerNorm")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let mut token_type = vec![0f32; DIMENSIONS];
        self.rows(map, "embeddings.token_type_embeddings.weight", 2)?
            .add(map, 0, &mut token_type);
        Ok((
            self.rows(map, "embeddings.word_embeddings.weight", VOCABULARY)?,
            self.rows(map, "embeddings.position_embeddings.weight", MAX_TOKENS)?,
            token_type,
            self.norm("embeddings.LayerNorm")?,
            layers,
        ))
    }

    fn get(&self, name: &str) -> Result<&onnx::Tensor<'_>> {
        self.tensors
            .get(name)
            .ok_or_else(|| Error(format!("missing tensor {name}")))
    }

    fn floats(&self, name: &str, length: usize) -> Result<Vec<f32>> {
        let values = self.get(name)?.floats();
        if values.len() != length {
            bail!("unexpected size of tensor {name}");
        }
        Ok(values)
    }

    fn norm(&self, name: &str) -> Result<Norm> {
        Ok(Norm {
            weight: self.floats(&format!("{name}.weight"), DIMENSIONS)?,
            bias: self.floats(&format!("{name}.bias"), DIMENSIONS)?,
        })
    }

    /// Expand a per-column-quantized signed 8-bit matrix to floats.
    fn dense(&self, number: u32, bias: &str, inputs: usize, outputs: usize) -> Result<Dense> {
        let name = format!("onnx::MatMul_{number}");
        let raw = self.get(&format!("{name}_quantized"))?.raw;
        let scale = self.floats(&format!("{name}_scale"), outputs)?;
        let zero = self.get(&format!("{name}_zero_point"))?.integers();
        if raw.len() != inputs * outputs || zero.len() != outputs {
            bail!("unexpected size of tensor {name}");
        }
        let mut weight = Vec::with_capacity(raw.len());
        for row in raw.chunks_exact(outputs) {
            for ((byte, scale), zero) in row.iter().zip(&scale).zip(zero) {
                weight.push((f32::from(*byte as i8) - *zero as f32) * scale);
            }
        }
        Ok(Dense {
            weight,
            bias: self.floats(bias, outputs)?,
            inputs,
        })
    }

    fn rows(&self, map: &[u8], name: &str, rows: usize) -> Result<QuantizedRows> {
        let raw = self.get(&format!("{name}_quantized"))?.raw;
        let zero = self.get(&format!("{name}_zero_point"))?.integers();
        if raw.len() != rows * DIMENSIONS || zero.len() != 1 {
            bail!("unexpected size of tensor {name}");
        }
        Ok(QuantizedRows {
            start: raw.as_ptr() as usize - map.as_ptr() as usize,
            scale: self.floats(&format!("{name}_scale"), 1)?[0],
            zero: zero[0] as f32,
        })
    }
}

/// Just enough of the ONNX (protobuf) format to list the weight tensors.
mod onnx {
    use std::collections::HashMap;

    use crate::error::{Error, Result};

    #[derive(Default)]
    pub struct Tensor<'a> {
        pub raw: &'a [u8],
        float_data: Vec<f32>,
        int_data: Vec<i32>,
    }

    impl Tensor<'_> {
        pub fn floats(&self) -> Vec<f32> {
            if self.raw.is_empty() {
                return self.float_data.clone();
            }
            self.raw
                .chunks_exact(4)
                .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
                .collect()
        }

        pub fn integers(&self) -> &[i32] {
            &self.int_data
        }
    }

    enum Field<'a> {
        Number(u64),
        Fixed(&'a [u8]),
        Bytes(&'a [u8]),
    }

    struct Reader<'a>(&'a [u8]);

    impl<'a> Reader<'a> {
        fn take(&mut self, length: usize) -> Option<&'a [u8]> {
            let (head, tail) = self.0.split_at_checked(length)?;
            self.0 = tail;
            Some(head)
        }

        fn number(&mut self) -> Option<u64> {
            let mut value = 0u64;
            for shift in (0..64).step_by(7) {
                let byte = self.take(1)?[0];
                value |= u64::from(byte & 0x7f) << shift;
                if byte & 0x80 == 0 {
                    return Some(value);
                }
            }
            None
        }

        fn field(&mut self) -> Option<(u64, Field<'a>)> {
            let key = self.number()?;
            let field = match key & 7 {
                0 => Field::Number(self.number()?),
                1 => Field::Fixed(self.take(8)?),
                2 => {
                    let length = self.number()?;
                    Field::Bytes(self.take(usize::try_from(length).ok()?)?)
                }
                5 => Field::Fixed(self.take(4)?),
                _ => return None,
            };
            Some((key >> 3, field))
        }
    }

    /// Visit every field of a message; `None` when the bytes are not valid protobuf.
    fn visit<'a>(
        bytes: &'a [u8],
        mut each: impl FnMut(u64, Field<'a>) -> Option<()>,
    ) -> Option<()> {
        let mut reader = Reader(bytes);
        while !reader.0.is_empty() {
            let (number, field) = reader.field()?;
            each(number, field)?;
        }
        Some(())
    }

    fn tensor(bytes: &[u8]) -> Option<(&str, Tensor<'_>)> {
        let mut name = "";
        let mut tensor = Tensor::default();
        visit(bytes, |number, field| {
            match (number, field) {
                (4, Field::Bytes(packed)) => tensor.float_data.extend(
                    packed
                        .chunks_exact(4)
                        .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())),
                ),
                (4, Field::Fixed(bytes)) => tensor
                    .float_data
                    .push(f32::from_le_bytes(bytes.try_into().ok()?)),
                (5, Field::Bytes(packed)) => {
                    let mut reader = Reader(packed);
                    while !reader.0.is_empty() {
                        tensor.int_data.push(reader.number()? as i32);
                    }
                }
                (5, Field::Number(value)) => tensor.int_data.push(value as i32),
                (8, Field::Bytes(bytes)) => name = std::str::from_utf8(bytes).ok()?,
                (9, Field::Bytes(bytes)) => tensor.raw = bytes,
                _ => {}
            }
            Some(())
        })?;
        Some((name, tensor))
    }

    pub fn tensors(file: &[u8]) -> Result<HashMap<&str, Tensor<'_>>> {
        const GRAPH: u64 = 7;
        const INITIALIZER: u64 = 5;
        let mut found = HashMap::new();
        visit(file, |number, field| {
            if let (GRAPH, Field::Bytes(graph)) = (number, field) {
                visit(graph, |number, field| {
                    if let (INITIALIZER, Field::Bytes(bytes)) = (number, field) {
                        let (name, tensor) = tensor(bytes)?;
                        found.insert(name, tensor);
                    }
                    Some(())
                })?;
            }
            Some(())
        })
        .ok_or_else(|| Error::new("not a readable ONNX file"))?;
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approximations_are_close_to_the_exact_functions() {
        for step in 0..2000 {
            let x = -20.0 * step as f32 / 2000.0;
            assert!((exp(x) - x.exp()).abs() < 2e-6, "exp({x})");
        }
        // Reference values of x * Phi(x).
        for (x, expected) in [
            (0.0, 0.0),
            (1.0, 0.841_345),
            (-1.0, -0.158_655),
            (2.5, 2.484_476),
            (-3.0, -0.004_050),
            (9.0, 9.0),
        ] {
            assert!((gelu(x) - expected).abs() < 1e-5, "gelu({x}) = {}", gelu(x));
        }
    }

    #[test]
    fn damaged_model_files_are_errors_not_crashes() {
        assert!(onnx::tensors(&[0x3a, 0xff, 0xff, 0x01]).is_err());
        assert!(onnx::tensors(b"definitely not a model").is_err());
    }
}
