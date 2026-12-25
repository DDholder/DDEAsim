use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf, absolute},
    time::Instant,
};
use tempfile::TempDir;

pub struct Launch {
    pub fixture: Option<PathBuf>,
    pub run: Option<PathBuf>,
    pub shm: Option<String>,
    pub project: Option<PathBuf>,
    pub mode: String,
    pub mode_explicit: bool,
    pub peer_unavailable: bool,
    pub ui: Option<PathBuf>,
    pub url: String,
    pub profile: PathBuf,
    pub smoke: bool,
    pub timeout: u32,
    pub report: Option<PathBuf>,
    pub temporary: Option<TempDir>,
}

impl Launch {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self> {
        let mut config = Self {
            fixture: None,
            run: None,
            shm: None,
            project: None,
            mode: "circuit".into(),
            mode_explicit: false,
            peer_unavailable: false,
            ui: None,
            url: String::new(),
            profile: PathBuf::new(),
            smoke: false,
            timeout: 20000,
            report: None,
            temporary: None,
        };
        let mut args = args;
        while let Some(flag) = args.next() {
            let mut value = || args.next().with_context(|| format!("参数 {flag} 缺少取值"));
            match flag.as_str() {
                "--fixture" => config.fixture = Some(value()?.into()),
                "--run-dir" => config.run = Some(value()?.into()),
                "--shm" => config.shm = Some(value()?),
                "--project" => {
                    let path = value()?;
                    if path.trim().is_empty() {
                        bail!("--project 需要非空的工程路径")
                    }
                    config.project = Some(path.into());
                }
                "--mode" => {
                    config.mode = value()?;
                    config.mode_explicit = true;
                    if !matches!(config.mode.as_str(), "circuit" | "control") {
                        bail!("--mode 仅支持 circuit 或 control")
                    }
                }
                "--peer-unavailable" => config.peer_unavailable = true,
                "--ui-dir" => config.ui = Some(absolute(value()?)?),
                "--dev-url" => config.url = value()?,
                "--user-data-dir" => config.profile = absolute(value()?)?,
                "--smoke" => config.smoke = true,
                "--smoke-timeout-ms" => {
                    config.timeout = value()?.parse().context("无效的 --smoke-timeout-ms 数值")?;
                    if !(1..=3600000).contains(&config.timeout) {
                        bail!("--smoke-timeout-ms 必须在 1..=3600000 范围内")
                    }
                }
                "--smoke-report" => config.report = Some(value()?.into()),
                _ => bail!("未知的命令行参数：{flag}"),
            }
        }
        Ok(config)
    }

    pub fn resolve(&mut self) -> Result<()> {
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned));
        self.resolve_with_bundle_dir(exe_dir.as_deref())
    }

    pub fn resolve_with_bundle_dir(&mut self, exe_dir: Option<&Path>) -> Result<()> {
        if let Some(dir) = exe_dir {
            let bundle_path = dir.join("bundle.json");
            if bundle_path.is_file() {
                let raw = fs::read_to_string(&bundle_path)
                    .with_context(|| format!("读取包清单失败：{}", bundle_path.display()))?;
                let val: Value = serde_json::from_str(&raw)
                    .with_context(|| format!("包清单 JSON 无效：{}", bundle_path.display()))?;
                if val["peerUnavailable"] == true || val["standalone"] == true {
                    self.peer_unavailable = true;
                }
                if !self.mode_explicit
                    && let Some(bundle_mode) = val["mode"].as_str()
                {
                    if !matches!(bundle_mode, "circuit" | "control") {
                        bail!("bundle.json 中存在无效模式 '{bundle_mode}'");
                    }
                    self.mode = bundle_mode.to_owned();
                }
            }
        }
        // 无显式输入时由工作台新建空白模型，安装包中的示例仅供手动打开。
        let has_data = self.fixture.is_some() || self.run.is_some() || self.shm.is_some();
        if let Some(project) = &mut self.project {
            *project = absolute(&*project)?;
            if !self.mode_explicit {
                let ext = project
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if ext == "ddea" {
                    self.mode = "control".into();
                } else if ext == "ddec" {
                    self.mode = "circuit".into();
                }
            }
        }
        if self.profile.as_os_str().is_empty() {
            self.profile = if self.smoke {
                let temp = tempfile::Builder::new().prefix("ddea_smoke_").tempdir()?;
                let path = temp.path().to_owned();
                self.temporary = Some(temp);
                path
            } else {
                env::var_os("LOCALAPPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(env::temp_dir)
                    .join("DDEAsim/WebView2")
            };
        }
        fs::create_dir_all(&self.profile)?;
        if self.url.is_empty() {
            self.url = "https://app.ddea.local/index.html".into();
            if self.ui.is_none() {
                self.ui = search(
                    roots(),
                    &["ui/index.html", "ui/packages/workbench/dist/index.html"],
                )
                .and_then(|p| p.parent().map(Path::to_owned));
            }
            if !self
                .ui
                .as_ref()
                .is_some_and(|p| p.join("index.html").is_file())
            {
                bail!(
                    "未找到 UI 构建产物；请先运行 pnpm -r --if-present build 或传入 --ui-dir <路径>"
                )
            }
        } else {
            // A page allowed onto the native bridge may open runs and export
            // files. --dev-url is for the local Vite server, not arbitrary sites.
            if !matches!(
                origin(&self.url),
                Some((_, "localhost" | "127.0.0.1" | "[::1]", _))
            ) {
                bail!("--dev-url 仅允许本地回环 HTTP(S) 地址")
            }
            self.ui = None;
        }
        // 工程或波形必须等宿主发出加载结果，不能先用演示画布完成冒烟验证。
        let demo = !has_data && self.project.is_none();
        if demo || self.mode == "control" {
            let end = self.url.find('#').unwrap_or(self.url.len());
            let sep = if self.url[..end].contains('?') {
                '&'
            } else {
                '?'
            };
            let query = self.url[..end].split_once('?').map_or("", |(_, q)| q);
            let requested = query.split('&').find_map(|arg| arg.strip_prefix("mode="));
            let mut extra = Vec::new();
            if requested.is_none() {
                extra.push(format!("mode={}", self.mode));
            }
            if demo && !query.split('&').any(|arg| arg.starts_with("surface=")) {
                let surface = if requested == Some("control") {
                    "control"
                } else {
                    &self.mode
                };
                extra.push(format!("surface={surface}"));
            }
            if !extra.is_empty() {
                self.url
                    .insert_str(end, &format!("{sep}{}", extra.join("&")));
            }
        }
        Ok(())
    }

    pub fn builtin(&self, id: &str) -> Option<PathBuf> {
        let candidates: &[&str] = match id {
            "b0_buck" => &[
                "tests/app/fixtures/b0_buck_reference.json",
                "fixtures/b0_buck_reference.json",
            ],
            "v01_rc" => &[
                "tests/app/fixtures/v01_rc_analytical.json",
                "fixtures/v01_rc_analytical.json",
            ],
            "v01_rl" => &[
                "tests/app/fixtures/v01_rl_analytical.json",
                "fixtures/v01_rl_analytical.json",
            ],
            "v09_dpt" => &[
                "tests/app/fixtures/a4/v09_model_diff/dpt_waveform.json",
                "fixtures/a4/v09_model_diff/dpt_waveform.json",
                "fixtures/v09_dpt.json",
            ],
            "v10_pfc_batch" => &[
                "tests/app/fixtures/a4/v10_pfc_batch/pfc_10khz_harmonics_waveform.json",
                "fixtures/a4/v10_pfc_batch/pfc_10khz_harmonics_waveform.json",
                "fixtures/v10_pfc_batch.json",
            ],
            "v11_sweep" => &[
                "tests/app/fixtures/a4/v11_sweep/l0_analytical.json",
                "fixtures/a4/v11_sweep/l0_analytical.json",
                "fixtures/v11_sweep.json",
            ],
            _ => return None,
        };
        let dirs = self
            .run
            .iter()
            .chain(&self.fixture)
            .chain(&self.ui)
            .cloned()
            .chain(roots());
        search(dirs, candidates)
    }
}

// The workbench supports exactly four host names. Do not parse userinfo,
// escape sequences or other ambiguous authorities as a trusted host.
pub fn origin(url: &str) -> Option<(&str, &str, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let default_port = match scheme {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = ["app.ddea.local", "localhost", "127.0.0.1", "[::1]"]
        .into_iter()
        .find(|name| authority.starts_with(name))?;
    let suffix = &authority[host.len()..];
    let port = if suffix.is_empty() {
        default_port
    } else {
        let digits = suffix.strip_prefix(':')?;
        if !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    Some((scheme, host, port))
}

fn roots() -> impl Iterator<Item = PathBuf> {
    env::current_exe().into_iter().chain(env::current_dir())
}

fn search(roots: impl Iterator<Item = PathBuf>, names: &[&str]) -> Option<PathBuf> {
    for root in roots {
        let Ok(root) = absolute(root) else { continue };
        for dir in root.ancestors().take(8) {
            for name in names {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

pub struct Report {
    pub stage: &'static str,
    pub code: u8,
    pub message: String,
    pub details: Value,
    pub buffer_bytes: usize,
    start: Instant,
}

impl Report {
    pub fn new() -> Self {
        Self {
            stage: "resolve_paths",
            code: 4,
            message: String::new(),
            details: json!({}),
            buffer_bytes: 0,
            start: Instant::now(),
        }
    }
    pub fn finish(&mut self, code: u8, message: impl Into<String>) {
        self.code = code;
        self.message = message.into();
    }
    pub fn write(&self, config: &Launch) -> Result<()> {
        let Some(path) = &config.report else {
            return Ok(());
        };
        let mut data = self.details.clone();
        let metadata = json!({"ok":self.code==0,"exitCode":self.code,"timedOut":self.code==5,"stage":self.stage,
            "scopeRendered":self.code==0 && self.stage=="scope.rendered",
            "a3Rendered":self.code==0 && self.stage=="a3.rendered",
            "message":self.message,
            "mode":config.mode,"uiDir":config.ui.as_deref().unwrap_or(Path::new("")),"userDataDir":config.profile,
            "elapsedMs":self.start.elapsed().as_millis(),"sharedBufferPosted":self.buffer_bytes>0,"sharedBufferBytes":self.buffer_bytes});
        data.as_object_mut()
            .unwrap()
            .extend(metadata.as_object().unwrap().clone());
        if let Some(p) = &config.fixture {
            data["fixturePath"] = json!(p);
        }
        if let Some(p) = &config.run {
            data["runDir"] = json!(p);
        }
        if let Some(p) = &config.project {
            data["projectPath"] = json!(p);
        }
        if let Some(name) = &config.shm {
            data["shmName"] = json!(name);
        }
        if config.peer_unavailable {
            data["peerUnavailable"] = json!(true);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_vec_pretty(&data)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> Result<Launch> {
        Launch::parse(s.split_whitespace().map(str::to_owned))
    }
    #[test]
    fn bad_arguments() {
        for line in [
            "--missing",
            "--mode foo",
            "--fixture",
            "--smoke-timeout-ms 0",
            "--smoke-timeout-ms 3600001",
            "--smoke-timeout-ms abc",
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }
    #[test]
    fn dev_bridge_only_on_loopback() {
        for url in [
            "https://example.org",
            "http://localhost.example.org/",
            "http://localhost@elsewhere",
            "http://[::1]:99999",
            "file:///index.html",
            "https://app.ddea.local/",
        ] {
            assert!(
                parse(&format!("--smoke --dev-url {url}"))
                    .unwrap()
                    .resolve()
                    .is_err(),
                "{url}"
            );
        }
        assert_eq!(
            origin("http://[::1]:5173/?a=b"),
            Some(("http", "[::1]", 5173))
        );
        assert_eq!(origin("http://127.0.0.1:80/"), origin("http://127.0.0.1/"));
    }
    #[test]
    fn control_url_and_ephemeral_profile() -> Result<()> {
        let mut cfg = parse(
            "--dev-url http://localhost:4444/?foo=1#scope --smoke --mode control --fixture 样例.json",
        )?;
        cfg.resolve()?;
        assert_eq!(cfg.url, "http://localhost:4444/?foo=1&mode=control#scope");
        assert_eq!(cfg.fixture.as_deref(), Some(Path::new("样例.json")));
        let temp = cfg.profile.clone();
        assert!(temp.is_dir());
        drop(cfg);
        assert!(!temp.exists());
        Ok(())
    }
    #[test]
    fn project_flag_infers_mode_and_peer_unavailable() -> Result<()> {
        assert!(parse("--project").is_err());
        assert!(Launch::parse(["--project".into(), "  ".into()].into_iter()).is_err());

        let mut ddea = parse(
            "--dev-url http://127.0.0.1:5173/ --smoke --project ctrl.ddea --peer-unavailable",
        )?;
        ddea.resolve()?;
        assert_eq!(ddea.mode, "control");
        assert!(ddea.peer_unavailable);
        assert!(ddea.url.contains("mode=control"));

        let mut ddec = parse("--dev-url http://127.0.0.1:5173/ --smoke --project buck.ddec")?;
        ddec.resolve()?;
        assert_eq!(ddec.mode, "circuit");
        assert!(!ddec.peer_unavailable);
        assert!(!ddec.url.contains("mode=control"));

        let mut explicit =
            parse("--dev-url http://127.0.0.1:5173/ --smoke --project ctrl.ddea --mode circuit")?;
        explicit.resolve()?;
        assert_eq!(explicit.mode, "circuit");
        Ok(())
    }

    #[test]
    fn launch_starts_blank_even_with_bundled_examples() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let package = tmp.path();
        let ui = package.join("ui");
        fs::create_dir(&ui)?;
        fs::write(ui.join("index.html"), "<html></html>")?;
        let resolve = |args: &str| -> Result<Launch> {
            let mut cfg = parse(args)?;
            cfg.ui = Some(ui.clone());
            cfg.profile = package.join("profile");
            cfg.resolve_with_bundle_dir(Some(package))?;
            Ok(cfg)
        };
        let bare = resolve("")?;
        assert_eq!(bare.mode, "circuit");
        assert!(bare.url.ends_with("?mode=circuit&surface=circuit"));
        let sample = package.join("fixtures/a3/v06_buck_coupled/buck_coupled.ddec");
        fs::create_dir_all(sample.parent().unwrap())?;
        fs::write(&sample, "{}")?;
        for flags in ["", "--smoke", "--mode circuit"] {
            let cfg = resolve(flags)?;
            assert!(cfg.project.is_none());
            assert!(cfg.url.ends_with("?mode=circuit&surface=circuit"));
        }
        let mut explicit =
            Launch::parse(["--project".into(), sample.to_string_lossy().into_owned()].into_iter())?;
        explicit.ui = Some(ui.clone());
        explicit.profile = package.join("profile");
        explicit.resolve_with_bundle_dir(Some(package))?;
        assert_eq!(explicit.project, Some(sample));
        assert!(!explicit.url.contains("surface="));
        let control = resolve("--mode control")?;
        assert!(control.project.is_none());
        assert!(control.url.ends_with("?mode=control&surface=control"));
        for flags in ["--fixture a.json", "--run-dir run", "--shm local"] {
            let cfg = resolve(flags)?;
            assert!(cfg.project.is_none());
            assert!(!cfg.url.contains("surface="));
        }
        let cfg = resolve("--project sub.ddea")?;
        assert_eq!(cfg.project, Some(absolute("sub.ddea")?));
        assert_eq!(cfg.mode, "control");
        assert!(!cfg.url.contains("surface="));
        Ok(())
    }

    #[test]
    fn bundle_json_enforces_standalone_peer_unavailable_and_default_mode() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ui_dir = tmp.path().join("ui");
        fs::create_dir_all(&ui_dir)?;
        fs::write(ui_dir.join("index.html"), "<html></html>")?;
        fs::write(
            tmp.path().join("bundle.json"),
            r#"{"mode":"control","standalone":true,"peerUnavailable":true}"#,
        )?;

        let mut cfg = parse(&format!("--smoke --ui-dir {}", ui_dir.display()))?;
        cfg.resolve_with_bundle_dir(Some(tmp.path()))?;
        assert_eq!(cfg.mode, "control");
        assert!(cfg.peer_unavailable);
        assert!(cfg.url.contains("mode=control"));

        let mut explicit = parse(&format!(
            "--smoke --ui-dir {} --mode circuit",
            ui_dir.display()
        ))?;
        explicit.resolve_with_bundle_dir(Some(tmp.path()))?;
        assert_eq!(explicit.mode, "circuit");
        assert!(explicit.peer_unavailable);
        Ok(())
    }

    #[test]
    fn builtin_registers_stage_a4_fixture_ids() -> Result<()> {
        let mut cfg = parse("--dev-url http://127.0.0.1:5173/ --smoke")?;
        cfg.resolve()?;
        cfg.fixture = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
        for id in [
            "b0_buck",
            "v01_rc",
            "v01_rl",
            "v09_dpt",
            "v10_pfc_batch",
            "v11_sweep",
        ] {
            let found = cfg.builtin(id);
            assert!(found.is_some(), "missing builtin fixture '{id}'");
            assert!(found.unwrap().is_file(), "builtin '{id}' not a file");
        }
        assert!(cfg.builtin("nonexistent").is_none());
        Ok(())
    }
}
