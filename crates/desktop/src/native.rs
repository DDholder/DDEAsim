//! All COM objects live on the window's STA. Callbacks only queue work: a modal
//! file picker or controller shutdown must not reenter a WebView2 event handler.
use crate::bridge::Bridge;
use crate::config::{Launch, Report, origin};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM,
        },
        System::{
            Com::*,
            LibraryLoader::GetModuleHandleW,
            Threading::{OpenProcess, PROCESS_SYNCHRONIZE},
        },
        UI::{Controls::Dialogs::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w},
};

const ACTIVATE_CHECK: u32 = WM_APP + 2;
const WATCHDOG: usize = 1001;
const POLL: usize = 1002;

enum Event {
    Environment(windows::core::Result<ICoreWebView2Environment>),
    Controller(windows::core::Result<ICoreWebView2Controller>),
    NavigationFailed(i32),
    Message(String),
}

#[derive(Clone)]
struct Notify(HWND, Sender<Event>);
impl Notify {
    fn push(&self, event: Event) -> windows::core::Result<()> {
        if self.1.send(event).is_ok() {
            unsafe {
                PostMessageW(Some(self.0), WM_APP, WPARAM(0), LPARAM(0))?;
            }
        }
        Ok(())
    }
}

// 每个宿主 STA 只有一个主窗口。窗口过程只需控制器，不借用消息泵中可变的 Host。
thread_local! {
    static RESIZE_TARGET: RefCell<Option<(HWND, ICoreWebView2Controller)>> = const { RefCell::new(None) };
}

fn resize(hwnd: HWND, controller: &ICoreWebView2Controller) -> windows::core::Result<()> {
    let mut rect = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut rect)?;
        if rect.right > 0 && rect.bottom > 0 {
            controller.SetBounds(rect)?;
        }
    }
    Ok(())
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // 拖动边框时系统运行嵌套消息循环，不能依赖外层消息泵收到自定义消息。
            WM_SIZE if wp.0 != SIZE_MINIMIZED as usize => {
                let target = RESIZE_TARGET.with_borrow(Clone::clone);
                if let Some((owner, controller)) = target
                    && owner == hwnd
                    && let Err(e) = resize(hwnd, &controller)
                {
                    eprintln!("[DDEAsim] 同步 WebView2 客户区失败：{e}");
                }
            }
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) != 0 {
                    let _ = PostMessageW(Some(hwnd), ACTIVATE_CHECK, WPARAM(0), LPARAM(0));
                }
            }
            // Unwind the pump and close the controller before the HWND owner
            // destroys its window. In particular, don't close it from a callback.
            WM_CLOSE | WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

fn create_window(config: &Launch) -> Result<Window> {
    unsafe {
        let class = WNDCLASSW {
            hInstance: HINSTANCE(GetModuleHandleW(None)?.0),
            lpfnWndProc: Some(proc),
            lpszClassName: w!("DDEAsimDesktopHostWindow"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        ensure!(
            RegisterClassW(&class) != 0,
            "RegisterClassW: {}",
            windows::core::Error::from_thread()
        );
        let hwnd = CreateWindowExW(
            Default::default(),
            class.lpszClassName,
            w!("DDEAsim · 电路与控制算法工作台"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1360,
            860,
            None,
            None,
            Some(class.hInstance),
            None,
        )?;
        let window = Window(hwnd);
        let _ = ShowWindow(
            hwnd,
            if config.smoke {
                SW_SHOWNOACTIVATE
            } else {
                SW_SHOW
            },
        );
        if config.smoke {
            ensure!(
                SetTimer(Some(hwnd), WATCHDOG, config.timeout, None) != 0,
                "无法启动看门狗定时器"
            );
        }
        Ok(window)
    }
}

pub fn run(config: &Launch, report: &mut Report) -> Result<()> {
    report.stage = "create_window";
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let _apartment = Apartment;
    let window = create_window(config)?;
    let (sender, events) = channel();
    let notify = Notify(window.0, sender);
    report.stage = "init_webview2";
    let ready = notify.clone();
    unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(config.profile.as_os_str()),
            None,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                ready.push(Event::Environment(
                    hr.and_then(|_| env.ok_or_else(|| E_POINTER.into())),
                ))
            })),
        )?;
    }
    let mut host = Host {
        hwnd: window.0,
        env: None,
        controller: None,
        browser: None,
        shared: None,
        seq: 0,
    };
    let result = host.pump(config, report, notify, events);
    RESIZE_TARGET.take();
    // Capture the handle before Close to avoid racing browser exit/PID reuse.
    unsafe {
        let process = host
            .browser
            .as_ref()
            .filter(|_| config.temporary.is_some())
            .and_then(|web| {
                let mut pid = 0;
                web.BrowserProcessId(&mut pid).ok()?;
                OpenProcess(PROCESS_SYNCHRONIZE, false, pid).ok()
            });
        if let Some(controller) = host.controller.as_ref() {
            let _ = controller.Close();
        }
        drop(host);
        drop(window);
        if let Some(p) = process {
            // WebView2 finishes closing asynchronously on this STA. A plain
            // WaitForSingleObject blocks those messages, leaving profile files
            // open when the temporary directory gets dropped.
            // 并行构建时退出可能较慢，仅冒烟测试使用临时配置目录并等待其进程退出。
            let until = Instant::now() + Duration::from_secs(16);
            let mut msg = MSG::default();
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                let signal = MsgWaitForMultipleObjectsEx(
                    Some(&[p]),
                    left.as_millis() as u32,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
                if signal.0 != WAIT_OBJECT_0.0 + 1 {
                    break;
                }
                if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let _ = CloseHandle(p);
        }
    }
    result
}

enum FileAction {
    Open,
    Save,
    CreateNew,
}

pub struct Host {
    hwnd: HWND,
    env: Option<ICoreWebView2Environment>,
    controller: Option<ICoreWebView2Controller>,
    browser: Option<ICoreWebView2>,
    shared: Option<(ICoreWebView2Environment12, ICoreWebView2_17)>,
    seq: u64,
}

impl Host {
    fn pump(
        &mut self,
        config: &Launch,
        report: &mut Report,
        notify: Notify,
        events: Receiver<Event>,
    ) -> Result<()> {
        let mut bridge = Bridge::default();
        let mut msg = MSG::default();
        loop {
            match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
                -1 => {
                    bridge.shutdown();
                    return Err(windows::core::Error::from_thread().into());
                }
                0 => {
                    bridge.shutdown();
                    if config.smoke {
                        report.finish(4, "冒烟验证完成前窗口已关闭");
                    } else {
                        report.finish(0, "");
                    }
                    return Ok(());
                }
                _ => {}
            }
            if msg.hwnd == self.hwnd {
                match msg.message {
                    ACTIVATE_CHECK => bridge.on_window_activate(self)?,
                    WM_TIMER if msg.wParam.0 == WATCHDOG => {
                        bridge.shutdown();
                        report.finish(
                            5,
                            format!(
                                "冒烟看门狗在 {} ms 后超时（阶段：{}）",
                                config.timeout, report.stage
                            ),
                        );
                        return Ok(());
                    }
                    WM_TIMER if msg.wParam.0 == POLL => bridge.poll(self, report)?,
                    _ => {}
                }
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for event in events.try_iter() {
                match event {
                    Event::Environment(env) => {
                        let env = env.context("WebView2 环境创建失败")?;
                        report.stage = "creating_controller";
                        let ready = notify.clone();
                        unsafe {
                            env.CreateCoreWebView2Controller(
                                self.hwnd,
                                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                                    move |hr, controller| {
                                        ready.push(Event::Controller(hr.and_then(|_| {
                                            controller.ok_or_else(|| E_POINTER.into())
                                        })))
                                    },
                                )),
                            )?;
                        }
                        self.env = Some(env);
                    }
                    Event::Controller(controller) => {
                        self.controller = Some(controller.context("WebView2 控制器创建失败")?);
                        report.stage = "navigating";
                        self.navigate(config, notify.clone())?;
                    }
                    Event::NavigationFailed(status) => {
                        bridge.shutdown();
                        report.stage = "navigation_failed";
                        report.finish(2, format!("页面导航失败（WebErrorStatus={status}）"));
                        return Ok(());
                    }
                    Event::Message(text) => {
                        if bridge.handle(self, config, report, &text)? {
                            bridge.shutdown();
                            return Ok(());
                        }
                    }
                }
            }
            bridge.poll_jobs(self, report)?;
        }
    }
    fn navigate(&mut self, config: &Launch, notify: Notify) -> Result<()> {
        let controller = self.controller.as_ref().context("缺少 WebView2 控制器")?;
        let env = self.env.as_ref().context("缺少 WebView2 运行环境")?;
        RESIZE_TARGET.set(Some((self.hwnd, controller.clone())));
        resize(self.hwnd, controller)?;
        unsafe {
            controller.SetIsVisible(true)?;
            let web = controller.CoreWebView2()?;
            let settings = web.Settings()?;
            settings.SetIsStatusBarEnabled(false)?;
            if config.smoke {
                settings.SetAreDefaultScriptDialogsEnabled(false)?;
            }
            if let Some(ui) = &config.ui {
                web.cast::<ICoreWebView2_3>()?
                    .SetVirtualHostNameToFolderMapping(
                        w!("app.ddea.local"),
                        &HSTRING::from(ui.as_os_str()),
                        COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS,
                    )?;
            }
            self.shared = env.cast().ok().zip(web.cast().ok());
            let mut token = 0;
            // Only the launch origin is entitled to the file/SHM bridge. Block
            // cross-origin redirects too, including during queued replies.
            let allowed = config.url.clone();
            let launch_url = allowed.clone();
            web.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut raw = PWSTR::null();
                        args.Uri(&mut raw)?;
                        let uri = CoTaskMemPWSTR::from(raw).to_string();
                        if !same_origin(&uri, &allowed) {
                            args.SetCancel(true)?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let messages = notify.clone();
            web.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut raw = PWSTR::null();
                        args.Source(&mut raw)?;
                        if same_origin(&CoTaskMemPWSTR::from(raw).to_string(), &launch_url) {
                            let mut body = PWSTR::null();
                            args.WebMessageAsJson(&mut body)?;
                            messages
                                .push(Event::Message(CoTaskMemPWSTR::from(body).to_string()))?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            web.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut ok = BOOL::default();
                        args.IsSuccess(&mut ok)?;
                        if !ok.as_bool() {
                            let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                            args.WebErrorStatus(&mut status)?;
                            notify.push(Event::NavigationFailed(status.0))?;
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            web.Navigate(&HSTRING::from(&config.url))?;
            self.browser = Some(web);
        }
        Ok(())
    }
    pub fn send(&mut self, kind: &str, payload: Value) -> Result<()> {
        self.send_serialized(kind, payload)
    }
    pub fn send_serialized(&mut self, kind: &str, payload: impl serde::Serialize) -> Result<()> {
        #[derive(serde::Serialize)]
        struct Envelope<'a, T> {
            #[serde(rename = "protocolVersion")]
            version: &'static str,
            id: String,
            #[serde(rename = "type")]
            kind: &'a str,
            payload: T,
        }
        self.seq += 1;
        let envelope = Envelope {
            version: "1.0",
            id: format!("host-{}", self.seq),
            kind,
            payload,
        };
        let browser = self.browser.as_ref().context("缺少 WebView2 工作台视图")?;
        unsafe {
            browser.PostWebMessageAsJson(&HSTRING::from(serde_json::to_string(&envelope)?))?;
        }
        Ok(())
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub fn supports_shared(&self) -> bool {
        self.shared.is_some()
    }
    pub fn post_buffer(&self, bytes: &[u8], meta: Value) -> Result<()> {
        let Some((env, web)) = &self.shared else {
            bail!("当前环境不支持共享缓冲区");
        };
        ensure!(!bytes.is_empty(), "包络缓冲区为空");
        unsafe {
            let buffer = env.CreateSharedBuffer(bytes.len() as u64)?;
            let mut dest = std::ptr::null_mut();
            buffer.Buffer(&mut dest)?;
            ensure!(!dest.is_null(), "WebView2 共享缓冲区指针为空");
            // WebView2 owns this fresh writable mapping of exactly bytes.len().
            // Drop our COM reference, but let JS releaseBuffer end its lifetime.
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
            web.PostSharedBufferToScript(
                &buffer,
                COREWEBVIEW2_SHARED_BUFFER_ACCESS_READ_ONLY,
                &HSTRING::from(meta.to_string()),
            )?;
        }
        Ok(())
    }
    pub fn poll_interval(&self, ms: Option<u32>) -> Result<()> {
        unsafe {
            if let Some(ms) = ms {
                ensure!(
                    SetTimer(Some(self.hwnd), POLL, ms.max(16), None) != 0,
                    "无法启动 SHM 轮询定时器"
                );
            } else {
                let _ = KillTimer(Some(self.hwnd), POLL);
            }
        }
        Ok(())
    }
    pub fn pick_folder(&self) -> Option<PathBuf> {
        unsafe {
            let picker: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
            picker
                .SetOptions(
                    picker.GetOptions().ok()?
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST,
                )
                .ok()?;
            picker.SetTitle(w!("打开 DDEAsim 运行目录")).ok()?;
            picker.Show(Some(self.hwnd)).ok()?;
            let path = picker
                .GetResult()
                .ok()?
                .GetDisplayName(SIGDN_FILESYSPATH)
                .ok()?;
            Some(CoTaskMemPWSTR::from(path).to_string().into())
        }
    }
    pub fn pick_pcb(&self, action: &str) -> Option<PathBuf> {
        match action {
            "history" | "experimentHistory" | "experimentWindow" => self.pick_folder(),
            "open" => self.run_file_dialog(
                w!("只读打开 KiCad 版图、PCB 分析配置或试片"),
                w!("PCB 分析\0*.kicad_pcb;*.json\0KiCad 版图\0*.kicad_pcb\0分析配置与试片\0*.json\0"),
                PCWSTR::null(), "", FileAction::Open,
            ),
            "save" => self.run_file_dialog(
                w!("另存 PCB 分析配置（请选择新文件）"),
                w!("PCB 分析配置\0*.json\0"),
                w!("json"), "PCB 分析配置.json", FileAction::CreateNew,
            ),
            "experimentExport" => self.run_file_dialog(
                w!("导出 PCB 多物理对照报告（请选择新文件）"),
                w!("Markdown 报告\0*.md\0"),
                w!("md"), "PCB 多物理对照.md", FileAction::CreateNew,
            ),
            "export" => self.run_file_dialog(
                w!("导出 PCB 布局对照报告（请选择新文件）"),
                w!("Markdown 报告\0*.md\0"),
                w!("md"), "PCB 布局对照.md", FileAction::CreateNew,
            ),
            _ => None,
        }
    }
    pub fn pick_project(&self) -> Option<PathBuf> {
        self.run_file_dialog(
            w!("打开 DDEAsim 工程"),
            w!("DDEAsim 工程\0*.ddec;*.ddea\0电路工程\0*.ddec\0控制算法工程\0*.ddea\0所有文件\0*.*\0"),
            PCWSTR::null(),
            "",
            FileAction::Open,
        )
    }
    pub fn pick_new_circuit(&self, template: bool) -> Result<Option<PathBuf>> {
        let path = self.run_file_dialog(
            if template {
                w!("另存电路模板（请选择新文件）")
            } else {
                w!("保存通用 L1 电路（请选择新文件）")
            },
            if template {
                w!("DDEAsim 电路模板\0*.ddec\0")
            } else {
                w!("DDEAsim 电路工程\0*.ddec\0")
            },
            w!("ddec"),
            if template {
                "电路模板.ddec"
            } else {
                "电路.ddec"
            },
            FileAction::CreateNew,
        );
        if path.is_none() {
            let code = unsafe { CommDlgExtendedError() }.0;
            ensure!(code == 0, "无法打开电路文件对话框（错误码 {code}）。");
        }
        Ok(path)
    }

    pub fn pick_new_control(&self, template: bool) -> Result<Option<PathBuf>> {
        let path = self.run_file_dialog(
            if template {
                w!("导出内置控制模板（请选择新文件）")
            } else {
                w!("保存独立控制实验（请选择新文件）")
            },
            w!("DDEAsim 控制算法工程\0*.ddea\0"),
            w!("ddea"),
            if template {
                "控制模板.ddea"
            } else {
                "独立控制实验.ddea"
            },
            FileAction::CreateNew,
        );
        if path.is_none() {
            let code = unsafe { CommDlgExtendedError() }.0;
            ensure!(code == 0, "无法打开控制工程文件对话框（错误码 {code}）。");
        }
        Ok(path)
    }

    pub fn pick_editor_draft(&self, save: bool) -> Result<Option<PathBuf>> {
        let title = if save {
            w!("另存独立草稿（请选择新文件）")
        } else {
            w!("恢复独立草稿")
        };
        let path = self.run_file_dialog(
            title,
            w!("DDEAsim 独立草稿\0*.ddraft\0"),
            w!("ddraft"),
            if save { "草稿.ddraft" } else { "" },
            if save {
                FileAction::CreateNew
            } else {
                FileAction::Open
            },
        );
        if path.is_none() {
            let code = unsafe { CommDlgExtendedError() }.0;
            ensure!(code == 0, "无法打开草稿文件对话框（错误码 {code}）。");
        }
        Ok(path)
    }

    pub fn pick_file(&self, save_format: Option<&str>) -> Option<PathBuf> {
        let (filter, ext, name) = match save_format {
            Some("csv") => (
                w!("原始 CSV 文件\0*.csv\0所有文件\0*.*\0"),
                w!("csv"),
                "waveform.raw.csv",
            ),
            Some("markdown" | "md") => (
                w!("Markdown 报告\0*.md\0所有文件\0*.*\0"),
                w!("md"),
                "comparison_report.md",
            ),
            Some("html") => (
                w!("HTML 报告\0*.html\0所有文件\0*.*\0"),
                w!("html"),
                "comparison_report.html",
            ),
            Some("report_json") => (
                w!("JSON 报告\0*.json\0所有文件\0*.*\0"),
                w!("json"),
                "comparison_report.json",
            ),
            Some(_) => (
                w!("原始 JSON 文件\0*.json\0所有文件\0*.*\0"),
                w!("json"),
                "waveform.raw.json",
            ),
            None => (
                w!("DDEAsim 文件\0*.json;*.ddea;*.ddec;*.lib;*.subckt;*.csv\0所有文件\0*.*\0"),
                PCWSTR::null(),
                "",
            ),
        };
        let title = match save_format {
            Some("markdown" | "md" | "html" | "report_json") => w!("导出 DDEAsim 对比报告"),
            Some(_) => w!("导出 DDEAsim 原始波形"),
            None => w!("打开 DDEAsim 文件"),
        };
        self.run_file_dialog(
            title,
            filter,
            ext,
            name,
            if save_format.is_some() {
                FileAction::Save
            } else {
                FileAction::Open
            },
        )
    }
    pub fn pick_header_file(&self) -> Option<PathBuf> {
        self.run_file_dialog(
            w!("导入 C-Block 头文件"),
            w!("C 头文件\0*.h\0所有文件\0*.*\0"),
            PCWSTR::null(),
            "",
            FileAction::Open,
        )
    }
    pub fn pick_sweep_file(&self) -> Option<PathBuf> {
        self.run_file_dialog(
            w!("导入扫频数据"),
            w!("扫频数据文件\0*.json;*.csv\0所有文件\0*.*\0"),
            PCWSTR::null(),
            "",
            FileAction::Open,
        )
    }
    pub fn pick_batch_file(&self) -> Option<PathBuf> {
        self.run_file_dialog(
            w!("打开批量清单或摘要"),
            w!("批量清单文件\0*.json\0所有文件\0*.*\0"),
            PCWSTR::null(),
            "",
            FileAction::Open,
        )
    }
    fn run_file_dialog(
        &self,
        title: PCWSTR,
        filter: PCWSTR,
        ext: PCWSTR,
        name: &str,
        action: FileAction,
    ) -> Option<PathBuf> {
        let mut path = vec![0u16; 32768];
        for (unit, c) in path.iter_mut().zip(name.encode_utf16()) {
            *unit = c;
        }
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.hwnd,
            lpstrTitle: title,
            lpstrFilter: filter,
            lpstrDefExt: ext,
            lpstrFile: PWSTR(path.as_mut_ptr()),
            nMaxFile: path.len() as u32,
            Flags: OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | match action {
                    FileAction::Open => OFN_FILEMUSTEXIST,
                    FileAction::Save => OFN_OVERWRITEPROMPT,
                    // 草稿只写新文件，不能向用户错误承诺可覆盖。
                    FileAction::CreateNew => OFN_NOTESTFILECREATE,
                },
            ..Default::default()
        };
        let ok = unsafe {
            if matches!(action, FileAction::Open) {
                GetOpenFileNameW(&mut dialog)
            } else {
                GetSaveFileNameW(&mut dialog)
            }
        };
        if !ok.as_bool() {
            return None;
        }
        let end = path.iter().position(|&c| c == 0)?;
        Some(String::from_utf16(&path[..end]).ok()?.into())
    }
}

fn same_origin(uri: &str, allowed: &str) -> bool {
    origin(uri).is_some_and(|found| Some(found) == origin(allowed))
}

#[test]
fn webview_tracks_client_during_resize() -> Result<()> {
    thread_local! {
        static OUTCOME: RefCell<Option<Result<()>>> = const { RefCell::new(None) };
    }

    fn check(hwnd: HWND, controller: &ICoreWebView2Controller) -> Result<()> {
        let verify = || -> Result<RECT> {
            let mut client = RECT::default();
            let mut bounds = RECT::default();
            unsafe {
                GetClientRect(hwnd, &mut client)?;
                controller.Bounds(&mut bounds)?;
            }
            ensure!(
                client == bounds,
                "客户区 {client:?} 与 WebView2 {bounds:?} 不一致"
            );
            Ok(client)
        };

        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE.0 as isize);
            let mut last = verify()?;
            for (width, height) in [(800, 540), (1230, 780), (960, 630)] {
                SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    width,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )?;
                let current = verify()?;
                ensure!(current != last, "调整窗口后客户区未改变");
                last = current;
            }
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            ensure!(IsZoomed(hwnd).as_bool(), "最大化失败");
            verify()?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            ensure!(!IsZoomed(hwnd).as_bool(), "还原失败");
            ensure!(verify()? == last, "窗口还原后客户区尺寸不符");
            Ok(())
        }
    }

    // 在同一次窗口回调内改变尺寸并立即读取真实控制器，期间不返回外层消息泵。
    unsafe extern "system" fn on_timer(_: HWND, _: u32, id: usize, _: u32) {
        if let Some((hwnd, controller)) = RESIZE_TARGET.with_borrow(Clone::clone) {
            unsafe {
                let _ = KillTimer(None, id);
            }
            OUTCOME.set(Some(check(hwnd, &controller)));
            unsafe { PostQuitMessage(0) };
        }
    }

    let ui = tempfile::tempdir()?;
    std::fs::write(
        ui.path().join("index.html"),
        "<!doctype html><title>窗口缩放测试</title>",
    )?;
    let mut config = Launch::parse(["--smoke".to_owned()].into_iter())?;
    config.ui = Some(ui.path().to_owned());
    config.resolve()?;
    let mut report = Report::new();
    let id = unsafe { SetTimer(None, 0, 50, Some(on_timer)) };
    ensure!(id != 0, "无法启动缩放测试定时器");
    run(&config, &mut report)?;
    OUTCOME
        .take()
        .with_context(|| format!("未执行缩放测试：{}", report.message))?
}

#[test]
fn trusted_origin_requires_exact_authority() {
    let ok = "https://app.ddea.local";
    assert!(same_origin(
        "https://app.ddea.local/index.html?mode=control",
        ok
    ));
    for uri in [
        "http://app.ddea.local/",
        "https://app.ddea.local.example/",
        "https://app.ddea.local@elsewhere/",
        "https://app.ddea.local:8000/",
        "file:///index.html",
    ] {
        assert!(!same_origin(uri, ok));
    }
}
