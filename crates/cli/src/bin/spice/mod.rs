use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use serde::Serialize;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    sync::Mutex,
};

pub struct Deck {
    lines: Vec<Vec<u8>>,
    stop: f64,
    probes: Probes,
}

#[derive(Clone, Copy, Default)]
struct Probes {
    window: bool,
    sw: bool,
}

impl Deck {
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = Vec::new();
        let mut stop = None;
        let mut probes = None;
        let mut ended = false;
        for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
            ensure!(
                !ended && !line.contains(['\0', '\r', '`']) && !line.starts_with("*#"),
                "Invalid netlist line"
            );
            let lower = line.to_ascii_lowercase();
            let mut fields = lower.split_ascii_whitespace();
            // This is a second check on the generated deck, not a sandbox for
            // arbitrary user SPICE. In particular, never allow .control or files.
            match fields.next().context("Missing netlist card")? {
                ".tran" => {
                    let end: f64 = fields
                        .nth(1)
                        .context("Missing transient stop time")?
                        .parse()?;
                    ensure!(
                        end.is_finite() && end > 0.0 && stop.replace(end).is_none(),
                        "Invalid transient analysis"
                    );
                }
                ".save" => {
                    ensure!(probes.is_none(), "Multiple probe sets");
                    let fields = fields.collect::<Vec<_>>();
                    let base = fields.strip_suffix(&["v(sw)"]);
                    let window = match base.unwrap_or(&fields) {
                        ["v(vds)", "i(vsense)", "v(vgs)"] => false,
                        ["v(vds)", "i(vsense)", "v(vgs)", "i(lload)", "v(out)"] => true,
                        _ => bail!("Unexpected probe set"),
                    };
                    probes = Some(Probes {
                        window,
                        sw: base.is_some(),
                    });
                }
                ".end" => ended = true,
                ".subckt" | ".ends" | ".model" | ".temp" | ".options" | ".ic" => (),
                card if card.starts_with('.') => bail!("Unsupported netlist directive: {card}"),
                _ => (),
            }
            let mut bytes = line.as_bytes().to_vec();
            bytes.push(0);
            lines.push(bytes);
        }
        ensure!(ended, "Missing .end");
        Ok(Self {
            lines,
            stop: stop.context("Missing transient analysis")?,
            probes: probes.context("Missing probe set")?,
        })
    }

    pub fn run(&mut self, library: &Library) -> Result<Waveforms> {
        let state = Mutex::new(Capture {
            probes: self.probes,
            ..Default::default()
        });
        let context = ptr::from_ref(&state).cast_mut().cast();
        let mut lines: Vec<_> = self
            .lines
            .iter_mut()
            .map(|s| s.as_mut_ptr().cast())
            .collect();
        lines.push(ptr::null_mut());
        // On builds with HAVE_PWD_H the username-based fallback can bypass
        // no_spiceinit. Shadow it in the parent's fresh, private working dir.
        #[cfg(unix)]
        std::fs::File::create_new(".spiceinit").context("Cannot isolate ngspice startup")?;
        // SAFETY: types match sharedspice.h; no bg_run, callbacks finish during
        // the synchronous calls. Both the context and C buffers outlive run.
        unsafe {
            let init = library.get::<Init>(b"ngSpice_Init\0")?;
            let circuit = library.get::<Circuit>(b"ngSpice_Circ\0")?;
            let command = library.get::<Command>(b"ngSpice_Command\0")?;
            #[cfg(not(windows))]
            {
                type Disable = unsafe extern "C" fn() -> c_int;
                let nospinit = library.get::<Disable>(b"ngSpice_nospinit\0")?;
                let nospiceinit = library.get::<Disable>(b"ngSpice_nospiceinit\0")?;
                ensure!(
                    nospinit() == 0 && nospiceinit() == 0,
                    "Cannot disable ngspice startup scripts"
                );
            }
            let code = init(
                message,
                None,
                controlled_exit,
                sample,
                start_plot,
                None,
                context,
            );
            check(&state, code, "initialization")?;
            let code = circuit(lines.as_mut_ptr());
            check(&state, code, "netlist")?;
            let mut run = *b"run\0";
            let code = command(run.as_mut_ptr().cast());
            check(&state, code, "transient")?;
        }
        let capture = state
            .into_inner()
            .map_err(|_| anyhow::anyhow!("Invalid solver callback state"))?;
        capture.finish(self.stop)
    }
}

// libngspice sharedspice.h: only SendData's vecvaluesall is dereferenced.
#[repr(C)]
struct Vector {
    name: *const c_char,
    real: f64,
    imaginary: f64,
    is_scale: bool,
    is_complex: bool,
}

#[repr(C)]
struct Row {
    count: c_int,
    index: c_int,
    values: *const *const Vector,
}

type ContextPtr = *mut c_void;
type Text = unsafe extern "C" fn(*const c_char, c_int, ContextPtr) -> c_int;
type Exit = unsafe extern "C" fn(c_int, bool, bool, c_int, ContextPtr) -> c_int;
type Data = unsafe extern "C" fn(*const Row, c_int, c_int, ContextPtr) -> c_int;
type Plot = unsafe extern "C" fn(*const c_void, c_int, ContextPtr) -> c_int;
type Background = unsafe extern "C" fn(bool, c_int, ContextPtr) -> c_int;
type Init = unsafe extern "C" fn(
    Text,
    Option<Text>,
    Exit,
    Data,
    Plot,
    Option<Background>,
    ContextPtr,
) -> c_int;
type Circuit = unsafe extern "C" fn(*mut *mut c_char) -> c_int;
type Command = unsafe extern "C" fn(*mut c_char) -> c_int;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Waveforms {
    solver: String,
    time_s: Vec<f64>,
    vds_v: Vec<f64>,
    ids_a: Vec<f64>,
    vgs_v: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    i_l_a: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    vout_v: Vec<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    vsw_v: Vec<f64>,
}

#[derive(Default)]
struct Capture {
    data: Waveforms,
    probes: Probes,
    started: bool,
    failure: Option<String>,
}

impl Capture {
    fn finish(self, stop: f64) -> Result<Waveforms> {
        let times = &self.data.time_s;
        ensure!(!self.data.solver.is_empty(), "Missing ngspice version");
        ensure!(
            times.len() >= 2 && (times[times.len() - 1] - stop).abs() <= stop * 1e-9,
            "Incomplete transient: last time {:?}, expected {stop}",
            times.last()
        );
        Ok(self.data)
    }

    unsafe fn collect(&mut self, row: *const Row, count: c_int) -> Result<()> {
        // SAFETY: ngspice owns the row, its pointers and NUL-terminated names
        // for the duration of SendData. Copy only the accepted scalar values.
        let row = unsafe { row.as_ref() }.context("Null solver row")?;
        let Probes { window, sw } = self.probes;
        let expected = 4 + 2 * c_int::from(window) + c_int::from(sw);
        ensure!(
            self.started && count == expected && row.count == expected && !row.values.is_null(),
            "Incomplete probe set"
        );
        let data = &mut self.data;
        ensure!(
            row.index as usize == data.time_s.len(),
            "Discontinuous solver row index"
        );
        ensure!(row.index < 1_000_000, "Transient sample limit exceeded");
        let mut values = [f64::NAN; 7];
        for &ptr in unsafe { std::slice::from_raw_parts(row.values, expected as usize) } {
            let vector = unsafe { ptr.as_ref() }.context("Null probe")?;
            ensure!(
                !vector.name.is_null() && !vector.is_complex && vector.real.is_finite(),
                "Invalid probe value"
            );
            let name = unsafe { CStr::from_ptr(vector.name) };
            let index = match name.to_bytes() {
                b"time" => 0,
                b"vds" | b"v(vds)" => 1,
                b"vsense#branch" | b"i(vsense)" => 2,
                b"vgs" | b"v(vgs)" => 3,
                b"lload#branch" | b"i(lload)" if window => 4,
                b"out" | b"v(out)" if window => 5,
                b"sw" | b"v(sw)" if sw => 6,
                _ => bail!("Unexpected probe: {name:?}"),
            };
            ensure!(
                values[index].is_nan() && vector.is_scale == (index == 0),
                "Duplicate probe or invalid time scale"
            );
            values[index] = vector.real;
        }
        let [time, vds, ids, vgs, il, out, vsw] = values;
        ensure!(
            time >= 0.0 && data.time_s.last().is_none_or(|&last| time > last),
            "Non-monotonic solver time"
        );
        data.time_s.push(time);
        data.vds_v.push(vds);
        data.ids_a.push(ids);
        data.vgs_v.push(vgs);
        if window {
            data.i_l_a.push(il);
            data.vout_v.push(out);
        }
        if sw {
            data.vsw_v.push(vsw);
        }
        Ok(())
    }
}

fn check(state: &Mutex<Capture>, code: c_int, phase: &str) -> Result<()> {
    let capture = state
        .lock()
        .map_err(|_| anyhow::anyhow!("Invalid solver callback state"))?;
    if let Some(message) = &capture.failure {
        bail!("ngspice {phase}: {message}");
    }
    ensure!(code == 0, "ngspice {phase} failed: {code}");
    Ok(())
}

unsafe extern "C" fn message(text: *const c_char, _: c_int, ctx: ContextPtr) -> c_int {
    let state = unsafe { &*ctx.cast::<Mutex<Capture>>() };
    if !text.is_null()
        && let Ok(mut capture) = state.lock()
    {
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        let lower = text.to_ascii_lowercase();
        // ngspice 在消息前加输出流名。只转发警告原文，不改变求解状态。
        let body = lower
            .strip_prefix("stderr ")
            .or_else(|| lower.strip_prefix("stdout "))
            .unwrap_or(&lower)
            .trim_start();
        // 隔离运行本就禁用了 spinit；模型参数被忽略的说明则可能单独回调。
        if !body.contains("can't find the initialization file spinit")
            && (body.starts_with("warning:")
                || body.starts_with("warning ")
                || body.contains("unrecognized")
                || body.contains("ignored")
                || body.contains("model issue"))
        {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "{text}");
        }
        if lower.contains("shared library")
            && capture.data.solver.is_empty()
            && let Some(version) = lower.split_whitespace().find(|s| s.starts_with("ngspice-"))
        {
            capture.data.solver = version.to_owned();
        }
        if lower.contains("error:")
            || lower.contains("error on line")
            || lower.contains("fatal")
            || lower.contains("simulation(s) aborted")
            || lower.contains("timestep too small")
        {
            capture.failure.get_or_insert_with(|| text.into_owned());
        }
    }
    0
}

unsafe extern "C" fn controlled_exit(
    status: c_int,
    _: bool,
    _: bool,
    _: c_int,
    ctx: ContextPtr,
) -> c_int {
    let state = unsafe { &*ctx.cast::<Mutex<Capture>>() };
    if let Ok(mut capture) = state.lock() {
        capture
            .failure
            .get_or_insert_with(|| format!("Unexpected controlled exit: {status}"));
    }
    0
}

unsafe extern "C" fn start_plot(_: *const c_void, _: c_int, ctx: ContextPtr) -> c_int {
    let state = unsafe { &*ctx.cast::<Mutex<Capture>>() };
    if let Ok(mut capture) = state.lock() {
        if capture.started {
            capture.failure = Some("Multiple solver plots".into());
        }
        capture.started = true;
    }
    0
}

unsafe extern "C" fn sample(row: *const Row, count: c_int, _: c_int, ctx: ContextPtr) -> c_int {
    let state = unsafe { &*ctx.cast::<Mutex<Capture>>() };
    if let Ok(mut capture) = state.lock()
        && let Err(error) = unsafe { capture.collect(row, count) }
    {
        // ngspice ignores SendData's return code. Stop this single-use child
        // before the solver itself allocates more unbounded plot data.
        eprintln!("ngspice sample: {error}");
        std::process::exit(1);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vector(name: &'static CStr, real: f64) -> Vector {
        Vector {
            name: name.as_ptr(),
            real,
            imaginary: 0.,
            is_scale: name == c"time",
            is_complex: false,
        }
    }

    #[test]
    fn sw_callback_uses_only_declared_ground_probe_in_both_modes() {
        let deck = |extra: &str| {
            Deck::parse(&format!(
                ".save v(vds) i(vsense) v(vgs){extra}\n.tran 1 2\n.end"
            ))
        };
        for invalid in [" v(sw) v(sw)", " v(sw) i(lload) v(out)", " v(sw,0)"] {
            assert!(deck(invalid).is_err());
        }
        for (extra, name) in [(" v(sw)", c"sw"), (" i(lload) v(out) V(SW)", c"v(sw)")] {
            let mut capture = Capture {
                probes: deck(extra).unwrap().probes,
                started: true,
                ..Default::default()
            };
            let mut channels = vec![
                vector(name, -0.75),
                vector(c"vds", 24.),
                vector(c"time", 0.),
                vector(c"vgs", 8.),
                vector(c"vsense#branch", 1.),
            ];
            if extra.contains("i(lload)") {
                channels.extend([vector(c"lload#branch", 2.), vector(c"out", 12.)]);
            }
            let values: Vec<_> = channels.iter().map(ptr::from_ref).collect();
            let count = values.len() as c_int;
            let row = Row {
                index: 0,
                count,
                values: values.as_ptr(),
            };
            // 所有向量和指针在回调返回前均有效。
            unsafe {
                assert!(capture.collect(&row, count - 1).is_err());
                capture.collect(&row, count).unwrap();
            }
            let wave = serde_json::to_value(capture.data).unwrap();
            assert_eq!(wave["vswV"][0], -0.75);
            assert_eq!(wave["vdsV"][0], 24.0);
            assert_eq!(wave.get("iLA").is_some(), extra.contains("i(lload)"));
        }
    }

    #[test]
    fn rejects_truncated_nonfinite_duplicate_or_discontinuous_samples() {
        let (vds, ids, vgs) = (
            vector(c"vds", 4.),
            vector(c"vsense#branch", 1.),
            vector(c"vgs", 2.),
        );
        let mut capture = Capture {
            started: true,
            ..Default::default()
        };
        capture.data.solver = "ngspice-46".into();
        let mut push = |index, time, probe: &Vector| {
            let t = vector(c"time", time);
            let values: [*const Vector; 4] = [&ids, &vds, &t, probe];
            let row = Row {
                index,
                count: 4,
                values: values.as_ptr(),
            };
            // SAFETY: all C fields and their pointees remain live through collect.
            unsafe { capture.collect(&row, 4) }
        };
        push(0, 0., &vgs).unwrap();
        assert!(push(2, 1., &vgs).is_err());
        assert!(push(1, 0., &vgs).is_err());
        assert!(push(1, 1., &ids).is_err());
        assert!(push(1, 1., &vector(c"vgs", f64::INFINITY)).is_err());
        push(1, 1., &vgs).unwrap();
        assert!(capture.finish(2.).is_err());
    }
}
