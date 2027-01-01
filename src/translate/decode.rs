//! Opus-MT（Marian）批处理与 KV 缓存解码器。
//!
//! 同时支持合并式 KV 缓存模型（`decoder_model_merged_*.onnx`）与无缓存旧版模型，
//! 并在多段贪心解码中动态压缩已结束的序列，在单词束搜索中按束宽批量前向。

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use ort::session::{Session, SessionInputValue, SessionOutputs};
use ort::value::{DynValue, Tensor, TensorRef};

use super::TranslateError;

/// 贪心在个别短词上会输出“舒服 舒适”这类并列近义词；此时用小束宽搜索重选一个候选。
pub(super) const BEAM_SIZE: usize = 4;

/// 合并式解码器（`decoder_model_merged_*.onnx`）的 KV 缓存 I/O 规格。
pub(super) struct DecoderKvSpec {
    pub num_layers: usize,
    pub num_heads: usize,
    pub head_dim: usize,
    past_dec_k: Vec<String>,
    past_dec_v: Vec<String>,
    past_enc_k: Vec<String>,
    past_enc_v: Vec<String>,
    present_dec_k: Vec<String>,
    present_dec_v: Vec<String>,
    present_enc_k: Vec<String>,
    present_enc_v: Vec<String>,
}

impl DecoderKvSpec {
    pub(super) fn detect(decoder: &Session) -> Option<Self> {
        let input_names: HashSet<&str> = decoder.inputs().iter().map(|i| i.name()).collect();
        let output_names: HashSet<&str> = decoder.outputs().iter().map(|o| o.name()).collect();
        if !input_names.contains("use_cache_branch") {
            return None;
        }
        let first_kv = decoder
            .inputs()
            .iter()
            .find(|input| input.name() == "past_key_values.0.decoder.key")?;
        let shape = first_kv.dtype().tensor_shape()?;
        if shape.len() != 4 || shape[1] <= 0 || shape[3] <= 0 {
            return None;
        }
        let num_heads = shape[1] as usize;
        let head_dim = shape[3] as usize;

        let mut past_dec_k = Vec::new();
        let mut past_dec_v = Vec::new();
        let mut past_enc_k = Vec::new();
        let mut past_enc_v = Vec::new();
        let mut present_dec_k = Vec::new();
        let mut present_dec_v = Vec::new();
        let mut present_enc_k = Vec::new();
        let mut present_enc_v = Vec::new();

        let mut layer = 0usize;
        loop {
            let pdk = format!("past_key_values.{layer}.decoder.key");
            let pdv = format!("past_key_values.{layer}.decoder.value");
            let pek = format!("past_key_values.{layer}.encoder.key");
            let pev = format!("past_key_values.{layer}.encoder.value");
            let odk = format!("present.{layer}.decoder.key");
            let odv = format!("present.{layer}.decoder.value");
            let oek = format!("present.{layer}.encoder.key");
            let oev = format!("present.{layer}.encoder.value");
            let has_all = input_names.contains(pdk.as_str())
                && input_names.contains(pdv.as_str())
                && input_names.contains(pek.as_str())
                && input_names.contains(pev.as_str())
                && output_names.contains(odk.as_str())
                && output_names.contains(odv.as_str())
                && output_names.contains(oek.as_str())
                && output_names.contains(oev.as_str());
            if !has_all {
                break;
            }
            past_dec_k.push(pdk);
            past_dec_v.push(pdv);
            past_enc_k.push(pek);
            past_enc_v.push(pev);
            present_dec_k.push(odk);
            present_dec_v.push(odv);
            present_enc_k.push(oek);
            present_enc_v.push(oev);
            layer += 1;
        }
        if layer == 0 {
            return None;
        }
        Some(Self {
            num_layers: layer,
            num_heads,
            head_dim,
            past_dec_k,
            past_dec_v,
            past_enc_k,
            past_enc_v,
            present_dec_k,
            present_dec_v,
            present_enc_k,
            present_enc_v,
        })
    }
}

/// 若尾部出现周期为 1..=3 的连续重复，返回周期长度。
pub(super) fn trailing_repeat_period(tokens: &[i64]) -> Option<usize> {
    for period in 1..=3 {
        if tokens.len() < period * 2 {
            continue;
        }
        let len = tokens.len();
        if tokens[len - period..len] == tokens[len - period * 2..len - period] {
            return Some(period);
        }
    }
    None
}

/// 将多段输入按 token 长度升序分组，避免极短标签与长段落混在同一批造成过多填充。
pub(super) fn plan_batches(lengths: &[usize], max_batch_size: usize) -> Vec<Vec<usize>> {
    if lengths.is_empty() {
        return Vec::new();
    }
    let max_batch_size = max_batch_size.max(1);
    let mut order: Vec<usize> = (0..lengths.len()).collect();
    order.sort_by_key(|&idx| lengths[idx]);

    let mut batches = Vec::new();
    let mut current = Vec::new();
    let mut min_len = 0usize;
    for idx in order {
        let len = lengths[idx];
        if !current.is_empty() && (current.len() >= max_batch_size || len > min_len * 2 + 16) {
            batches.push(std::mem::take(&mut current));
        }
        if current.is_empty() {
            min_len = len;
        }
        current.push(idx);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

fn argmax_logits(logits: &[f32], pad_token_id: i64) -> i64 {
    let mut best_id = 0usize;
    let mut best_score = f32::NEG_INFINITY;
    for (index, &score) in logits.iter().enumerate() {
        if index as i64 == pad_token_id {
            continue;
        }
        if score > best_score {
            best_score = score;
            best_id = index;
        }
    }
    best_id as i64
}

fn gather_rows<T: Copy>(data: &[T], row_len: usize, indices: &[usize]) -> Vec<T> {
    let mut out = Vec::with_capacity(indices.len() * row_len);
    for &idx in indices {
        let start = idx * row_len;
        out.extend_from_slice(&data[start..start + row_len]);
    }
    out
}

fn gather_hidden_tensor(
    hidden: &DynValue,
    enc_len: usize,
    d_model: usize,
    indices: &[usize],
) -> Result<DynValue, TranslateError> {
    let (_, data) = hidden.try_extract_tensor::<f32>()?;
    let gathered = gather_rows(data, enc_len * d_model, indices);
    Ok(Tensor::from_array(([indices.len(), enc_len, d_model], gathered))?.into_dyn())
}

fn gather_kv_tensor(value: &DynValue, indices: &[usize]) -> Result<DynValue, TranslateError> {
    let (shape, data) = value.try_extract_tensor::<f32>()?;
    let d1 = shape[1] as usize;
    let d2 = shape[2] as usize;
    let d3 = shape[3] as usize;
    let gathered = gather_rows(data, d1 * d2 * d3, indices);
    Ok(Tensor::from_array(([indices.len(), d1, d2, d3], gathered))?.into_dyn())
}

fn gather_kv_vec(tensors: &[DynValue], indices: &[usize]) -> Result<Vec<DynValue>, TranslateError> {
    tensors
        .iter()
        .map(|tensor| gather_kv_tensor(tensor, indices))
        .collect()
}

fn is_identity_slots(indices: &[usize], len: usize) -> bool {
    indices.len() == len && indices.iter().enumerate().all(|(pos, &idx)| pos == idx)
}

#[allow(clippy::too_many_arguments)]
fn run_decoder_kv_step<'a>(
    decoder: &'a mut Session,
    kv_spec: &DecoderKvSpec,
    batch_size: usize,
    enc_len: usize,
    enc_mask: &[i64],
    decoder_tokens: &[i64],
    hidden: &DynValue,
    use_cache: bool,
    dec_kv: Option<&[DynValue]>,
    enc_kv: Option<&[DynValue]>,
) -> Result<SessionOutputs<'a>, TranslateError> {
    let empty_f32: &[f32] = &[];
    let mut inputs: Vec<(Cow<'_, str>, SessionInputValue<'_>)> =
        Vec::with_capacity(4 + kv_spec.num_layers * 4);
    inputs.push((
        Cow::Borrowed("encoder_attention_mask"),
        TensorRef::from_array_view(([batch_size, enc_len], enc_mask))?.into(),
    ));
    inputs.push((
        Cow::Borrowed("input_ids"),
        TensorRef::from_array_view(([batch_size, 1usize], decoder_tokens))?.into(),
    ));
    inputs.push((Cow::Borrowed("encoder_hidden_states"), hidden.into()));
    inputs.push((
        Cow::Borrowed("use_cache_branch"),
        Tensor::from_array(([1usize], vec![use_cache]))?.into(),
    ));

    if use_cache {
        let dec_kv = dec_kv.expect("decoder KV cache present when use_cache=true");
        let enc_kv = enc_kv.expect("encoder KV cache present when use_cache=true");
        for layer in 0..kv_spec.num_layers {
            inputs.push((
                Cow::Borrowed(kv_spec.past_dec_k[layer].as_str()),
                (&dec_kv[layer * 2]).into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_dec_v[layer].as_str()),
                (&dec_kv[layer * 2 + 1]).into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_enc_k[layer].as_str()),
                (&enc_kv[layer * 2]).into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_enc_v[layer].as_str()),
                (&enc_kv[layer * 2 + 1]).into(),
            ));
        }
    } else {
        let empty_shape = [batch_size, kv_spec.num_heads, 0usize, kv_spec.head_dim];
        for layer in 0..kv_spec.num_layers {
            inputs.push((
                Cow::Borrowed(kv_spec.past_dec_k[layer].as_str()),
                TensorRef::from_array_view((empty_shape, empty_f32))?.into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_dec_v[layer].as_str()),
                TensorRef::from_array_view((empty_shape, empty_f32))?.into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_enc_k[layer].as_str()),
                TensorRef::from_array_view((empty_shape, empty_f32))?.into(),
            ));
            inputs.push((
                Cow::Borrowed(kv_spec.past_enc_v[layer].as_str()),
                TensorRef::from_array_view((empty_shape, empty_f32))?.into(),
            ));
        }
    }

    Ok(decoder.run(inputs)?)
}

fn take_present_kv(
    outputs: &mut SessionOutputs<'_>,
    k_names: &[String],
    v_names: &[String],
) -> Result<Vec<DynValue>, TranslateError> {
    let mut kv = Vec::with_capacity(k_names.len() * 2);
    for (k_name, v_name) in k_names.iter().zip(v_names.iter()) {
        let k = outputs
            .remove(k_name.as_str())
            .ok_or_else(|| TranslateError::Config(format!("decoder output missing {k_name}")))?;
        let v = outputs
            .remove(v_name.as_str())
            .ok_or_else(|| TranslateError::Config(format!("decoder output missing {v_name}")))?;
        kv.push(k);
        kv.push(v);
    }
    Ok(kv)
}

fn extract_last_step_logits<'a>(
    outputs: &'a SessionOutputs<'_>,
    expected_batch: usize,
) -> Result<(usize, usize, &'a [f32]), TranslateError> {
    let logits = outputs
        .get("logits")
        .ok_or_else(|| TranslateError::Config("decoder output missing logits".into()))?;
    let (shape, data) = logits.try_extract_tensor::<f32>()?;
    let dims: Vec<i64> = shape.iter().copied().collect();
    if dims.len() != 3 || dims[0] as usize != expected_batch || dims[1] <= 0 || dims[2] <= 0 {
        return Err(TranslateError::Config(format!(
            "unexpected decoder output shape: {dims:?}"
        )));
    }
    Ok((dims[1] as usize, dims[2] as usize, data))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn greedy_decode_batch_kv(
    decoder: &mut Session,
    kv_spec: &DecoderKvSpec,
    mut hidden: DynValue,
    mut enc_mask: Vec<i64>,
    enc_len: usize,
    d_model: usize,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: &[usize],
    cancel: &AtomicBool,
) -> Result<Vec<Vec<i64>>, TranslateError> {
    let total = max_steps.len();
    let max_all_steps = max_steps.iter().copied().max().unwrap_or(0);
    let mut generated = vec![Vec::new(); total];
    let mut active: Vec<usize> = (0..total).collect();
    let mut cur_tokens = vec![start_token_id; total];
    let mut dec_kv: Option<Vec<DynValue>> = None;
    let mut enc_kv: Option<Vec<DynValue>> = None;

    for step in 0..max_all_steps {
        if active.is_empty() {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let cur_b = active.len();
        let use_cache = step > 0;
        let mut outputs = run_decoder_kv_step(
            decoder,
            kv_spec,
            cur_b,
            enc_len,
            &enc_mask,
            &cur_tokens,
            &hidden,
            use_cache,
            dec_kv.as_deref(),
            enc_kv.as_deref(),
        )?;

        let mut keep_slots = Vec::with_capacity(cur_b);
        let mut next_tokens = Vec::with_capacity(cur_b);
        {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            for (slot, &item_idx) in active.iter().enumerate() {
                let row_offset = (slot * steps + (steps - 1)) * vocab;
                let token = argmax_logits(&data[row_offset..row_offset + vocab], pad_token_id);
                if token == eos_token_id {
                    continue;
                }
                let seq = &mut generated[item_idx];
                seq.push(token);
                if let Some(period) = trailing_repeat_period(seq) {
                    let keep = seq.len() - period;
                    seq.truncate(keep);
                    continue;
                }
                if seq.len() >= max_steps[item_idx] {
                    continue;
                }
                keep_slots.push(slot);
                next_tokens.push(token);
            }
        }
        if keep_slots.is_empty() {
            break;
        }

        let mut next_dec_kv =
            take_present_kv(&mut outputs, &kv_spec.present_dec_k, &kv_spec.present_dec_v)?;
        let mut next_enc_kv = if step == 0 {
            take_present_kv(&mut outputs, &kv_spec.present_enc_k, &kv_spec.present_enc_v)?
        } else {
            enc_kv.take().expect("encoder KV cache initialized at step 0")
        };
        drop(outputs);

        // 有短段提前结束时立即压缩批次，避免后续步骤继续为已完成段落付费。
        if keep_slots.len() < cur_b {
            next_dec_kv = gather_kv_vec(&next_dec_kv, &keep_slots)?;
            next_enc_kv = gather_kv_vec(&next_enc_kv, &keep_slots)?;
            hidden = gather_hidden_tensor(&hidden, enc_len, d_model, &keep_slots)?;
            enc_mask = gather_rows(&enc_mask, enc_len, &keep_slots);
            active = keep_slots.iter().map(|&slot| active[slot]).collect();
        }
        dec_kv = Some(next_dec_kv);
        enc_kv = Some(next_enc_kv);
        cur_tokens = next_tokens;
    }

    Ok(generated)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn greedy_decode_batch_legacy(
    decoder: &mut Session,
    mut hidden: DynValue,
    mut enc_mask: Vec<i64>,
    enc_len: usize,
    d_model: usize,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: &[usize],
    cancel: &AtomicBool,
) -> Result<Vec<Vec<i64>>, TranslateError> {
    let total = max_steps.len();
    let max_all_steps = max_steps.iter().copied().max().unwrap_or(0);
    let mut generated = vec![Vec::new(); total];
    let mut active: Vec<usize> = (0..total).collect();
    let mut decoder_ids: Vec<Vec<i64>> = vec![vec![start_token_id]; total];

    for _ in 0..max_all_steps {
        if active.is_empty() {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let cur_b = active.len();
        let dec_len = decoder_ids[0].len();
        let mut flat_dec_ids = Vec::with_capacity(cur_b * dec_len);
        for row in &decoder_ids {
            flat_dec_ids.extend_from_slice(row);
        }

        let outputs = {
            let decoder_inputs = ort::inputs![
                "encoder_attention_mask" => TensorRef::from_array_view(([cur_b, enc_len], enc_mask.as_slice()))?,
                "input_ids" => TensorRef::from_array_view(([cur_b, dec_len], flat_dec_ids.as_slice()))?,
                "encoder_hidden_states" => &hidden,
            ];
            decoder.run(decoder_inputs)?
        };
        let mut keep_slots = Vec::with_capacity(cur_b);
        let mut next_tokens = Vec::with_capacity(cur_b);
        {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            for (slot, &item_idx) in active.iter().enumerate() {
                let row_offset = (slot * steps + (steps - 1)) * vocab;
                let token = argmax_logits(&data[row_offset..row_offset + vocab], pad_token_id);
                if token == eos_token_id {
                    continue;
                }
                let seq = &mut generated[item_idx];
                seq.push(token);
                if let Some(period) = trailing_repeat_period(seq) {
                    let keep = seq.len() - period;
                    seq.truncate(keep);
                    continue;
                }
                if seq.len() >= max_steps[item_idx] {
                    continue;
                }
                keep_slots.push(slot);
                next_tokens.push(token);
            }
        }
        drop(outputs);
        if keep_slots.is_empty() {
            break;
        }
        if keep_slots.len() < cur_b {
            hidden = gather_hidden_tensor(&hidden, enc_len, d_model, &keep_slots)?;
            enc_mask = gather_rows(&enc_mask, enc_len, &keep_slots);
            active = keep_slots.iter().map(|&slot| active[slot]).collect();
            let mut next_dec_ids = Vec::with_capacity(keep_slots.len());
            for (&slot, token) in keep_slots.iter().zip(next_tokens) {
                let mut row = decoder_ids[slot].clone();
                row.push(token);
                next_dec_ids.push(row);
            }
            decoder_ids = next_dec_ids;
        } else {
            for (row, token) in decoder_ids.iter_mut().zip(next_tokens) {
                row.push(token);
            }
        }
    }

    Ok(generated)
}

struct Beam {
    decoder_ids: Vec<i64>,
    generated: Vec<i64>,
    score: f32,
    parent_slot: usize,
}

fn finish_beam_search(beams: Vec<Beam>, finished: Vec<(f32, Vec<i64>)>) -> Vec<i64> {
    if finished.is_empty() {
        return beams
            .into_iter()
            .next()
            .map(|beam| beam.generated)
            .unwrap_or_default();
    }
    finished
        .into_iter()
        .max_by(|left, right| {
            let left_score = left.0 / (left.1.len() + 1) as f32;
            let right_score = right.0 / (right.1.len() + 1) as f32;
            left_score.total_cmp(&right_score)
        })
        .map(|(_, generated)| generated)
        .unwrap_or_default()
}

fn expand_beams(
    beams: &[Beam],
    logits_data: &[f32],
    steps: usize,
    vocab: usize,
    eos_token_id: i64,
    pad_token_id: i64,
    finished: &mut Vec<(f32, Vec<i64>)>,
) -> Vec<Beam> {
    let mut next = Vec::new();
    for (slot, beam) in beams.iter().enumerate() {
        let row_offset = (slot * steps + (steps - 1)) * vocab;
        let row_logits = &logits_data[row_offset..row_offset + vocab];
        for (token, logp) in top_log_probs(row_logits, pad_token_id, BEAM_SIZE) {
            let score = beam.score + logp;
            if token == eos_token_id {
                finished.push((score, beam.generated.clone()));
                continue;
            }
            let mut generated = beam.generated.clone();
            generated.push(token);
            if let Some(period) = trailing_repeat_period(&generated) {
                let keep = generated.len() - period;
                generated.truncate(keep);
                finished.push((score, generated));
                continue;
            }
            let mut decoder_ids = beam.decoder_ids.clone();
            decoder_ids.push(token);
            next.push(Beam {
                decoder_ids,
                generated,
                score,
                parent_slot: slot,
            });
        }
    }
    next.sort_by(|left, right| right.score.total_cmp(&left.score));
    next.truncate(BEAM_SIZE);
    next
}

#[allow(clippy::too_many_arguments)]
pub(super) fn beam_decode_kv(
    decoder: &mut Session,
    kv_spec: &DecoderKvSpec,
    base_hidden: DynValue,
    base_mask: &[i64],
    enc_len: usize,
    d_model: usize,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: usize,
    cancel: &AtomicBool,
) -> Result<Vec<i64>, TranslateError> {
    let mut beams = vec![Beam {
        decoder_ids: vec![start_token_id],
        generated: Vec::new(),
        score: 0.0,
        parent_slot: 0,
    }];
    let mut finished: Vec<(f32, Vec<i64>)> = Vec::new();
    let mut dec_kv: Option<Vec<DynValue>> = None;
    let mut base_enc_kv: Option<Vec<DynValue>> = None;
    // 复用按当前束宽复制后的 encoder 状态，避免束宽不变时每步重复拷贝。
    let mut cached_enc: Option<(usize, Vec<DynValue>, DynValue, Vec<i64>)> = None;

    for step in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let cur_b = beams.len();
        let cur_tokens: Vec<i64> = beams
            .iter()
            .map(|beam| *beam.decoder_ids.last().unwrap_or(&start_token_id))
            .collect();
        let use_cache = step > 0;
        let mut outputs = if use_cache {
            let need_rebuild = cached_enc.as_ref().is_none_or(|(b, _, _, _)| *b != cur_b);
            if need_rebuild {
                let repeat_zero = vec![0usize; cur_b];
                let enc_kv_k = gather_kv_vec(
                    base_enc_kv
                        .as_deref()
                        .expect("base encoder KV initialized at step 0"),
                    &repeat_zero,
                )?;
                let hidden_k = gather_hidden_tensor(&base_hidden, enc_len, d_model, &repeat_zero)?;
                let mask_k = gather_rows(base_mask, enc_len, &repeat_zero);
                cached_enc = Some((cur_b, enc_kv_k, hidden_k, mask_k));
            }
            let (_, enc_kv_k, hidden_k, mask_k) = cached_enc.as_ref().unwrap();
            run_decoder_kv_step(
                decoder,
                kv_spec,
                cur_b,
                enc_len,
                mask_k,
                &cur_tokens,
                hidden_k,
                true,
                dec_kv.as_deref(),
                Some(enc_kv_k.as_slice()),
            )?
        } else {
            run_decoder_kv_step(
                decoder,
                kv_spec,
                1,
                enc_len,
                base_mask,
                &cur_tokens,
                &base_hidden,
                false,
                None,
                None,
            )?
        };

        let next = {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            expand_beams(
                &beams,
                data,
                steps,
                vocab,
                eos_token_id,
                pad_token_id,
                &mut finished,
            )
        };
        if next.is_empty() || finished.len() >= BEAM_SIZE {
            beams = next;
            break;
        }

        let step_dec_kv =
            take_present_kv(&mut outputs, &kv_spec.present_dec_k, &kv_spec.present_dec_v)?;
        if step == 0 {
            base_enc_kv = Some(take_present_kv(
                &mut outputs,
                &kv_spec.present_enc_k,
                &kv_spec.present_enc_v,
            )?);
        }
        drop(outputs);

        let parent_slots: Vec<usize> = next.iter().map(|beam| beam.parent_slot).collect();
        dec_kv = Some(if is_identity_slots(&parent_slots, cur_b) {
            step_dec_kv
        } else {
            gather_kv_vec(&step_dec_kv, &parent_slots)?
        });
        beams = next;
    }

    Ok(finish_beam_search(beams, finished))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn beam_decode_legacy(
    decoder: &mut Session,
    base_hidden: &DynValue,
    base_mask: &[i64],
    enc_len: usize,
    d_model: usize,
    start_token_id: i64,
    eos_token_id: i64,
    pad_token_id: i64,
    max_steps: usize,
    cancel: &AtomicBool,
) -> Result<Vec<i64>, TranslateError> {
    let mut beams = vec![Beam {
        decoder_ids: vec![start_token_id],
        generated: Vec::new(),
        score: 0.0,
        parent_slot: 0,
    }];
    let mut finished: Vec<(f32, Vec<i64>)> = Vec::new();
    let mut cached_enc: Option<(usize, DynValue, Vec<i64>)> = None;

    for _ in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let cur_b = beams.len();
        let dec_len = beams[0].decoder_ids.len();
        let mut flat_dec_ids = Vec::with_capacity(cur_b * dec_len);
        for beam in &beams {
            flat_dec_ids.extend_from_slice(&beam.decoder_ids);
        }
        let outputs = if cur_b == 1 {
            let decoder_inputs = ort::inputs![
                "encoder_attention_mask" => TensorRef::from_array_view(([1usize, enc_len], base_mask))?,
                "input_ids" => TensorRef::from_array_view(([1usize, dec_len], flat_dec_ids.as_slice()))?,
                "encoder_hidden_states" => base_hidden,
            ];
            decoder.run(decoder_inputs)?
        } else {
            if cached_enc.as_ref().is_none_or(|(b, _, _)| *b != cur_b) {
                let repeat_zero = vec![0usize; cur_b];
                let hidden_k = gather_hidden_tensor(base_hidden, enc_len, d_model, &repeat_zero)?;
                let mask_k = gather_rows(base_mask, enc_len, &repeat_zero);
                cached_enc = Some((cur_b, hidden_k, mask_k));
            }
            let (_, hidden_k, mask_k) = cached_enc.as_ref().unwrap();
            let decoder_inputs = ort::inputs![
                "encoder_attention_mask" => TensorRef::from_array_view(([cur_b, enc_len], mask_k.as_slice()))?,
                "input_ids" => TensorRef::from_array_view(([cur_b, dec_len], flat_dec_ids.as_slice()))?,
                "encoder_hidden_states" => hidden_k,
            ];
            decoder.run(decoder_inputs)?
        };
        let next = {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            expand_beams(
                &beams,
                data,
                steps,
                vocab,
                eos_token_id,
                pad_token_id,
                &mut finished,
            )
        };
        beams = next;
        if beams.is_empty() || finished.len() >= BEAM_SIZE {
            break;
        }
    }

    Ok(finish_beam_search(beams, finished))
}

fn top_log_probs(logits: &[f32], pad_token_id: i64, count: usize) -> Vec<(i64, f32)> {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f64 = logits
        .iter()
        .map(|&score| f64::from(score - max).exp())
        .sum();
    let normalizer = f64::from(max) + sum.ln();
    let mut best: Vec<(i64, f32)> = Vec::with_capacity(count);
    for (index, &score) in logits.iter().enumerate() {
        if index as i64 == pad_token_id {
            continue;
        }
        let logp = (f64::from(score) - normalizer) as f32;
        if best.len() < count || logp > best.last().map_or(f32::NEG_INFINITY, |item| item.1) {
            let position = best.partition_point(|item| item.1 > logp);
            best.insert(position, (index as i64, logp));
            if best.len() > count {
                best.pop();
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_batches_by_sorted_length_and_splits_disparate_lengths() {
        assert!(plan_batches(&[], 8).is_empty());
        // 短词与长段落长度差异过大时拆分，避免短词被填充到长段落宽度。
        let batches = plan_batches(&[80, 3, 10, 4, 85], 4);
        assert_eq!(batches, vec![vec![1, 3, 2], vec![0, 4]]);
    }

    #[test]
    fn plans_batches_respects_max_batch_size() {
        let batches = plan_batches(&[5, 6, 7, 8, 9], 2);
        assert_eq!(batches, vec![vec![0, 1], vec![2, 3], vec![4]]);
    }

    #[test]
    fn gathers_rows_for_compaction_and_beam_replication() {
        let data = [10, 11, 20, 21, 30, 31];
        assert_eq!(gather_rows(&data, 2, &[2, 0]), vec![30, 31, 10, 11]);
        assert_eq!(gather_rows(&data, 2, &[1, 1, 1]), vec![20, 21, 20, 21, 20, 21]);
    }

    #[test]
    fn argmax_skips_pad_token_id() {
        let logits = [0.5, 9.0, 3.0, 1.0];
        assert_eq!(argmax_logits(&logits, 1), 2);
        assert_eq!(argmax_logits(&logits, 99), 1);
    }

    #[test]
    fn detects_identity_slots() {
        assert!(is_identity_slots(&[0, 1, 2], 3));
        assert!(!is_identity_slots(&[0, 2, 1], 3));
        assert!(!is_identity_slots(&[0, 1], 3));
    }

    #[test]
    fn detects_trailing_repeat_periods() {
        assert_eq!(trailing_repeat_period(&[5, 5]), Some(1));
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 2, 3]), Some(2));
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 1, 2, 3]), Some(3));
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 4]), None);
    }
}
