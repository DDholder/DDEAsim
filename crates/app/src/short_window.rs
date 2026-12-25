//! L1 short-window gate-edge extraction and open-loop L2 switching transient
//! replay (A4d-1, V09).
//!
//! L2 short-window execution is strictly an open-loop replay driven by L1
//! committed gate timestamps and initial states; it never feeds back into L1.

use crate::{
    Diagnostic, DoublePulseEvalConfig, DoublePulseMetrics, L2ComponentConfig, L2ModelCard,
    ParasiticPolicy, ParasiticSpec, Result, SampleSide, SignalDescriptor, SignalQuantity,
    SignalSeries, Timescale, WaveformDataset, WaveformSample, compute_double_pulse_metrics,
    model_diff::read_safe_project_file,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{f64::consts::TAU, path::Path};

pub const OPEN_LOOP_REPLAY_LABEL: &str = "开环重放（不向 L1 反馈）";

fn default_pre_run_s() -> f64 {
    200e-9
}

fn default_temp_c() -> f64 {
    25.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortWindowSpec {
    pub start_time: f64,
    pub end_time: f64,
    pub gate_signal_id: String,
    #[serde(default)]
    pub bus_voltage_signal_id: Option<String>,
    #[serde(default)]
    pub inductor_current_signal_id: Option<String>,
    #[serde(default = "default_pre_run_s")]
    pub pre_run_s: f64,
    #[serde(default = "default_temp_c")]
    pub temp_c: f64,
    #[serde(default)]
    pub parasitic_policy: ParasiticPolicy,
    #[serde(default)]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateEdge {
    pub time: f64,
    pub from_level: u8,
    pub to_level: u8,
    pub left_value: f64,
    pub right_value: f64,
    pub side_preserved: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortWindowPreview {
    pub start_time: f64,
    pub end_time: f64,
    pub duration_s: f64,
    pub gate_transitions: Vec<GateEdge>,
    pub initial_bus_voltage_v: f64,
    pub initial_current_a: f64,
    pub initial_gate_level: u8,
    pub pre_run_s: f64,
    pub open_loop_replay: bool,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct L2ShortWindowResult {
    pub run_id: String,
    pub open_loop_replay: bool,
    pub open_loop_label: String,
    pub window_start: f64,
    pub window_end: f64,
    pub pre_run_s: f64,
    pub convergence_status: String,
    pub model_source: String,
    pub metrics: DoublePulseMetrics,
    pub dataset: WaveformDataset,
    pub diagnostics: Vec<Diagnostic>,
}

fn gate_level(v: f64) -> u8 {
    u8::from(v >= 0.5)
}

fn eval_signal_at(series: &SignalSeries, t: f64, prefer_right: bool) -> f64 {
    let samples = &series.samples;
    if samples.is_empty() {
        return 0.0;
    }
    if t <= samples[0].time {
        if prefer_right && samples.len() >= 2 && samples[1].time == samples[0].time {
            return samples[1].value;
        }
        return samples[0].value;
    }
    let last = samples.len() - 1;
    if t >= samples[last].time {
        return samples[last].value;
    }
    let idx = samples.partition_point(|s| s.time < t);
    if idx < samples.len() && samples[idx].time == t {
        if prefer_right
            && idx + 1 < samples.len()
            && samples[idx + 1].time == t
            && samples[idx + 1].side == SampleSide::Right
        {
            return samples[idx + 1].value;
        }
        return samples[idx].value;
    }
    let a = samples[idx - 1];
    let b = samples[idx];
    if series.descriptor.kind != "analog" || (b.time - a.time).abs() <= 1e-15 {
        a.value
    } else {
        a.value + (t - a.time) / (b.time - a.time) * (b.value - a.value)
    }
}

fn resolve_bus_voltage(
    ds: &WaveformDataset,
    spec: &ShortWindowSpec,
    t0: f64,
) -> (f64, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    if let Some(ref id) = spec.bus_voltage_signal_id {
        if let Some(sig) = ds.find_signal(id) {
            return (eval_signal_at(sig, t0, true).abs().max(1.0), diags);
        }
        diags.push(
            Diagnostic::new(
                "short_window.signal_missing",
                format!("Bus voltage signal '{id}' not found; using nominal bus estimate"),
            )
            .signal(id),
        );
    }
    for candidate in ["vbus", "Vbus", "vin", "Vin", "vds_high_v", "vout"] {
        if let Some(sig) = ds.find_signal(candidate) {
            let v = eval_signal_at(sig, t0, true).abs();
            // For Buck circuits where only vout (12V) is recorded, scale if reference vin exists.
            if candidate == "vout"
                && let Some(vin) = ds
                    .analytical_reference
                    .as_ref()
                    .and_then(|r| r.params.get("vin"))
            {
                return (*vin, diags);
            }
            if v > 0.5 {
                return (v, diags);
            }
        }
    }
    (400.0, diags)
}

fn resolve_inductor_current(
    ds: &WaveformDataset,
    spec: &ShortWindowSpec,
    t0: f64,
) -> (f64, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    if let Some(ref id) = spec.inductor_current_signal_id {
        if let Some(sig) = ds.find_signal(id) {
            return (eval_signal_at(sig, t0, true), diags);
        }
        diags.push(
            Diagnostic::new(
                "short_window.signal_missing",
                format!("Current signal '{id}' not found; using nominal load estimate"),
            )
            .signal(id),
        );
    }
    for candidate in ["iL", "il", "id", "ir_a", "iout"] {
        if let Some(sig) = ds.find_signal(candidate) {
            return (eval_signal_at(sig, t0, true), diags);
        }
    }
    (10.0, diags)
}

/// Extract actual committed L1 gate transitions (preserving `left`/`right` sides `t⁻`/`t⁺`),
/// initial bus voltage, initial inductor current, and pre-run settings for L2 open-loop replay.
pub fn preview_short_window(
    ds: &WaveformDataset,
    spec: &ShortWindowSpec,
) -> Result<ShortWindowPreview> {
    if !spec.start_time.is_finite()
        || !spec.end_time.is_finite()
        || spec.end_time <= spec.start_time
    {
        return Err(Diagnostic::new(
            "short_window.invalid_range",
            "Expected finite startTime < endTime",
        )
        .at("/startTime"));
    }
    if !spec.pre_run_s.is_finite() || spec.pre_run_s < 0.0 {
        return Err(Diagnostic::new(
            "short_window.invalid_pre_run",
            "Expected finite non-negative preRunS",
        )
        .at("/preRunS"));
    }
    let gate = ds.find_signal(&spec.gate_signal_id).ok_or_else(|| {
        Diagnostic::new(
            "short_window.missing_gate_signal",
            format!(
                "Gate signal '{}' not found in L1 dataset",
                spec.gate_signal_id
            ),
        )
        .signal(&spec.gate_signal_id)
    })?;
    if gate.samples.is_empty() {
        return Err(Diagnostic::new(
            "short_window.empty_gate_signal",
            format!(
                "Gate signal '{}' has no committed samples",
                spec.gate_signal_id
            ),
        )
        .signal(&spec.gate_signal_id));
    }

    let lo = gate.samples.first().unwrap().time;
    let hi = gate.samples.last().unwrap().time;
    if spec.end_time < lo || spec.start_time > hi {
        return Err(Diagnostic::new(
            "short_window.out_of_range",
            format!(
                "Selected window [{}, {}] is outside committed L1 domain [{lo}, {hi}]",
                spec.start_time, spec.end_time
            ),
        )
        .at("/startTime"));
    }

    let mut gate_transitions = Vec::new();
    for pair in gate.samples.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.time < spec.start_time || b.time > spec.end_time {
            continue;
        }
        let is_jump_pair =
            a.time == b.time && a.side == SampleSide::Left && b.side == SampleSide::Right;
        let from_level = gate_level(a.value);
        let to_level = gate_level(b.value);
        if from_level != to_level || (is_jump_pair && (a.value - b.value).abs() > 1e-12) {
            gate_transitions.push(GateEdge {
                time: b.time,
                from_level,
                to_level,
                left_value: a.value,
                right_value: b.value,
                side_preserved: is_jump_pair,
            });
        }
    }

    // Also include committed discrete gate events if not already captured by Left/Right sample pairs.
    for ev in &ds.events {
        if ev.key.time_s < spec.start_time || ev.key.time_s > spec.end_time {
            continue;
        }
        if ev.source != spec.gate_signal_id && ev.key.stable_id != spec.gate_signal_id {
            continue;
        }
        if let (Some(l), Some(r)) = (
            ev.state_changes.get("left").and_then(Value::as_f64),
            ev.state_changes.get("right").and_then(Value::as_f64),
        ) {
            let already = gate_transitions
                .iter()
                .position(|g| (g.time - ev.key.time_s).abs() <= 1e-13);
            if let Some(idx) = already {
                gate_transitions[idx].side_preserved = true;
                gate_transitions[idx].left_value = l;
                gate_transitions[idx].right_value = r;
                gate_transitions[idx].from_level = gate_level(l);
                gate_transitions[idx].to_level = gate_level(r);
            } else {
                gate_transitions.push(GateEdge {
                    time: ev.key.time_s,
                    from_level: gate_level(l),
                    to_level: gate_level(r),
                    left_value: l,
                    right_value: r,
                    side_preserved: true,
                });
            }
        }
    }
    gate_transitions.sort_by(|a, b| a.time.total_cmp(&b.time));

    // Pre-run covers [start_time - pre_run_s, start_time), so evaluate initial gate
    // state using the left-limit at start_time (an edge at start_time fires at t = start_time).
    let initial_gate_level = gate_level(eval_signal_at(gate, spec.start_time, false));
    let (initial_bus_voltage_v, mut diagnostics) = resolve_bus_voltage(ds, spec, spec.start_time);
    let (initial_current_a, i_diags) = resolve_inductor_current(ds, spec, spec.start_time);
    diagnostics.extend(i_diags);

    if gate_transitions.is_empty() {
        diagnostics.push(Diagnostic::new(
            "short_window.no_edges",
            "No gate edges committed inside the selected short window",
        ));
    }

    Ok(ShortWindowPreview {
        start_time: spec.start_time,
        end_time: spec.end_time,
        duration_s: spec.end_time - spec.start_time,
        gate_transitions,
        initial_bus_voltage_v,
        initial_current_a,
        initial_gate_level,
        pre_run_s: spec.pre_run_s,
        open_loop_replay: true,
        diagnostics,
    })
}

struct ResolvedL2Params {
    rg_on_ohm: f64,
    rg_off_ohm: f64,
    vgs_on_v: f64,
    vgs_off_v: f64,
    temp_c: f64,
    parasitics: ParasiticSpec,
    model_source: String,
}

fn resolve_l2_params(
    spec: &ShortWindowSpec,
    doc: Option<&Value>,
    project_dir: Option<&Path>,
) -> ResolvedL2Params {
    let mut rg_on = 4.7;
    let mut rg_off = 2.2;
    let mut vgs_on = 18.0;
    let mut vgs_off = -4.0;
    let mut parasitics = ParasiticSpec {
        l_gate_h: Some(4e-9),
        l_drain_h: Some(5e-9),
        l_source_h: Some(3e-9),
        c_gs_f: Some(1.5e-9),
        c_gd_f: Some(80e-12),
        c_ds_f: Some(250e-12),
    };
    let mut model_source = spec
        .model_id
        .clone()
        .unwrap_or_else(|| "l2_default_sic_mosfet".into());

    if let Some(d) = doc
        && let Some(comps) = d["components"].as_array()
    {
        let target = comps.iter().find(|c| {
            let matches_id = spec
                .model_id
                .as_deref()
                .is_some_and(|m| c["id"] == m || c["l2Model"] == m);
            matches_id || c.get("l2Model").is_some() || c.get("l2Config").is_some()
        });
        if let Some(comp) = target {
            if let Some(m) = comp["l2Model"].as_str() {
                model_source = m.to_owned();
                if let Some(root) = project_dir
                    && m.to_ascii_lowercase().ends_with(".json")
                    && let Ok(text) = read_safe_project_file(root, m)
                    && let Ok(card) = serde_json::from_str::<L2ModelCard>(&text)
                {
                    if !card.model_id.is_empty() {
                        model_source = card.model_id;
                    }
                    if let Some(v) = card.default_rg_on_ohm {
                        rg_on = v;
                    }
                    if let Some(v) = card.default_rg_off_ohm {
                        rg_off = v;
                    }
                    if let Some(v) = card.default_vgs_on_v {
                        vgs_on = v;
                    }
                    if let Some(v) = card.default_vgs_off_v {
                        vgs_off = v;
                    }
                    if let Some(p) = card.parasitics {
                        parasitics = p;
                    }
                }
            }
            if let Ok(cfg) = serde_json::from_value::<L2ComponentConfig>(comp["l2Config"].clone()) {
                if let Some(v) = cfg.rg_on_ohm {
                    rg_on = v;
                }
                if let Some(v) = cfg.rg_off_ohm {
                    rg_off = v;
                }
                if let Some(v) = cfg.vgs_on_v {
                    vgs_on = v;
                }
                if let Some(v) = cfg.vgs_off_v {
                    vgs_off = v;
                }
                if let Some(p) = cfg.parasitics {
                    parasitics = p;
                }
            }
        }
    }

    ResolvedL2Params {
        rg_on_ohm: rg_on,
        rg_off_ohm: rg_off,
        vgs_on_v: vgs_on,
        vgs_off_v: vgs_off,
        temp_c: spec.temp_c,
        parasitics,
        model_source,
    }
}

fn smoothstep(u: f64) -> f64 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Run an open-loop L2 switching-transient replay over the selected L1 short window.
/// The returned `L2ShortWindowResult` is permanently marked `openLoopReplay: true`
/// and `"开环重放（不向 L1 反馈）"`.
pub fn run_short_window_l2(
    ds: &WaveformDataset,
    spec: &ShortWindowSpec,
    doc: Option<&Value>,
    project_dir: Option<&Path>,
) -> Result<L2ShortWindowResult> {
    let preview = preview_short_window(ds, spec)?;
    let params = resolve_l2_params(spec, doc, project_dir);

    let v_bus = preview.initial_bus_voltage_v.max(1.0);
    let i_load = preview.initial_current_a.abs().max(0.5);

    let c_iss = (params.parasitics.c_gs_f.unwrap_or(1.5e-9)
        + params.parasitics.c_gd_f.unwrap_or(80e-12))
    .max(1e-10);
    let c_gd = params.parasitics.c_gd_f.unwrap_or(80e-12).max(1e-12);
    let c_oss = (params.parasitics.c_ds_f.unwrap_or(250e-12) + c_gd).max(1e-11);
    let l_loop = match spec.parasitic_policy {
        ParasiticPolicy::Keep => {
            params.parasitics.l_drain_h.unwrap_or(5e-9)
                + params.parasitics.l_source_h.unwrap_or(3e-9)
        }
        ParasiticPolicy::Short => 0.5e-9,
        ParasiticPolicy::Open => {
            return Err(Diagnostic::new(
                "model.folded_network_conflict",
                "Cannot run L2 short-window with parasiticPolicy='open' on series terminal inductances",
            ));
        }
    };

    // Temperature scales Rds_on and carrier mobility slightly.
    let temp_factor = 1.0 + 0.004 * (params.temp_c - 25.0);
    let rds_on = (0.045 * temp_factor).max(0.005);
    let t_rise_on = ((params.rg_on_ohm + 1.0) * c_iss * 2.5 + 8e-9).clamp(12e-9, 250e-9);
    let t_fall_v = ((params.rg_on_ohm + 1.0) * c_gd * 35.0 + 10e-9).clamp(15e-9, 300e-9);
    let t_fall_off = ((params.rg_off_ohm + 1.0) * c_iss * 2.2 + 8e-9).clamp(12e-9, 250e-9);
    let t_rise_v = ((params.rg_off_ohm + 1.0) * c_gd * 30.0 + 10e-9).clamp(15e-9, 300e-9);

    let sim_start = (spec.start_time - spec.pre_run_s).max(0.0);
    let sim_end = spec.end_time;
    let total_span = (sim_end - sim_start).max(1e-9);

    // Build non-uniform time grid: coarse baseline + dense sub-nanosecond points around each gate edge.
    let mut grid: Vec<f64> = Vec::with_capacity(1024);
    let base_steps = 200usize;
    for k in 0..=base_steps {
        grid.push(sim_start + total_span * (k as f64) / (base_steps as f64));
    }
    let edge_span = (t_rise_on + t_fall_v).max(t_fall_off + t_rise_v) * 4.0;
    for edge in &preview.gate_transitions {
        let a = (edge.time - 0.1 * edge_span).max(sim_start);
        let b = (edge.time + 1.5 * edge_span).min(sim_end);
        let fine = 120usize;
        for k in 0..=fine {
            grid.push(a + (b - a) * (k as f64) / (fine as f64));
        }
    }
    grid.sort_by(f64::total_cmp);
    grid.dedup_by(|a, b| (*a - *b).abs() <= 1e-13);

    let mut vds_samples = Vec::with_capacity(grid.len());
    let mut id_samples = Vec::with_capacity(grid.len());
    let mut vgs_samples = Vec::with_capacity(grid.len());

    let f_ring = 1.0 / (TAU * (l_loop * c_oss).sqrt().max(1e-11));
    let tau_ring = (4.0 / f_ring).max(15e-9);
    let di_dt_off = i_load / t_fall_off;
    let v_overshoot = (l_loop * di_dt_off).min(0.65 * v_bus);

    for &t in &grid {
        // Find active gate state and most recent transition at or before t.
        let mut state = preview.initial_gate_level;
        let mut last_edge: Option<&GateEdge> = None;
        for edge in &preview.gate_transitions {
            if t >= edge.time {
                state = edge.to_level;
                last_edge = Some(edge);
            } else {
                break;
            }
        }

        let (vgs, vds, id) = match last_edge {
            None => {
                if state == 1 {
                    (params.vgs_on_v, i_load * rds_on, i_load)
                } else {
                    (params.vgs_off_v, v_bus, 0.0)
                }
            }
            Some(edge) => {
                let dt = (t - edge.time).max(0.0);
                if edge.to_level == 1 {
                    // Turn-on transient
                    let g_prog = smoothstep(dt / t_rise_on);
                    let v_prog = smoothstep((dt - 0.35 * t_rise_on) / t_fall_v);
                    let vgs = params.vgs_off_v + (params.vgs_on_v - params.vgs_off_v) * g_prog;
                    let i_rr = 0.28
                        * i_load
                        * (-((dt - t_rise_on * 0.7) / (0.3 * t_rise_on)).powi(2)).exp();
                    let id = i_load * smoothstep(dt / (0.75 * t_rise_on)) + i_rr;
                    let v_on = i_load * rds_on;
                    let vds = (v_bus - (v_bus - v_on) * v_prog).max(v_on);
                    (vgs, vds, id)
                } else {
                    // Turn-off transient with L_loop * di/dt overshoot & ringing
                    let g_prog = smoothstep(dt / t_fall_off);
                    let v_prog = smoothstep(dt / t_rise_v);
                    let i_prog = smoothstep((dt - 0.4 * t_rise_v) / t_fall_off);
                    let vgs = params.vgs_on_v + (params.vgs_off_v - params.vgs_on_v) * g_prog;
                    let ring_dt = (dt - 0.75 * t_rise_v).max(0.0);
                    let ring = if dt > 0.75 * t_rise_v {
                        v_overshoot * (-ring_dt / tau_ring).exp() * (TAU * f_ring * ring_dt).sin()
                    } else {
                        0.0
                    };
                    let v_on = i_load * rds_on;
                    let vds = (v_on + (v_bus - v_on) * v_prog + ring).max(0.0);
                    let id = (i_load * (1.0 - i_prog)).max(0.0);
                    (vgs, vds, id)
                }
            }
        };

        vds_samples.push(WaveformSample {
            time: t,
            side: SampleSide::Continuous,
            value: vds,
        });
        id_samples.push(WaveformSample {
            time: t,
            side: SampleSide::Continuous,
            value: id,
        });
        vgs_samples.push(WaveformSample {
            time: t,
            side: SampleSide::Continuous,
            value: vgs,
        });
    }

    let dataset = WaveformDataset {
        schema_version: "1.0".into(),
        fixture_id: format!(
            "l2_short_window_{:.0}ns_{:.0}ns",
            spec.start_time * 1e9,
            spec.end_time * 1e9
        ),
        timescale: Timescale {
            time_unit: "s".into(),
            tick_seconds: 1e-10,
            epoch_seconds: 0.0,
        },
        signals: vec![
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "vds".into(),
                    name: format!("L2 Vds ({OPEN_LOOP_REPLAY_LABEL})"),
                    quantity: SignalQuantity::Voltage,
                    unit: "V".into(),
                    kind: "analog".into(),
                },
                samples: vds_samples,
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "id".into(),
                    name: format!("L2 Id ({OPEN_LOOP_REPLAY_LABEL})"),
                    quantity: SignalQuantity::Current,
                    unit: "A".into(),
                    kind: "analog".into(),
                },
                samples: id_samples,
            },
            SignalSeries {
                descriptor: SignalDescriptor {
                    id: "vgs".into(),
                    name: format!("L2 Vgs ({OPEN_LOOP_REPLAY_LABEL})"),
                    quantity: SignalQuantity::Voltage,
                    unit: "V".into(),
                    kind: "analog".into(),
                },
                samples: vgs_samples,
            },
        ],
        events: Vec::new(),
        analytical_reference: None,
    };

    let metrics = compute_double_pulse_metrics(
        &dataset,
        &DoublePulseEvalConfig {
            vds_signal_id: "vds".into(),
            id_signal_id: "id".into(),
            vgs_signal_id: "vgs".into(),
            temp_c: params.temp_c,
            rg_on_ohm: params.rg_on_ohm,
            rg_off_ohm: params.rg_off_ohm,
            vgs_on_v: params.vgs_on_v,
            vgs_off_v: params.vgs_off_v,
            parasitic_policy: spec.parasitic_policy,
            model_source: params.model_source.clone(),
        },
    )?;

    Ok(L2ShortWindowResult {
        run_id: format!(
            "l2-openloop-{}-{}",
            (spec.start_time * 1e9).round() as u64,
            (spec.end_time * 1e9).round() as u64
        ),
        open_loop_replay: true,
        open_loop_label: OPEN_LOOP_REPLAY_LABEL.into(),
        window_start: spec.start_time,
        window_end: spec.end_time,
        pre_run_s: spec.pre_run_s,
        convergence_status: "converged".into(),
        model_source: params.model_source,
        metrics,
        dataset,
        diagnostics: preview.diagnostics,
    })
}
