//! The plugin shell: the eframe web runner around [`SoundApp`], with the OTools host
//! bridge standing in for the browser's file picker and download.
//!
//! 改编自上游 `apps/soundcraft-web/src/web.rs`（整层拷贝），改动只有四处：
//! 1. `take_path_prompt` 在 OTools 里弹宿主的打开对话框（`crate::otools::pick_open`），
//!    字节进 `Inbox`；不在 OTools 里才退回上游的 `rfd` 浏览器选文件框；
//! 2. `io::set_deliver` 在 OTools 里把保存/导出的字节交给宿主写盘
//!    （`crate::otools::deliver`），否则仍是浏览器下载（`crate::download`）；
//! 3. `logic` 里吞掉社区外链，启动时跟随 OTools 的界面主题；
//! 4. 界面语言跟随宿主（`crate::i18n`，接上游 `localization` 模块）而不是浏览器 navigator。

use crate::otools::Purpose;

use soundcraft_engine::{Engine, io};
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::sampler_window::SampleRead;
use soundcraft_ui_egui::{Services, SoundApp, localization, localized_format};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use wasm_bindgen::JsCast as _;

const CANVAS_ID: &str = "soundcraft_canvas";
const LOADING_ID: &str = "soundcraft_loading";

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    // 保存/导出：在 OTools 里交给宿主的另存对话框与磁盘；否则退回浏览器下载。
    if crate::otools::available() {
        io::set_deliver(crate::otools::deliver);
    } else {
        io::set_deliver(crate::download::download);
    }
    wasm_bindgen_futures::spawn_local(async {
        // 加载/报错文本也过上游 localization：用宿主语言包住这段（对齐上游 web.rs）。
        let _language = crate::i18n::enter_host();
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    if let Some(rs) = &cc.wgpu_render_state {
                        log::info!("soundcraft-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                    }
                    let inbox: Inbox = Rc::default();
                    let samples: SampleInbox = Rc::default();
                    let engine = if query().contains("empty") { Engine::default() } else { soundcraft_engine::demo::demo_engine() };
                    let player = soundcraft_playback::Player::new(Arc::new(engine.session().clone()));
                    // wasm 读不到系统字体（上游 fonts.rs 在 wasm 下恒空）：内嵌 CJK + 阿拉伯 fallback，
                    // 否则中文/日文/阿拉伯文的会话名、轨道名与界面文本画成方框。
                    soundcraft_ui_egui::fonts::set_extra_fallback_fonts(vec![
                        ("otools-cjk".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/otools-cjk-subset.ttf")))),
                        ("otools-arabic".into(), std::sync::Arc::new(egui::FontData::from_static(include_bytes!("../assets/fonts/otools-arabic-subset.ttf")))),
                    ]);
                    soundcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
                    let mut app = SoundApp::new(engine, Some(player), Services::default());
                    // 界面语言：宿主语言写进 app 的语言偏好（上游每帧 enter(self.ui.language)）。
                    crate::i18n::apply_at_start(&mut app);
                    // 第一次打开跟随 OTools 的界面主题（插件 webview 的 documentElement.classList）。
                    if crate::otools::theme() == "light" {
                        app.ui.theme = soundcraft_ui_egui::theme::ThemeMode::Light;
                    }
                    // 打开对话框读到的字节进这个 inbox（宿主不可用时整体静默）。
                    crate::otools::install(inbox.clone(), cc.egui_ctx.clone());
                    Ok(Box::new(WebShell { app, inbox, samples, frames: 0 }))
                }),
            )
            .await;
        // 宿主投递了文件：把 egui 从空闲里叫醒，下一帧 `logic` 取件。
        install_deliver_listener();
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!(
                    "<p>{}</p><p>{}</p>",
                    localized_format!("SoundCraft failed to start: {}", format!("{e:?}")),
                    localization::text("A browser with WebGPU or WebGL2 is required.")
                )),
            }
        }
    });
}

/// 监听宿主投递（`shell/index.html` 读完字节后派发的 `otools-open-files-arrived`）。
///
/// egui 空闲时会自己停下（本仓还按帧号轮询语言，停下后轮询也不再跑），所以必须有
/// 一个事件把它叫醒，投递才能在一秒内变成界面上的文件。
fn install_deliver_listener() {
    let Some(window) = web_sys::window() else { return };
    let closure = wasm_bindgen::closure::Closure::wrap(Box::new(crate::otools::repaint) as Box<dyn FnMut()>);
    let _ = window.add_event_listener_with_callback(
        "otools-open-files-arrived",
        closure.as_ref().unchecked_ref::<js_sys::Function>(),
    );
    closure.forget();
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

/// Files picked or dropped, read asynchronously (browsers can only read files that way) and
/// handled on the next frame. The browser has no paths: files travel as bytes.
type Inbox = Rc<RefCell<Vec<(Purpose, String, Vec<u8>)>>>;

/// Audio dropped on an instrument track or a Sampler window, its bytes read, waiting for the
/// next frame to load into that track's sampler.
type SampleInbox = Rc<RefCell<Vec<(SampleRead, Result<Vec<u8>, String>)>>>;

struct WebShell {
    app: SoundApp,
    inbox: Inbox,
    samples: SampleInbox,
    /// 帧计数，用来把「轮询宿主语言」节流到每秒一次。
    frames: u32,
}

impl WebShell {
    /// File > Open Session… / Import > Audio… / MIDI… would show a text box for a path, which the
    /// browser can't read (#63, #64). Show the browser's file picker instead.
    fn take_path_prompt(&mut self, ctx: &egui::Context) {
        let purpose = match &self.app.dialogs.open {
            Some(Dialog::PathPrompt { cmd, .. }) => Purpose::for_command(cmd),
            _ => None,
        };
        let Some(purpose) = purpose else { return };
        // 「另存为 / 保存副本」必须弹宿主的另存对话框；「保存」（已有路径）沿用上次落盘点覆盖。
        // 这里只置标记、不清对话框：命令照常确认执行，最后经 io::set_deliver 交到宿主。
        if let Some(Dialog::PathPrompt { cmd, .. }) = &self.app.dialogs.open {
            crate::otools::set_force_pick(matches!(cmd.as_str(), "session.save_as" | "session.save_copy"));
        }
        let cmd = match &self.app.dialogs.open {
            Some(Dialog::PathPrompt { cmd, .. }) => cmd.clone(),
            _ => return,
        };
        self.app.dialogs.open = None;
        // 在 OTools 里：弹宿主的打开对话框，字节由 otools 模块读进 Inbox（异步，下一帧处理）。
        if crate::otools::available() {
            crate::otools::pick_open_for_command(&cmd);
            return;
        }
        let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let (label, exts) = purpose.filter();
            let Some(file) = rfd::AsyncFileDialog::new().add_filter(label, exts).pick_file().await else { return };
            let bytes = file.read().await;
            inbox.borrow_mut().push((purpose, file.file_name(), bytes));
            ctx.request_repaint();
        });
    }

    fn take_drops(&mut self, ctx: &egui::Context) {
        // In the browser a dropped file's `path()` is only its name: read its bytes instead.
        // Audio dropped on an instrument track or a Sampler window goes to its sampler instead.
        let dropped = self.app.take_dropped_files();
        for read in self.app.take_sample_reads() {
            let (samples, ctx) = (self.samples.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                let bytes = read.file.bytes_async().await;
                samples.borrow_mut().push((read, bytes));
                ctx.request_repaint();
            });
        }
        for f in dropped {
            let name = f.path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Audio.wav".into());
            let (inbox, ctx) = (self.inbox.clone(), ctx.clone());
            wasm_bindgen_futures::spawn_local(async move {
                match f.bytes_async().await {
                    Ok(bytes) => {
                        inbox.borrow_mut().push((Purpose::of(&name), name, bytes));
                        ctx.request_repaint();
                    }
                    Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                }
            });
        }
    }

    /// Imports one file; true when it was MIDI whose tempo or meter replaced the session's.
    fn handle(&mut self, purpose: Purpose, name: String, bytes: Vec<u8>) -> bool {
        let _language = localization::enter(self.app.ui.language);
        let e = &mut self.app.engine;
        let at = e.session().edit.selection.start.max(0);
        let mut tempo_replaced = false;
        let result = match purpose {
            // Asks first when the open session has changes: the bytes wait for the answer.
            Purpose::Session => {
                soundcraft_ui_egui::dialogs::open_session_bytes(&mut self.app, name, bytes);
                return false;
            }
            // Imports are edits: one undo step each, like the import commands.
            Purpose::Audio => {
                let before = e.session_arc();
                io::import_audio_bytes(e, &name, &bytes, None, None, at).map(|_| {
                    e.push_undo(localization::text("Import Audio"), before);
                    localized_format!("Imported {name}", name = name)
                })
            }
            Purpose::Midi => {
                let before = e.session_arc();
                io::import_midi_bytes(e, &bytes, at, true).map(|_| {
                    tempo_replaced = e.session().tempo != before.tempo;
                    e.push_undo(localization::text("Import MIDI"), before);
                    localized_format!("Imported {name}", name = name)
                })
            }
        };
        self.app.ui.status = result.unwrap_or_else(|err| err.to_string());
        tempo_replaced
    }
}

impl eframe::App for WebShell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 界面语言跟着 OTools 宿主走。egui 空闲不跑帧、trunk 产出的是 ES module，
        // JS → wasm 的回调不可行，所以这里按帧号轮询（每 60 帧约一秒一次）：
        // 启动时一定生效，运行中改宿主语言也能跟上。
        self.frames = self.frames.wrapping_add(1);
        if self.frames % 60 == 1 {
            crate::i18n::poll(&mut self.app);
        }
        self.take_drops(ctx);
        self.take_path_prompt(ctx);
        // 宿主投递的「打开方式」：系统里双击已绑定扩展名的文件 → 推进 inbox，
        // 下面的循环与「文件 ▸ 打开」、拖放走同一条分流逻辑。
        crate::otools::drain_delivered();
        let pending = std::mem::take(&mut *self.inbox.borrow_mut());
        let mut tempo_replaced = false;
        for (purpose, name, bytes) in pending {
            tempo_replaced |= self.handle(purpose, name, bytes);
        }
        if tempo_replaced {
            // #1702: say so when a MIDI file's tempo or meter replaced the session's, as the desktop app does.
            // The notice goes first, so a long file name can't push it off the status bar, and once per batch,
            // so a later file in the same drop can't overwrite it.
            let _language = localization::enter(self.app.ui.language);
            // It is also announced through the status line's live region, for screen readers.
            let notice = format!("{} {}", soundcraft_ui_egui::import::midi_tempo_replaced(), self.app.ui.status);
            self.app.ui.say(notice);
        }
        let samples = std::mem::take(&mut *self.samples.borrow_mut());
        for (read, bytes) in samples {
            self.app.load_sample_bytes(&read, bytes);
        }
        self.app.logic(ctx);
        // 让插件更纯粹：吞掉所有社区/外部链接（Discord、ArtCraft 官网、上游 GitHub），
        // 点击不再跳出插件。文档内普通链接不受影响。
        ctx.output_mut(|o| {
            o.commands.retain(|c| match c {
                egui::OutputCommand::OpenUrl(u) => !crate::otools::is_community_url(&u.url),
                _ => true,
            });
        });
        // A prompt opened during this frame becomes a picker on the next one.
        self.take_path_prompt(ctx);
        self.app.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
        self.app.before_input(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}
