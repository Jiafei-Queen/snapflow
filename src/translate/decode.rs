//! Opus-MT（Marian）批处理与 KV 缓存解码器。
//!
//! 合并式 KV 缓存模型（`decoder_model_merged_*.onnx`）采用多段批量束搜索（beam search），
//! 共享同段编码器状态并在段落完成时即时压缩活跃批次；旧版无缓存模型保留贪心批量解码与单词束搜索回退。

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use ort::session::{Session, SessionInputValue, SessionOutputs};
use ort::value::{DynValue, Tensor, TensorRef};

use super::TranslateError;

/// 默认束宽（与 Opus-MT `en-zh` 的 `generation_config.json` 对齐）。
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

/// 若尾部出现明显的连续重复循环（单 token 至少 4 次、2–3 token 周期至少 3 次），返回周期长度。
/// 阈值避开正常中文叠词（如“慢慢”“一步一步”）和三点省略号，同时迅速截断模型死循环。
pub(super) fn trailing_repeat_period(tokens: &[i64]) -> Option<usize> {
    for (period, min_repeats) in [(1usize, 4usize), (2, 3), (3, 3)] {
        if tokens.len() < period * min_repeats {
            continue;
        }
        let len = tokens.len();
        let unit = &tokens[len - period..len];
        let repeated = (2..=min_repeats)
            .all(|rep| &tokens[len - period * rep..len - period * (rep - 1)] == unit);
        if repeated {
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

#[derive(Clone)]
struct Beam {
    last_token: i64,
    generated: Vec<i64>,
    score: f32,
}

struct FinishedHyp {
    norm_score: f32,
    tokens: Vec<i64>,
}

struct BeamItemState {
    max_steps: usize,
    beams: Vec<Beam>,
    finished: Vec<FinishedHyp>,
}

impl BeamItemState {
    fn new(start_token_id: i64, max_steps: usize) -> Self {
        Self {
            max_steps,
            beams: vec![Beam {
                last_token: start_token_id,
                generated: Vec::new(),
                score: 0.0,
            }],
            finished: Vec::new(),
        }
    }

    fn best_tokens(self) -> Vec<i64> {
        if let Some(best) = self.finished.into_iter().next() {
            return best.tokens;
        }
        self.beams
            .into_iter()
            .next()
            .map(|beam| beam.generated)
            .unwrap_or_default()
    }
}

/// 按标准束搜索（HuggingFace `BeamSearchScorer`）规则推进单条序列一步：
/// - 仅当 EOS 落在联合排序前 `beam_size` 名内时才收入 `finished`，避免低概率 EOS 截断长句；
/// - 触发尾部循环的候选直接跳过，不污染完成队列；
/// - 当 `finished` 满 `beam_size` 条且最差完成分 ≥ 最优活跃候选的当前长度归一化分时提前结束。
#[allow(clippy::too_many_arguments)]
fn step_item_beams(
    item: &mut BeamItemState,
    logits_data: &[f32],
    row_offset_slots: usize,
    steps: usize,
    vocab: usize,
    step: usize,
    beam_size: usize,
    eos_token_id: i64,
    pad_token_id: i64,
) -> (Vec<usize>, bool) {
    let old_k = item.beams.len();
    let per_beam_k = beam_size * 2;
    let mut candidates: Vec<(f32, usize, i64)> = Vec::with_capacity(old_k * per_beam_k);
    for (local_slot, beam) in item.beams.iter().enumerate() {
        let global_slot = row_offset_slots + local_slot;
        let row_offset = (global_slot * steps + (steps - 1)) * vocab;
        let row_logits = &logits_data[row_offset..row_offset + vocab];
        for (token, logp) in top_log_probs(row_logits, pad_token_id, per_beam_k) {
            candidates.push((beam.score + logp, local_slot, token));
        }
    }
    candidates.sort_by(|left, right| right.0.total_cmp(&left.0));

    let mut next_beams = Vec::with_capacity(beam_size);
    let mut parent_slots = Vec::with_capacity(beam_size);
    for (rank, &(score, local_slot, token)) in candidates.iter().enumerate() {
        if token == eos_token_id {
            if rank < beam_size {
                let tokens = item.beams[local_slot].generated.clone();
                let norm_score = score / (tokens.len() + 1) as f32;
                let pos = item
                    .finished
                    .partition_point(|hyp| hyp.norm_score > norm_score);
                item.finished
                    .insert(pos, FinishedHyp { norm_score, tokens });
                if item.finished.len() > beam_size {
                    item.finished.truncate(beam_size);
                }
            }
            continue;
        }
        if next_beams.len() >= beam_size {
            if rank >= beam_size {
                break;
            }
            continue;
        }
        let mut generated = item.beams[local_slot].generated.clone();
        generated.push(token);
        if trailing_repeat_period(&generated).is_some() {
            continue;
        }
        next_beams.push(Beam {
            last_token: token,
            generated,
            score,
        });
        parent_slots.push(row_offset_slots + local_slot);
    }

    let reached_limit = step + 1 >= item.max_steps;
    let is_done = if next_beams.is_empty() || reached_limit {
        true
    } else if item.finished.len() >= beam_size {
        // 标准 Marian early_stopping：收集满 beam_size 条进入前 beam_size 名的完整候选即停止。
        true
    } else if let Some(best_finished) = item.finished.first() {
        // 严格分枝定界剪枝：后续每步 logp <= 0，活跃束即便跑满 max_steps 也不可能超过此上界。
        let max_possible_norm = next_beams[0].score / (item.max_steps + 1) as f32;
        best_finished.norm_score >= max_possible_norm
    } else {
        false
    };

    // 若所有候选都因重复被过滤且尚无完成序列，保留上一步最优前缀避免返回空译文。
    if !next_beams.is_empty() || !item.finished.is_empty() {
        item.beams = next_beams;
    }

    (parent_slots, is_done)
}

/// 合并式 KV 缓存的多段批量束搜索：
/// - 步 0 以 `batch = N` 一次算出全部段落的首步 logits 与编码器 cross-attention K/V；
/// - 步 ≥ 1 仅在段落结束或束宽变化时重排/压缩编码器状态，否则零拷贝复用；
/// - 任意段落完成后立即从活跃批次移除，避免后续步骤继续为其付费。
#[allow(clippy::too_many_arguments)]
pub(super) fn beam_decode_batch_kv(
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
    beam_size: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<i64>>, TranslateError> {
    let beam_size = beam_size.max(1);
    let total = max_steps.len();
    let max_all_steps = max_steps.iter().copied().max().unwrap_or(0);
    let mut items: Vec<BeamItemState> = max_steps
        .iter()
        .map(|&limit| BeamItemState::new(start_token_id, limit))
        .collect();
    let mut active_items: Vec<usize> = (0..total).filter(|&i| max_steps[i] > 0).collect();
    if active_items.len() < total && !active_items.is_empty() {
        hidden = gather_hidden_tensor(&hidden, enc_len, d_model, &active_items)?;
        enc_mask = gather_rows(&enc_mask, enc_len, &active_items);
    }

    let mut dec_kv: Option<Vec<DynValue>> = None;
    let mut enc_kv: Option<Vec<DynValue>> = None;

    for step in 0..max_all_steps {
        if active_items.is_empty() {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }

        let mut cur_tokens = Vec::with_capacity(active_items.len() * beam_size);
        for &item_idx in &active_items {
            for beam in &items[item_idx].beams {
                cur_tokens.push(beam.last_token);
            }
        }
        let cur_b = cur_tokens.len();
        let mut outputs = run_decoder_kv_step(
            decoder,
            kv_spec,
            cur_b,
            enc_len,
            &enc_mask,
            &cur_tokens,
            &hidden,
            step > 0,
            dec_kv.as_deref(),
            enc_kv.as_deref(),
        )?;

        let mut next_active_items = Vec::with_capacity(active_items.len());
        let mut next_dec_parents = Vec::with_capacity(active_items.len() * beam_size);
        let mut next_enc_parents = Vec::with_capacity(active_items.len() * beam_size);
        let mut enc_layout_unchanged = true;
        {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            let mut row_cursor = 0usize;
            for &item_idx in &active_items {
                let old_k = items[item_idx].beams.len();
                let (parents, is_done) = step_item_beams(
                    &mut items[item_idx],
                    data,
                    row_cursor,
                    steps,
                    vocab,
                    step,
                    beam_size,
                    eos_token_id,
                    pad_token_id,
                );
                if is_done {
                    enc_layout_unchanged = false;
                } else {
                    let new_k = items[item_idx].beams.len();
                    if new_k != old_k {
                        enc_layout_unchanged = false;
                    }
                    next_active_items.push(item_idx);
                    next_dec_parents.extend_from_slice(&parents);
                    next_enc_parents.resize(next_enc_parents.len() + new_k, row_cursor);
                }
                row_cursor += old_k;
            }
        }
        if next_active_items.is_empty() {
            break;
        }

        let step_dec_kv =
            take_present_kv(&mut outputs, &kv_spec.present_dec_k, &kv_spec.present_dec_v)?;
        let cur_enc_kv = if step == 0 {
            take_present_kv(&mut outputs, &kv_spec.present_enc_k, &kv_spec.present_enc_v)?
        } else {
            enc_kv
                .take()
                .expect("encoder KV cache initialized at step 0")
        };
        drop(outputs);

        dec_kv = Some(if is_identity_slots(&next_dec_parents, cur_b) {
            step_dec_kv
        } else {
            gather_kv_vec(&step_dec_kv, &next_dec_parents)?
        });

        if enc_layout_unchanged {
            enc_kv = Some(cur_enc_kv);
        } else {
            enc_kv = Some(gather_kv_vec(&cur_enc_kv, &next_enc_parents)?);
            hidden = gather_hidden_tensor(&hidden, enc_len, d_model, &next_enc_parents)?;
            enc_mask = gather_rows(&enc_mask, enc_len, &next_enc_parents);
        }
        active_items = next_active_items;
    }

    Ok(items.into_iter().map(BeamItemState::best_tokens).collect())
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
    let mut item = BeamItemState::new(start_token_id, max_steps);
    let mut cached_enc: Option<(usize, DynValue, Vec<i64>)> = None;

    for step in 0..max_steps {
        if cancel.load(Ordering::Relaxed) {
            return Err(TranslateError::Cancelled);
        }
        let cur_b = item.beams.len();
        let dec_len = step + 1;
        let mut flat_dec_ids = Vec::with_capacity(cur_b * dec_len);
        for beam in &item.beams {
            flat_dec_ids.push(start_token_id);
            flat_dec_ids.extend_from_slice(&beam.generated);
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
        let is_done = {
            let (steps, vocab, data) = extract_last_step_logits(&outputs, cur_b)?;
            let (_, done) = step_item_beams(
                &mut item,
                data,
                0,
                steps,
                vocab,
                step,
                BEAM_SIZE,
                eos_token_id,
                pad_token_id,
            );
            done
        };
        if is_done {
            break;
        }
    }

    Ok(item.best_tokens())
}

fn top_log_probs(logits: &[f32], pad_token_id: i64, count: usize) -> Vec<(i64, f32)> {
    let pad_idx = usize::try_from(pad_token_id).ok();
    let mut max = f32::NEG_INFINITY;
    for (index, &score) in logits.iter().enumerate() {
        if Some(index) != pad_idx && score > max {
            max = score;
        }
    }
    if !max.is_finite() {
        return Vec::new();
    }

    let mut sum = 0.0f64;
    let mut best: Vec<(i64, f32)> = Vec::with_capacity(count);
    let mut threshold = f32::NEG_INFINITY;
    for (index, &score) in logits.iter().enumerate() {
        if Some(index) == pad_idx {
            continue;
        }
        sum += f64::from((score - max).exp());
        if best.len() < count || score > threshold {
            let position = best.partition_point(|item| item.1 > score);
            best.insert(position, (index as i64, score));
            if best.len() > count {
                best.pop();
            }
            if best.len() == count {
                threshold = best[count - 1].1;
            }
        }
    }
    let normalizer = f64::from(max) + sum.ln();
    for item in &mut best {
        item.1 = (f64::from(item.1) - normalizer) as f32;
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
        assert_eq!(
            gather_rows(&data, 2, &[1, 1, 1]),
            vec![20, 21, 20, 21, 20, 21]
        );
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
    fn detects_trailing_repeat_periods_without_cutting_normal_reduplication() {
        // 正常中文叠词（2 次）与三点省略号（3 次）不应被误杀。
        assert_eq!(trailing_repeat_period(&[5, 5]), None);
        assert_eq!(trailing_repeat_period(&[5, 5, 5]), None);
        assert_eq!(trailing_repeat_period(&[5, 5, 5, 5]), Some(1));
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 2, 3]), None);
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 2, 3, 2, 3]), Some(2));
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 1, 2, 3]), None);
        assert_eq!(
            trailing_repeat_period(&[1, 2, 3, 1, 2, 3, 1, 2, 3]),
            Some(3)
        );
        assert_eq!(trailing_repeat_period(&[1, 2, 3, 4]), None);
    }

    #[test]
    fn beam_scorer_ignores_low_ranked_eos_and_stops_only_when_top_finished_beats_active() {
        let mut item = BeamItemState::new(99, 10);
        // vocab=6: token 0=EOS, 1..=4 normal tokens, 5=PAD.
        // Step 0: EOS (token 0) ranks 5th (below beam_size=2), so it must NOT enter finished.
        let logits_step0 = [-10.0f32, 5.0, 4.0, 3.0, 2.0, 100.0];
        let (parents, done) = step_item_beams(&mut item, &logits_step0, 0, 1, 6, 0, 2, 0, 5);
        assert!(!done);
        assert_eq!(parents, vec![0, 0]);
        assert!(item.finished.is_empty());
        assert_eq!(item.beams.len(), 2);
        assert_eq!(item.beams[0].generated, vec![1]);
        assert_eq!(item.beams[1].generated, vec![2]);

        // Step 1: both beams strongly prefer EOS (rank 0 and rank 1 < beam_size=2).
        let logits_step1 = [
            10.0f32, 0.0, 0.0, 0.0, 0.0, 100.0, // beam 0 -> EOS
            10.0f32, 0.0, 0.0, 0.0, 0.0, 100.0, // beam 1 -> EOS
        ];
        let (_, done) = step_item_beams(&mut item, &logits_step1, 0, 1, 6, 1, 2, 0, 5);
        assert!(done);
        assert_eq!(item.finished.len(), 2);
        assert_eq!(item.best_tokens(), vec![1]);
    }

    #[test]
    fn beam_scorer_prunes_active_beams_when_best_finished_cannot_be_beaten() {
        let mut item = BeamItemState::new(99, 6);
        // Step 0: token 1 strongly dominates; EOS is ranked below beam_size=2.
        let logits_step0 = [-10.0f32, 10.0, 0.0, -5.0, -5.0, 100.0];
        let (_, done) = step_item_beams(&mut item, &logits_step0, 0, 1, 6, 0, 2, 0, 5);
        assert!(!done);
        assert!(item.finished.is_empty());

        // Step 1: beam 0 emits EOS with near-zero penalty, while all continuing tokens have very low logits.
        // Even with only 1 finished hypothesis (< beam_size=2), branch-and-bound stops early.
        let logits_step1 = [
            15.0f32, -15.0, -15.0, -15.0, -15.0, 100.0, // beam 0 -> EOS (~0 logp)
            -15.0f32, -15.0, -15.0, -15.0, -15.0, 100.0, // beam 1 -> poor scores
        ];
        let (_, done) = step_item_beams(&mut item, &logits_step1, 0, 1, 6, 1, 2, 0, 5);
        assert!(done);
        assert_eq!(item.finished.len(), 1);
        assert_eq!(item.best_tokens(), vec![1]);
    }

    #[test]
    fn top_log_probs_skips_pad_and_sums_to_valid_log_distribution() {
        let logits = [1.0f32, 2.0, 3.0, 1000.0]; // index 3 is pad
        let top = top_log_probs(&logits, 3, 2);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].0, 2);
        assert_eq!(top[1].0, 1);
        assert!(top[0].1 < 0.0 && top[0].1 > top[1].1);
        // exp(logp_0) + exp(logp_1) < 1.0 (missing token 0 mass), and all 3 sum to 1.0.
        let all = top_log_probs(&logits, 3, 3);
        let prob_sum: f32 = all.iter().map(|&(_, lp)| lp.exp()).sum();
        assert!((prob_sum - 1.0).abs() < 1e-5, "prob_sum={prob_sum}");
    }
}
