//! Application shell: one native window with dockable tabs.
//!
//! Heavy work (decoding, file dialogs, recovery, search) runs on worker threads.
//! `App::ui` only polls channels and updates UI state.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, TextureHandle, TextureOptions, Ui};
use egui_dock::widgets::tab_viewer::OnCloseResponse;
use egui_dock::{DockArea, DockState, Style, TabViewer};
use image::RgbaImage;

use crate::file_dialog::{self, DialogAction, DialogTask};
use crate::fileanalysis::preview_trailing_short;
use crate::i18n::{Language, Text};
use crate::mcp;
use stegsolve_core::combine::{CombineTransform, NUM_MODES};
use stegsolve_core::extract::{
    generate_extract, generate_preview, BitOrder, Channel, ChannelMask, ExtractDirection,
    ExtractOptions, RgbOrder,
};
use stegsolve_core::fileanalysis::{analyse_bytes_with_name, FileReport, ReportLanguage};
use stegsolve_core::recovery::{self, Candidate, SearchBounds};
use stegsolve_core::stereo::StereoTransform;
use stegsolve_core::transform::Transform;

/// Dock tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Image,
    Extract,
    Stereo,
    Frames,
    Combine,
    Analysis,
    Recovery,
    Mcp,
}

impl Tab {
    fn title(self, lang: Language) -> &'static str {
        let t = lang.text();
        match self {
            Tab::Image => t.tab_image,
            Tab::Extract => t.tab_extract,
            Tab::Stereo => t.tab_stereo,
            Tab::Frames => t.tab_frames,
            Tab::Combine => t.tab_combine,
            Tab::Analysis => t.tab_analysis,
            Tab::Recovery => t.tab_recovery,
            Tab::Mcp => t.tab_mcp,
        }
    }
}

#[derive(Debug, Clone)]
enum McpStatus {
    NotStarted,
    Starting,
    Running,
    Stopped,
    Failed(String),
}

struct McpState {
    handle: Option<mcp::McpHandle>,
    status: McpStatus,
    port_text: String,
    url: String,
    token: String,
    require_token: bool,
    log: mcp::SharedLog,
    requests: Arc<AtomicUsize>,
}

impl Default for McpState {
    fn default() -> Self {
        Self {
            handle: None,
            status: McpStatus::NotStarted,
            port_text: "7878".to_string(),
            url: String::new(),
            token: gen_token(),
            require_token: true,
            log: Arc::new(Mutex::new(Vec::new())),
            requests: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl McpState {
    fn running(&self) -> bool {
        matches!(self.status, McpStatus::Starting | McpStatus::Running)
    }

    fn start(&mut self) {
        let port: u16 = self.port_text.trim().parse().unwrap_or(7878);
        let token = if self.require_token {
            Some(self.token.clone())
        } else {
            None
        };
        self.handle = Some(mcp::spawn_http_server(
            port,
            token,
            self.log.clone(),
            self.requests.clone(),
        ));
        self.status = McpStatus::Starting;
        self.url.clear();
    }

    fn stop(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            handle.stop();
        }
        self.status = McpStatus::Stopped;
        self.url.clear();
    }

    fn poll(&mut self) {
        let Some(handle) = &self.handle else {
            return;
        };
        if let Ok(result) = handle.bind_rx.try_recv() {
            match result {
                Ok(addr) => {
                    self.url = format!("http://{addr}/mcp");
                    self.status = McpStatus::Running;
                }
                Err(e) => {
                    self.status = McpStatus::Failed(e);
                    self.handle = None;
                }
            }
        }
    }

    fn status_text(&self, lang: Language) -> String {
        let t = lang.text();
        match &self.status {
            McpStatus::NotStarted => t.status_not_started.to_string(),
            McpStatus::Starting => t.status_starting.to_string(),
            McpStatus::Running => t.status_running.to_string(),
            McpStatus::Stopped => t.status_stopped.to_string(),
            McpStatus::Failed(e) => format!("{}: {e}", t.status_failed),
        }
    }
}

fn gen_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678);
    let mut r = stegsolve_core::rng::Rng::new(nanos ^ (std::process::id() as u64).rotate_left(17));
    (0..16).map(|_| format!("{:02x}", r.byte())).collect()
}

/// Everything loaded from the file, without UI textures. This type crosses the
/// worker/GUI boundary, so it stays `Send` and free of egui handles.
struct DocumentData {
    display_path: String,
    raw: Arc<[u8]>,
    extract_opt: ExtractOptions,
    frames: Vec<RgbaImage>,
    report: FileReport,
    decode_error: Option<String>,
}

impl DocumentData {
    fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
        let display_path = path.to_string_lossy().to_string();
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_path.clone());

        let report = analyse_bytes_with_name(&raw, &name);
        let (frames, decode_error) = match crate::frames::decode_frames(&raw) {
            Ok(frames) => (frames, None),
            // Preserve forensic access when a strict decoder rejects the image.
            Err(e) if report.recovery.is_some() => {
                (vec![RgbaImage::new(1, 1)], Some(e.to_string()))
            }
            Err(e) => return Err(format!("decode: {e}")),
        };

        let mut channels = ChannelMask::new();
        channels.set(Channel::Red, 0, true);
        channels.set(Channel::Green, 0, true);
        channels.set(Channel::Blue, 0, true);
        let extract_opt = ExtractOptions {
            channels,
            ..Default::default()
        };

        Ok(Self {
            display_path,
            raw: Arc::from(raw.into_boxed_slice()),
            extract_opt,
            frames,
            report,
            decode_error,
        })
    }
}

struct SearchState {
    rx: Receiver<SearchMessage>,
    cancel: Arc<AtomicBool>,
    progress: (usize, usize),
}

enum SearchMessage {
    Progress(usize, usize),
    Done(Vec<Candidate>),
    Failed(String),
}

impl Drop for SearchState {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct RecoveryPreview {
    image: RgbaImage,
    thumbnail: Option<RgbaImage>,
    score: f32,
}

struct RecoveryState {
    manual_width: u32,
    manual_height: u32,
    top_down: bool,
    preview: Option<RecoveryPreview>,
    preview_tex: Option<TextureHandle>,
    preview_error: Option<String>,
    recover_task: Option<Receiver<Result<RecoveryPreview, String>>>,
    search: Option<SearchState>,
    search_inputs: SearchBounds,
    search_results: Vec<Candidate>,
    search_error: Option<String>,
    auto_preview_started: bool,
}

impl RecoveryState {
    fn geometry(&self) -> (u32, u32, bool) {
        (self.manual_width, self.manual_height, self.top_down)
    }

    fn invalidate_preview(&mut self) {
        // Dropping the receiver also discards late results for the old geometry.
        self.recover_task = None;
        self.preview = None;
        self.preview_tex = None;
        self.preview_error = None;
    }

    fn new(data: &DocumentData) -> Self {
        let info = &data.report.recovery;
        let declared_width = info
            .as_ref()
            .map(|i| i.declared_width)
            .or_else(|| data.report.bmp.as_ref().map(|b| b.width.max(1) as u32))
            .unwrap_or(1);
        let declared_height = info
            .as_ref()
            .map(|i| i.declared_height)
            .or_else(|| data.report.bmp.as_ref().map(|b| b.height.unsigned_abs()))
            .unwrap_or(1);
        let width = info
            .as_ref()
            .and_then(|i| i.estimated_width)
            .unwrap_or(declared_width);
        let height = info
            .as_ref()
            .and_then(|i| i.estimated_height)
            .unwrap_or(declared_height);
        let top_down = data
            .report
            .bmp
            .as_ref()
            .map(|b| b.top_down)
            .unwrap_or(false);
        let min_width = (declared_width / 2).max(1);
        let max_width = declared_width.saturating_mul(2).max(min_width).min(8192);
        let max_height = height.max(declared_height).saturating_mul(2).clamp(1, 8192);
        Self {
            manual_width: width.max(1),
            manual_height: height.max(1),
            top_down,
            preview: None,
            preview_tex: None,
            preview_error: None,
            recover_task: None,
            search: None,
            search_inputs: SearchBounds {
                min_width,
                max_width,
                max_height,
                ..Default::default()
            },
            search_results: Vec::new(),
            search_error: None,
            auto_preview_started: false,
        }
    }
}

struct Document {
    data: DocumentData,
    transform: Transform,
    main_tex: Option<TextureHandle>,
    main_key: i32,
    zoom: f32,

    stereo: StereoTransform,
    stereo_tex: Option<TextureHandle>,
    stereo_key: i32,

    extract_preview: String,

    combine: Option<CombineTransform>,
    combine_tex: Option<TextureHandle>,
    combine_key: i32,

    frame_index: usize,
    frame_tex: Option<TextureHandle>,
    frame_key: usize,

    recovery: RecoveryState,
}

impl Document {
    fn new(data: DocumentData) -> Self {
        let recovery = RecoveryState::new(&data);
        let rgba = data
            .frames
            .first()
            .cloned()
            .unwrap_or_else(|| RgbaImage::new(1, 1));
        let transform = Transform::from_rgba(rgba.clone());
        let stereo = StereoTransform::new(rgba);
        Self {
            transform,
            main_tex: None,
            main_key: i32::MIN,
            zoom: 1.0,
            stereo,
            stereo_tex: None,
            stereo_key: i32::MIN,
            extract_preview: String::new(),
            combine: None,
            combine_tex: None,
            combine_key: i32::MIN,
            frame_index: 0,
            frame_tex: None,
            frame_key: usize::MAX,
            recovery,
            data,
        }
    }
}

struct LoadTask {
    path: PathBuf,
    rx: Receiver<Result<DocumentData, String>>,
}

struct SaveTask {
    rx: Receiver<Result<String, String>>,
}

struct SecondImageTask {
    rx: Receiver<Result<RgbaImage, String>>,
}

struct StatusMessage {
    text: String,
    error: bool,
    until: Instant,
}

pub struct StegApp {
    dock: DockState<Tab>,
    doc: Option<Document>,
    language: Language,
    show_about: bool,
    pending_open: Vec<Tab>,
    mcp: McpState,
    dialog: Option<DialogTask>,
    load_task: Option<LoadTask>,
    save_task: Option<SaveTask>,
    second_image_task: Option<SecondImageTask>,
    status: Option<StatusMessage>,
}

impl StegApp {
    pub fn new() -> Self {
        Self {
            dock: DockState::new(vec![Tab::Image]),
            doc: None,
            language: Language::default(),
            show_about: false,
            pending_open: Vec::new(),
            mcp: McpState::default(),
            dialog: None,
            load_task: None,
            save_task: None,
            second_image_task: None,
            status: None,
        }
    }

    fn t(&self) -> &'static Text {
        self.language.text()
    }

    fn set_status(&mut self, text: impl Into<String>, error: bool) {
        self.status = Some(StatusMessage {
            text: text.into(),
            error,
            until: Instant::now() + Duration::from_secs(8),
        });
    }

    fn open_tab(&mut self, tab: Tab) {
        if let Some(loc) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(loc);
        } else {
            self.dock.push_to_focused_leaf(tab);
        }
    }

    fn request_dialog(&mut self, action: DialogAction) {
        if self.dialog.is_none() {
            self.dialog = Some(file_dialog::spawn(action, self.t()));
        }
    }

    fn open_image_dialog(&mut self) {
        self.request_dialog(DialogAction::OpenImage);
    }

    /// Load an image without going through the dialog (CLI argument, drag-and-drop).
    pub fn open_path(&mut self, path: PathBuf) {
        self.start_load(path);
    }

    fn handle_shortcuts(&mut self, ui: &egui::Ui) {
        let open = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O));
        let save = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        if open {
            self.open_image_dialog();
        }
        if save {
            self.request_dialog(DialogAction::SaveMainImage);
        }
    }

    fn start_load(&mut self, path: PathBuf) {
        let (tx, rx) = channel();
        let worker_path = path.clone();
        std::thread::spawn(move || {
            let result = DocumentData::load(&worker_path);
            let _ = tx.send(result);
        });
        self.load_task = Some(LoadTask { path, rx });
    }

    fn poll_load(&mut self) {
        let Some(task) = self.load_task.take() else {
            return;
        };
        match task.rx.try_recv() {
            Ok(Ok(data)) => {
                let display = data.display_path.clone();
                self.second_image_task = None;
                if self
                    .dialog
                    .as_ref()
                    .is_some_and(|task| task.action != DialogAction::OpenImage)
                {
                    self.dialog = None;
                }
                self.doc = Some(Document::new(data));
                // Closing the Image tab clears the document. Reopening a file must
                // bring the tab back, otherwise the load succeeds but is invisible.
                self.open_tab(Tab::Image);
                self.set_status(self.language.loaded(&display), false);
            }
            Ok(Err(e)) => {
                let name = task.path.to_string_lossy().to_string();
                self.set_status(self.language.load_failed(&name, &e), true);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.load_task = Some(task);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.set_status(self.language.load_failed("", "worker disconnected"), true);
            }
        }
    }

    fn poll_save(&mut self) {
        let Some(task) = self.save_task.take() else {
            return;
        };
        match task.rx.try_recv() {
            Ok(Ok(path)) => self.set_status(self.language.saved(&path), false),
            Ok(Err(e)) => self.set_status(self.language.save_failed(&e), true),
            Err(std::sync::mpsc::TryRecvError::Empty) => self.save_task = Some(task),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.set_status(self.language.save_failed("worker disconnected"), true)
            }
        }
    }

    fn poll_second_image(&mut self) {
        let Some(task) = self.second_image_task.take() else {
            return;
        };
        match task.rx.try_recv() {
            Ok(Ok(image)) => {
                if let Some(doc) = &mut self.doc {
                    doc.combine = Some(CombineTransform::new(
                        doc.transform.original_image().clone(),
                        image,
                    ));
                    doc.combine_tex = None;
                    doc.combine_key = i32::MIN;
                }
            }
            Ok(Err(e)) => self.set_status(
                self.language.load_failed(self.language.second_image(), &e),
                true,
            ),
            Err(std::sync::mpsc::TryRecvError::Empty) => self.second_image_task = Some(task),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }

    fn poll_dialog(&mut self) {
        let Some(task) = self.dialog.take() else {
            return;
        };
        match task.rx.try_recv() {
            Ok(Some(path)) => self.handle_dialog_path(task.action, path),
            Ok(None) => {}
            Err(std::sync::mpsc::TryRecvError::Empty) => self.dialog = Some(task),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.set_status(self.t().dialog_failed.to_owned(), true)
            }
        }
    }

    fn start_second_image(&mut self, path: PathBuf) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = image::open(&path)
                .map(|i| i.to_rgba8())
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
        self.second_image_task = Some(SecondImageTask { rx });
    }

    fn handle_dialog_path(&mut self, action: DialogAction, path: PathBuf) {
        match action {
            DialogAction::OpenImage => self.start_load(path),
            DialogAction::OpenSecondImage => self.start_second_image(path),
            DialogAction::SaveMainImage => {
                if let Some(doc) = &self.doc {
                    self.spawn_save_image(doc.transform.get_image().clone(), with_ext(path, "png"));
                }
            }
            DialogAction::SaveStereo => {
                if let Some(doc) = &self.doc {
                    self.spawn_save_image(doc.stereo.get_image().clone(), with_ext(path, "png"));
                }
            }
            DialogAction::SaveFrame(index) => {
                if let Some(doc) = &self.doc {
                    if let Some(frame) = doc.data.frames.get(index) {
                        self.spawn_save_image(frame.clone(), with_ext(path, "png"));
                    }
                }
            }
            DialogAction::SaveCombined => {
                if let Some(doc) = &self.doc {
                    if let Some(combined) = &doc.combine {
                        self.spawn_save_image(combined.get_image().clone(), with_ext(path, "png"));
                    }
                }
            }
            DialogAction::SaveAnalysis => {
                if let Some(doc) = &self.doc {
                    let bytes = doc
                        .data
                        .report
                        .text_for(report_language(self.language))
                        .into_bytes();
                    self.spawn_save_bytes(bytes, with_ext(path, "txt"));
                }
            }
            DialogAction::SaveExtractBinary => {
                if let Some(doc) = &self.doc {
                    let data =
                        generate_extract(doc.transform.original_image(), &doc.data.extract_opt);
                    self.spawn_save_bytes(data, with_ext(path, "bin"));
                }
            }
            DialogAction::SaveExtractText => {
                if let Some(doc) = &mut self.doc {
                    if doc.extract_preview.is_empty() {
                        let data =
                            generate_extract(doc.transform.original_image(), &doc.data.extract_opt);
                        doc.extract_preview =
                            generate_preview(&data, doc.data.extract_opt.include_hex);
                    }
                    let bytes = doc.extract_preview.clone().into_bytes();
                    self.spawn_save_bytes(bytes, with_ext(path, "txt"));
                }
            }
            DialogAction::SaveTrailingData => {
                if let Some(doc) = &self.doc {
                    if doc.data.report.trailing.is_some() {
                        let bytes = doc.data.report.trailing_bytes(&doc.data.raw).to_vec();
                        self.spawn_save_bytes(bytes, with_ext(path, "bin"));
                    }
                }
            }
            DialogAction::SaveRecovered => {
                if let Some(doc) = &self.doc {
                    if let Some(preview) = &doc.recovery.preview {
                        self.spawn_save_image(preview.image.clone(), with_ext(path, "png"));
                    }
                }
            }
        }
    }

    fn spawn_save_image(&mut self, image: RgbaImage, path: PathBuf) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = image
                .save(&path)
                .map(|_| path.to_string_lossy().to_string())
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
        self.save_task = Some(SaveTask { rx });
    }

    fn spawn_save_bytes(&mut self, bytes: Vec<u8>, path: PathBuf) {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = std::fs::write(&path, bytes)
                .map(|_| path.to_string_lossy().to_string())
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
        self.save_task = Some(SaveTask { rx });
    }
}

fn with_ext(mut path: PathBuf, ext: &str) -> PathBuf {
    if path.extension().is_none() {
        path.set_extension(ext);
    }
    path
}

impl eframe::App for StegApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_load();
        self.poll_save();
        self.poll_second_image();
        self.poll_dialog();
        self.mcp.poll();

        if let Some(status) = &self.status {
            if Instant::now() >= status.until {
                self.status = None;
            }
        }
        let lang = self.language;
        let t = lang.text();

        self.handle_shortcuts(ui);

        egui::Panel::top("menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button(t.file_menu, |ui| {
                    if ui.button(t.open).clicked() {
                        self.open_image_dialog();
                        ui.close();
                    }
                    if ui.button(t.save_as).clicked() {
                        self.request_dialog(DialogAction::SaveMainImage);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button(t.exit).clicked() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button(t.analysis_menu, |ui| {
                    for (label, tab) in [
                        (t.tab_analysis, Tab::Analysis),
                        (t.tab_extract, Tab::Extract),
                        (t.tab_stereo, Tab::Stereo),
                        (t.tab_frames, Tab::Frames),
                        (t.tab_combine, Tab::Combine),
                        (t.tab_recovery, Tab::Recovery),
                    ] {
                        if ui.button(label).clicked() {
                            self.pending_open.push(tab);
                            ui.close();
                        }
                    }
                });
                ui.menu_button(t.tools_menu, |ui| {
                    if ui.button(t.mcp_service_menu).clicked() {
                        self.pending_open.push(Tab::Mcp);
                        ui.close();
                    }
                });
                ui.separator();
                // Reserve the controls first so even an absolute path cannot cover them.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(t.about).clicked() {
                        self.show_about = true;
                    }
                    ui.separator();
                    ui.selectable_value(&mut self.language, Language::English, "English");
                    ui.selectable_value(&mut self.language, Language::Chinese, "中文");
                    ui.separator();
                    let message = if let Some(task) = &self.load_task {
                        ui.spinner();
                        RichText::new(lang.loading(&task.path.to_string_lossy())).weak()
                    } else if let Some(status) = &self.status {
                        ui.ctx().request_repaint_after(
                            status.until.saturating_duration_since(Instant::now()),
                        );
                        let color = if status.error {
                            Color32::from_rgb(0xD9, 0x53, 0x4F)
                        } else {
                            Color32::from_rgb(0x4C, 0xAF, 0x50)
                        };
                        RichText::new(&status.text).color(color)
                    } else if let Some(doc) = &self.doc {
                        RichText::new(&doc.data.display_path).weak()
                    } else {
                        RichText::new(t.no_image_menu).weak()
                    };
                    ui.add(egui::Label::new(message).truncate());
                });
            });
        });

        let pending = std::mem::take(&mut self.pending_open);
        for tab in pending {
            self.open_tab(tab);
        }

        if self.show_about {
            let mut open = self.show_about;
            egui::Window::new(t.about)
                .collapsible(false)
                .resizable(false)
                .open(&mut open)
                .show(ui.ctx(), |ui| {
                    ui.label(RichText::new("StegSolve-rs").strong());
                    ui.label(t.about_version);
                    ui.label(t.about_desc);
                    ui.label(t.about_author);
                });
            self.show_about = open;
        }

        let mut viewer = Viewer {
            over_combine: false,
            doc: &mut self.doc,
            mcp: &mut self.mcp,
            dialog: &mut self.dialog,
            language: self.language,
        };
        DockArea::new(&mut self.dock)
            .style(Style::from_egui(ui.style().as_ref()))
            .show_inside(ui, &mut viewer);

        if let Some(path) =
            ui.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()))
        {
            if viewer.over_combine {
                self.start_second_image(path);
            } else {
                self.start_load(path);
            }
        }

        if self.load_task.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        if self.dialog.is_some() || self.save_task.is_some() || self.second_image_task.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

struct Viewer<'a> {
    over_combine: bool,
    doc: &'a mut Option<Document>,
    mcp: &'a mut McpState,
    dialog: &'a mut Option<DialogTask>,
    language: Language,
}

impl TabViewer for Viewer<'_> {
    type Tab = Tab;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::unique(*tab)
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title(self.language).into()
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        true
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> OnCloseResponse {
        if *tab == Tab::Image {
            // Closing the image tab means closing the file. Keeping the old
            // document would leave the status bar and analysis tabs stale.
            *self.doc = None;
        }
        OnCloseResponse::Close
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        if *tab == Tab::Mcp {
            mcp_tab(ui, self.mcp, self.language);
            return;
        }
        match self.doc {
            None => {
                let t = self.language.text();
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new(format!("{}\n{}", t.no_image_title, t.no_image_hint)).weak(),
                    );
                });
            }
            Some(doc) => match tab {
                Tab::Image => image_tab(ui, doc, self.language, self.dialog),
                Tab::Extract => extract_tab(ui, doc, self.language, self.dialog),
                Tab::Stereo => stereo_tab(ui, doc, self.language, self.dialog),
                Tab::Frames => frames_tab(ui, doc, self.language, self.dialog),
                Tab::Combine => {
                    self.over_combine = ui.rect_contains_pointer(ui.max_rect());
                    combine_tab(ui, doc, self.language, self.dialog);
                }
                Tab::Analysis => analysis_tab(ui, doc, self.language, self.dialog),
                Tab::Recovery => recovery_tab(ui, doc, self.language, self.dialog),
                Tab::Mcp => {}
            },
        }
    }
}

// ───────────────────────── MCP panel ─────────────────────────

fn mcp_tab(ui: &mut Ui, mcp: &mut McpState, lang: Language) {
    let t = lang.text();
    ui.heading(t.mcp_heading);
    ui.label(t.mcp_desc);
    ui.separator();

    ui.horizontal(|ui| {
        ui.label(t.port);
        ui.add_enabled(
            !mcp.running(),
            egui::TextEdit::singleline(&mut mcp.port_text).desired_width(70.0),
        );
        ui.add_enabled_ui(!mcp.running(), |ui| {
            ui.checkbox(&mut mcp.require_token, t.require_token);
        });
        if mcp.running() {
            if ui.button(t.stop).clicked() {
                mcp.stop();
            }
        } else if ui.button(t.start).clicked() {
            mcp.start();
        }
    });

    ui.separator();
    ui.horizontal(|ui| {
        let color = if mcp.running() {
            Color32::from_rgb(0x35, 0xC0, 0x59)
        } else {
            Color32::GRAY
        };
        ui.colored_label(color, "●");
        ui.label(format!("{} {}", t.status, mcp.status_text(lang)));
        ui.label(format!(
            "{} {}",
            t.requests,
            mcp.requests.load(Ordering::Relaxed)
        ));
    });

    if !mcp.url.is_empty() {
        ui.horizontal(|ui| {
            ui.label(t.url);
            ui.monospace(&mcp.url);
            if ui.button(t.copy).clicked() {
                ui.ctx().copy_text(mcp.url.clone());
            }
        });
        if mcp.require_token {
            ui.horizontal(|ui| {
                ui.label(t.token);
                ui.monospace(&mcp.token);
                if ui.button(t.copy).clicked() {
                    ui.ctx().copy_text(mcp.token.clone());
                }
            });
            ui.label(RichText::new(t.auth_hint).weak());
        }
        ui.label(RichText::new(t.connect_hint).weak());
    }

    ui.separator();
    ui.label(t.request_log);
    egui::ScrollArea::vertical()
        .max_height(260.0)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            if let Ok(log) = mcp.log.lock() {
                if log.is_empty() {
                    ui.label(RichText::new(t.no_calls).weak());
                } else {
                    for line in log.iter() {
                        ui.monospace(line);
                    }
                }
            }
        });

    if mcp.running() {
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
}

// ───────────────────────── Helpers ─────────────────────────

fn color_image(img: &RgbaImage) -> egui::ColorImage {
    let size = [img.width() as usize, img.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw())
}

fn make_texture(ui: &Ui, name: &str, img: &RgbaImage) -> TextureHandle {
    ui.ctx()
        .load_texture(name, color_image(img), TextureOptions::NEAREST)
}

fn show_image(ui: &mut Ui, tex: &TextureHandle, zoom: f32) {
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let size = tex.resolution_vec2() * zoom;
            ui.image(egui::load::SizedTexture::new(tex.id(), size));
        });
}

/// Show an image scaled to the available width and a bounded height. Used for
/// previews where a second scroll area would fight the tab's own scrolling.
fn show_image_fit(ui: &mut Ui, tex: &TextureHandle, max_height: f32) {
    let original = tex.resolution_vec2();
    if original.x <= 0.0 || original.y <= 0.0 {
        return;
    }
    let available = ui.available_size();
    let max = egui::vec2(available.x.max(1.0), available.y.max(1.0).min(max_height));
    // Never upscale: recovered pixels are already approximate, so keep them at
    // their native size when they are smaller than the preview area.
    let scale = (max.x / original.x).min(max.y / original.y).min(1.0);
    let size = original * scale;
    ui.vertical_centered(|ui| {
        ui.add(egui::Image::new(egui::load::SizedTexture::new(
            tex.id(),
            size,
        )));
    });
}

fn nav_buttons(ui: &mut Ui) -> (bool, bool) {
    let mut back = false;
    let mut forward = false;
    if ui.button(RichText::new("◀").monospace()).clicked() {
        back = true;
    }
    if ui.button(RichText::new("▶").monospace()).clicked() {
        forward = true;
    }
    let (left, right) = ui.input(|i| {
        (
            i.key_pressed(egui::Key::ArrowLeft),
            i.key_pressed(egui::Key::ArrowRight),
        )
    });
    (back || left, forward || right)
}

// ───────────────────────── Tabs ─────────────────────────

fn image_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    let mut fit_requested = false;
    ui.horizontal_wrapped(|ui| {
        if ui.button(t.open).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(DialogAction::OpenImage, t));
        }
        if ui.button(t.save_as).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(DialogAction::SaveMainImage, t));
        }
        ui.separator();

        let (back, forward) = nav_buttons(ui);
        if back {
            doc.transform.back();
        }
        if forward {
            doc.transform.forward();
        }
        let transform_text = match lang {
            Language::Chinese => doc.transform.get_text_zh(),
            Language::English => doc.transform.get_text_en(),
        };
        ui.label(RichText::new(format!("{}: {}", t.channel, transform_text)).strong());

        ui.separator();
        ui.label(t.zoom);
        ui.add(egui::Slider::new(&mut doc.zoom, 0.1..=8.0).step_by(0.05));
        if ui.button(t.actual_size).clicked() {
            doc.zoom = 1.0;
        }
        if ui.button(t.fit_window).clicked() {
            fit_requested = true;
        }
        let scroll = ui.input(|i| {
            if i.modifiers.command || i.modifiers.ctrl {
                i.smooth_scroll_delta.y
            } else {
                0.0
            }
        });
        if scroll != 0.0 {
            doc.zoom = (doc.zoom * (1.0 + scroll * 0.001)).clamp(0.1, 8.0);
        }
    });
    if fit_requested {
        let img = doc.transform.get_image();
        let available = ui.available_size();
        if img.width() > 0 && img.height() > 0 {
            doc.zoom = (available.x / img.width() as f32)
                .min(available.y / img.height() as f32)
                .clamp(0.1, 8.0);
        }
    }
    ui.separator();

    if let Some(error) = &doc.data.decode_error {
        ui.colored_label(
            Color32::from_rgb(0xD9, 0x53, 0x4F),
            format!("{}: {error}", t.image_decode_error),
        );
    }

    if doc.main_tex.is_none() || doc.main_key != doc.transform.trans_num() {
        doc.main_tex = Some(make_texture(ui, "main_view", doc.transform.get_image()));
        doc.main_key = doc.transform.trans_num();
    }
    if let Some(tex) = &doc.main_tex {
        show_image(ui, tex, doc.zoom);
    }
}

fn stereo_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    ui.horizontal_wrapped(|ui| {
        let (back, forward) = nav_buttons(ui);
        // Arrow keys follow the visual direction: left moves the pattern left,
        // which means increasing the offset in the XOR comparison.
        if back {
            doc.stereo.forward();
        }
        if forward {
            doc.stereo.back();
        }
        ui.label(RichText::new(lang.stereo_offset(doc.stereo.trans_num())).strong());
        ui.separator();
        if ui.button(t.save).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(DialogAction::SaveStereo, t));
        }
        ui.label(RichText::new(t.stereo_hint).weak());
        if doc.stereo.trans_num() == 0 {
            ui.label(RichText::new(t.stereo_zero_hint).weak());
        }
    });
    ui.separator();

    if doc.stereo_tex.is_none() || doc.stereo_key != doc.stereo.trans_num() {
        doc.stereo_tex = Some(make_texture(ui, "stereo_view", doc.stereo.get_image()));
        doc.stereo_key = doc.stereo.trans_num();
    }
    if let Some(tex) = &doc.stereo_tex {
        show_image(ui, tex, 1.0);
    }
}

fn frames_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    let count = doc.data.frames.len();
    ui.horizontal_wrapped(|ui| {
        let (back, forward) = nav_buttons(ui);
        if count > 0 {
            if back {
                doc.frame_index = (doc.frame_index + count - 1) % count;
            }
            if forward {
                doc.frame_index = (doc.frame_index + 1) % count;
            }
        }
        ui.label(RichText::new(lang.frame_counter(doc.frame_index, count)).strong());
        ui.separator();
        if ui.button(t.save_current_frame).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(
                DialogAction::SaveFrame(doc.frame_index),
                t,
            ));
        }
    });
    ui.separator();

    if doc.frame_tex.is_none() || doc.frame_key != doc.frame_index {
        if let Some(frame) = doc.data.frames.get(doc.frame_index) {
            doc.frame_tex = Some(make_texture(ui, "frame_view", frame));
            doc.frame_key = doc.frame_index;
        }
    }
    if let Some(tex) = &doc.frame_tex {
        show_image(ui, tex, 1.0);
    }
}

fn combine_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    ui.horizontal_wrapped(|ui| {
        if ui.button(t.open_second).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(DialogAction::OpenSecondImage, t));
        }
        if let Some(combined) = &mut doc.combine {
            let (back, forward) = nav_buttons(ui);
            if back {
                combined.back();
            }
            if forward {
                combined.forward();
            }
            ui.label(RichText::new(lang.combine_mode_name(combined.mode())).strong());
            ui.separator();
            if ui.button(t.save).clicked() && dialog.is_none() {
                *dialog = Some(file_dialog::spawn(DialogAction::SaveCombined, t));
            }
        } else {
            ui.label(RichText::new(t.choose_second).weak());
        }
    });
    ui.separator();

    if let Some(combined) = &doc.combine {
        if doc.combine_tex.is_none() || doc.combine_key != combined.mode().index() {
            doc.combine_tex = Some(make_texture(ui, "combine_view", combined.get_image()));
            doc.combine_key = combined.mode().index();
        }
        if let Some(tex) = &doc.combine_tex {
            show_image(ui, tex, 1.0);
        }
        ui.label(
            RichText::new(lang.combine_mode(combined.mode().index() as usize, NUM_MODES as usize))
                .weak(),
        );
    }
}

fn report_language(lang: Language) -> ReportLanguage {
    match lang {
        Language::Chinese => ReportLanguage::Chinese,
        Language::English => ReportLanguage::English,
    }
}

fn analysis_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    let report_lang = report_language(lang);
    ui.horizontal(|ui| {
        if ui.button(t.copy_clipboard).clicked() {
            ui.ctx().copy_text(doc.data.report.text_for(report_lang));
        }
        if ui.button(t.export_report).clicked() && dialog.is_none() {
            *dialog = Some(file_dialog::spawn(DialogAction::SaveAnalysis, t));
        }
    });
    ui.separator();

    if let Some(info) = &doc.data.report.recovery {
        if info.suspicious {
            ui.colored_label(
                Color32::from_rgb(0xE0, 0xA0, 0x30),
                lang.geometry_mismatch(
                    info.declared_width,
                    info.declared_height,
                    info.estimated_width,
                    info.estimated_height,
                ),
            );
        }
    }

    if let Some(trailing) = doc.data.report.trailing {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t.extra_data).strong());
            ui.label(lang.extra_summary(trailing.offset, trailing.len));
            if ui.button(t.export_extra).clicked() && dialog.is_none() {
                *dialog = Some(file_dialog::spawn(DialogAction::SaveTrailingData, t));
            }
        });
        let preview = preview_trailing_short(&doc.data.raw, trailing, 32);
        if !preview.is_empty() {
            ui.label(RichText::new(preview).monospace().weak());
        }
        ui.separator();
    } else {
        ui.label(RichText::new(t.extra_none).weak());
        ui.separator();
    }

    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for line in doc.data.report.lines_for(report_lang) {
                ui.label(RichText::new(line).monospace());
            }
        });
}

fn extract_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    let t = lang.text();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading(t.bitplane_selection);
        egui::Grid::new("bitplane_grid")
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                ui.label(RichText::new(t.select_all).weak());
                for n in (0..8).rev() {
                    ui.label(RichText::new(n.to_string()).monospace());
                }
                ui.end_row();

                for (name, channel) in [
                    (t.channel_red, Channel::Red),
                    (t.channel_green, Channel::Green),
                    (t.channel_blue, Channel::Blue),
                    (t.channel_alpha, Channel::Alpha),
                ] {
                    channel_row(ui, &mut doc.data.extract_opt.channels, name, channel, lang);
                    ui.end_row();
                }
            });

        ui.separator();
        ui.heading(t.extract_options);
        egui::Grid::new("opt_grid")
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(t.direction);
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut doc.data.extract_opt.direction,
                        ExtractDirection::Row,
                        t.by_row,
                    );
                    ui.radio_value(
                        &mut doc.data.extract_opt.direction,
                        ExtractDirection::Column,
                        t.by_column,
                    );
                });
                ui.end_row();

                ui.label(t.bit_order);
                ui.horizontal(|ui| {
                    ui.radio_value(
                        &mut doc.data.extract_opt.bit_order,
                        BitOrder::MsbFirst,
                        t.msb_first,
                    );
                    ui.radio_value(
                        &mut doc.data.extract_opt.bit_order,
                        BitOrder::LsbFirst,
                        t.lsb_first,
                    );
                });
                ui.end_row();

                ui.label(t.channel_order);
                egui::ComboBox::from_id_salt("extract_rgb_order")
                    .selected_text(rgb_order_label(doc.data.extract_opt.rgb_order))
                    .show_ui(ui, |ui| {
                        for value in [
                            RgbOrder::Rgb,
                            RgbOrder::Rbg,
                            RgbOrder::Grb,
                            RgbOrder::Gbr,
                            RgbOrder::Brg,
                            RgbOrder::Bgr,
                        ] {
                            ui.selectable_value(
                                &mut doc.data.extract_opt.rgb_order,
                                value,
                                rgb_order_label(value),
                            );
                        }
                    });
                ui.end_row();
            });

        ui.add_space(2.0);
        ui.checkbox(&mut doc.data.extract_opt.include_hex, t.preview_hex);

        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(t.preview).clicked() {
                regenerate_preview(doc);
            }
            if ui.button(t.save_binary).clicked() && dialog.is_none() {
                *dialog = Some(file_dialog::spawn(DialogAction::SaveExtractBinary, t));
            }
            if ui.button(t.save_text).clicked() && dialog.is_none() {
                *dialog = Some(file_dialog::spawn(DialogAction::SaveExtractText, t));
            }
        });

        ui.separator();
        ui.label(RichText::new(t.preview).strong());
        egui::ScrollArea::vertical()
            .id_salt("extract_preview")
            .max_height(260.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut doc.extract_preview.as_str())
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(12),
                );
            });
    });
}

fn channel_row(ui: &mut Ui, mask: &mut ChannelMask, name: &str, channel: Channel, lang: Language) {
    ui.label(RichText::new(name).strong());
    let all = (0..8).all(|n| mask.get(channel, n));
    let mut all_state = all;
    if ui
        .checkbox(&mut all_state, "")
        .on_hover_text(lang.select_all_hint(name))
        .changed()
    {
        mask.set_all(channel, all_state);
    }
    for n in (0..8u8).rev() {
        let mut bit = mask.get(channel, n);
        if ui
            .checkbox(&mut bit, "")
            .on_hover_text(lang.bit_hint(name, n))
            .changed()
        {
            mask.set(channel, n, bit);
        }
    }
}

fn rgb_order_label(order: RgbOrder) -> &'static str {
    match order {
        RgbOrder::Rgb => "RGB",
        RgbOrder::Rbg => "RBG",
        RgbOrder::Grb => "GRB",
        RgbOrder::Gbr => "GBR",
        RgbOrder::Brg => "BRG",
        RgbOrder::Bgr => "BGR",
    }
}

fn regenerate_preview(doc: &mut Document) {
    let data = generate_extract(doc.transform.original_image(), &doc.data.extract_opt);
    doc.extract_preview = generate_preview(&data, doc.data.extract_opt.include_hex);
}

// ───────────────────────── Recovery tab ─────────────────────────

fn poll_recovery(doc: &mut Document) {
    if let Some(rx) = doc.recovery.recover_task.take() {
        match rx.try_recv() {
            Ok(Ok(preview)) => {
                doc.recovery.preview = Some(preview);
                doc.recovery.preview_tex = None;
                doc.recovery.preview_error = None;
            }
            Ok(Err(e)) => doc.recovery.preview_error = Some(e),
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                doc.recovery.recover_task = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                doc.recovery.preview_error = Some("recovery worker disconnected".to_string());
            }
        }
    }

    if let Some(mut search) = doc.recovery.search.take() {
        let mut finished = false;
        loop {
            match search.rx.try_recv() {
                Ok(SearchMessage::Progress(done, total)) => {
                    search.progress = (done, total);
                }
                Ok(SearchMessage::Done(results)) => {
                    doc.recovery.search_results = results;
                    doc.recovery.search_error = None;
                    finished = true;
                    break;
                }
                Ok(SearchMessage::Failed(e)) => {
                    doc.recovery.search_error = Some(e);
                    finished = true;
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    doc.recovery.search_error = Some("search worker disconnected".to_string());
                    finished = true;
                    break;
                }
            }
        }
        if !finished {
            doc.recovery.search = Some(search);
        }
    }
}

fn dimension_edit(ui: &mut Ui, value: &mut u32) {
    if ui.small_button("−").clicked() {
        *value = value.saturating_sub(1).max(1);
    }
    ui.add_sized(
        [110.0, 20.0],
        egui::DragValue::new(value).speed(1.0).range(1..=100_000),
    );
    if ui.small_button("+").clicked() {
        *value = value.saturating_add(1);
    }
}

// Sample directly into the display buffer. A two-pass resize can allocate a
// large intermediate for very tall images, even for a tiny final texture.
fn preview_thumbnail(image: &RgbaImage, max_side: usize) -> Option<RgbaImage> {
    let (w, h) = image.dimensions();
    let max_w = max_side.clamp(1, 1600) as u32;
    let max_h = max_side.clamp(1, 720) as u32;
    if w <= max_w && h <= max_h {
        return None;
    }
    let scale = (f64::from(max_w) / f64::from(w)).min(f64::from(max_h) / f64::from(h));
    let width = ((f64::from(w) * scale).round() as u32).clamp(1, max_w);
    let height = ((f64::from(h) * scale).round() as u32).clamp(1, max_h);
    let source = |i: u32, input: u32, output: u32| {
        ((2 * u64::from(i) + 1) * u64::from(input) / (2 * u64::from(output))) as u32
    };
    Some(RgbaImage::from_fn(width, height, |x, y| {
        *image.get_pixel(source(x, w, width), source(y, h, height))
    }))
}

fn start_recovery_preview(doc: &mut Document, ctx: &egui::Context) {
    doc.recovery.invalidate_preview();
    if !doc
        .data
        .report
        .recovery
        .as_ref()
        .is_some_and(|info| info.supported)
    {
        return;
    }
    let max_side = ctx.input(|i| i.max_texture_side);
    let ctx = ctx.clone();
    let raw = doc.data.raw.clone();
    let width = doc.recovery.manual_width;
    let height = doc.recovery.manual_height;
    let top_down = doc.recovery.top_down;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let result = recovery::recover(&raw, width, height, top_down).map(|(image, score)| {
            RecoveryPreview {
                thumbnail: preview_thumbnail(&image, max_side),
                image,
                score,
            }
        });
        let _ = tx.send(result);
        ctx.request_repaint();
    });
    doc.recovery.recover_task = Some(rx);
    doc.recovery.preview_error = None;
}

fn start_search(doc: &mut Document) {
    if !doc
        .data
        .report
        .recovery
        .as_ref()
        .is_some_and(|info| info.supported && info.can_search)
    {
        return;
    }
    let raw = doc.data.raw.clone();
    let bounds = doc.recovery.search_inputs.clone();
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    std::thread::spawn(move || {
        let result = recovery::search_png(&raw, &bounds, &worker_cancel, |done, total| {
            let _ = tx.send(SearchMessage::Progress(done, total));
        });
        match result {
            Ok(results) => {
                let _ = tx.send(SearchMessage::Done(results));
            }
            Err(e) => {
                let _ = tx.send(SearchMessage::Failed(e));
            }
        }
    });
    doc.recovery.search = Some(SearchState {
        rx,
        cancel,
        progress: (0, 0),
    });
    doc.recovery.search_results.clear();
    doc.recovery.search_error = None;
}

fn recovery_tab(ui: &mut Ui, doc: &mut Document, lang: Language, dialog: &mut Option<DialogTask>) {
    poll_recovery(doc);
    let t = lang.text();
    ui.heading(t.recovery_heading);
    ui.label(t.recovery_desc);
    if let Some(error) = &doc.data.decode_error {
        ui.colored_label(
            Color32::from_rgb(0xD9, 0x53, 0x4F),
            format!("{}: {error}", t.image_decode_error),
        );
    }
    ui.separator();

    let Some(info) = doc.data.report.recovery.clone() else {
        ui.label(RichText::new(t.recovery_unsupported).weak());
        return;
    };

    let bmp = info.format == recovery::RecoveryFormat::Bmp;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(info.format.name()).strong());
        ui.label(lang.declared_dims(info.declared_width, info.declared_height));
        if let (Some(w), Some(h)) = (info.estimated_width, info.estimated_height) {
            ui.label(lang.estimated_dims(w, h));
        }
    });
    if !info.supported {
        ui.label(RichText::new(t.recovery_unsupported).weak());
        return;
    } else if info.suspicious {
        ui.label(RichText::new(t.recovery_suspected).strong());
    } else if let Some(tail) = doc.data.report.bmp.as_ref().and_then(|bmp| bmp.trailing) {
        ui.label(lang.bmp_trailer(tail.len));
    } else {
        ui.label(RichText::new(t.recovery_no_extra).weak());
    }
    ui.separator();

    if info.suspicious && !doc.recovery.auto_preview_started {
        doc.recovery.auto_preview_started = true;
        start_recovery_preview(doc, ui.ctx());
    }

    let geometry = doc.recovery.geometry();
    ui.heading(t.manual_recovery);
    egui::Grid::new("recovery_manual")
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label(t.width);
            ui.horizontal(|ui| {
                dimension_edit(ui, &mut doc.recovery.manual_width);
            });
            ui.end_row();
            ui.label(t.height);
            ui.horizontal(|ui| {
                dimension_edit(ui, &mut doc.recovery.manual_height);
            });
            ui.end_row();
            if bmp {
                ui.label(t.row_orientation);
                ui.horizontal(|ui| {
                    ui.radio_value(&mut doc.recovery.top_down, false, t.bottom_up);
                    ui.radio_value(&mut doc.recovery.top_down, true, t.top_down);
                });
                ui.end_row();
            }
        });
    if geometry != doc.recovery.geometry() {
        doc.recovery.invalidate_preview();
    }
    ui.label(RichText::new(t.recovery_width_hint).weak());
    if bmp && doc.recovery.manual_width != info.declared_width {
        ui.colored_label(
            Color32::from_rgb(0xE0, 0xA0, 0x30),
            lang.recovery_bmp_width_changed(info.declared_width),
        );
    }
    ui.horizontal(|ui| {
        if ui.button(t.preview_recovered).clicked() {
            start_recovery_preview(doc, ui.ctx());
        }
        if ui.button(t.use_detected).clicked() {
            doc.recovery.manual_width = info.estimated_width.unwrap_or(info.declared_width).max(1);
            doc.recovery.manual_height =
                info.estimated_height.unwrap_or(info.declared_height).max(1);
            start_recovery_preview(doc, ui.ctx());
        }
        if ui
            .add_enabled(
                doc.recovery.preview.is_some() && dialog.is_none(),
                egui::Button::new(t.save_recovered),
            )
            .clicked()
        {
            *dialog = Some(file_dialog::spawn(DialogAction::SaveRecovered, t));
        }
        if doc.recovery.recover_task.is_some() {
            ui.spinner();
            ui.label(RichText::new(t.loading).weak());
        }
    });
    if let Some(error) = &doc.recovery.preview_error {
        ui.colored_label(Color32::from_rgb(0xD9, 0x53, 0x4F), error);
    }

    if let Some(preview) = &doc.recovery.preview {
        let (width, height) = preview.image.dimensions();
        let label = if bmp {
            format!("{width}x{height}")
        } else {
            format!("{width}x{height} · {:.0}%", preview.score)
        };
        ui.label(RichText::new(label).weak());
        if !bmp && preview.score < 95.0 {
            ui.colored_label(
                Color32::from_rgb(0xE0, 0xA0, 0x30),
                lang.recovery_low_score(preview.score),
            );
        }
        if doc.recovery.preview_tex.is_none() {
            doc.recovery.preview_tex = Some(make_texture(
                ui,
                "recovery_preview",
                preview.thumbnail.as_ref().unwrap_or(&preview.image),
            ));
        }
        if let Some(tex) = &doc.recovery.preview_tex {
            show_image_fit(ui, tex, 360.0);
        }
    }

    ui.separator();
    if !info.can_search {
        return;
    }
    ui.heading(t.brute_force);
    egui::Grid::new("search_bounds")
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label(t.min_width);
            ui.add_sized(
                [80.0, 20.0],
                egui::DragValue::new(&mut doc.recovery.search_inputs.min_width).range(1..=100_000),
            );
            ui.label(t.max_width);
            ui.add_sized(
                [80.0, 20.0],
                egui::DragValue::new(&mut doc.recovery.search_inputs.max_width).range(1..=100_000),
            );
            ui.end_row();
            ui.label(t.min_height);
            ui.add_sized(
                [80.0, 20.0],
                egui::DragValue::new(&mut doc.recovery.search_inputs.min_height).range(1..=100_000),
            );
            ui.label(t.max_height);
            ui.add_sized(
                [80.0, 20.0],
                egui::DragValue::new(&mut doc.recovery.search_inputs.max_height).range(1..=100_000),
            );
            ui.end_row();
            ui.label(t.max_pixels);
            ui.add_sized(
                [120.0, 20.0],
                egui::DragValue::new(&mut doc.recovery.search_inputs.max_pixels)
                    .range(1_000..=256_000_000u64),
            );
            ui.end_row();
        });

    let searching = doc.recovery.search.is_some();
    let mut cancel_search = false;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(!searching, egui::Button::new(t.start_search))
            .clicked()
        {
            start_search(doc);
        }
        if searching && ui.button(t.cancel_search).clicked() {
            cancel_search = true;
        }
        if let Some(search) = &doc.recovery.search {
            ui.spinner();
            ui.label(
                RichText::new(lang.search_progress(search.progress.0, search.progress.1)).weak(),
            );
        }
    });
    if cancel_search {
        if let Some(search) = &doc.recovery.search {
            search.cancel.store(true, Ordering::Relaxed);
        }
    }
    if let Some(error) = &doc.recovery.search_error {
        ui.colored_label(Color32::from_rgb(0xD9, 0x53, 0x4F), error);
    }

    if !doc.recovery.search_results.is_empty() {
        ui.label(lang.search_results(doc.recovery.search_results.len()));
        let mut apply: Option<usize> = None;
        for (index, candidate) in doc.recovery.search_results.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(lang.candidate_label(
                    candidate.width,
                    candidate.height,
                    candidate.valid_filter_percent,
                ));
                if ui.button(t.apply).clicked() {
                    apply = Some(index);
                }
            });
        }
        if let Some(index) = apply {
            if let Some(candidate) = doc.recovery.search_results.get(index) {
                doc.recovery.manual_width = candidate.width;
                doc.recovery.manual_height = candidate.height;
                start_recovery_preview(doc, ui.ctx());
            }
        }
    } else if !searching && doc.recovery.search_error.is_none() {
        ui.label(RichText::new(t.no_candidates).weak());
    }

    if searching {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    fn data() -> DocumentData {
        let image = RgbaImage::new(1, 1);
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let raw: Arc<[u8]> = png.into_inner().into();
        DocumentData {
            display_path: String::new(),
            report: analyse_bytes_with_name(&raw, "test.png"),
            raw,
            extract_opt: ExtractOptions::default(),
            frames: vec![image],
            decode_error: None,
        }
    }

    #[test]
    fn texture_fits_gpu_with_full_pixels_available_for_export() {
        for (w, h) in [(20_000, 10), (10, 20_000)] {
            let original = RgbaImage::new(w, h);
            let mut doc = Document::new(data());
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                max_texture_side: Some(1024),
                ..Default::default()
            };
            doc.recovery.preview = Some(RecoveryPreview {
                thumbnail: preview_thumbnail(&original, 1024),
                image: original,
                score: 100.0,
            });
            let mut output = ctx.run_ui(input, |ui| {
                recovery_tab(ui, &mut doc, Language::default(), &mut None)
            });
            output.textures_delta.clear();
            let [tw, th] = doc.recovery.preview_tex.as_ref().unwrap().resolution();
            assert!(tw.max(th) <= 1024);
            assert_eq!(tw.min(th), 1);
            let original = &doc.recovery.preview.as_ref().unwrap().image;
            assert_eq!(original.dimensions(), (w, h));
        }
    }

    #[test]
    fn changed_or_failed_preview_cannot_export_old_pixels() {
        let mut doc = Document::new(data());
        doc.recovery.preview = Some(RecoveryPreview {
            image: RgbaImage::new(1, 1),
            thumbnail: None,
            score: 100.0,
        });
        let (old_tx, old_rx) = channel();
        doc.recovery.recover_task = Some(old_rx);
        doc.recovery.manual_height = 2;
        start_recovery_preview(&mut doc, &egui::Context::default());
        assert!(doc.recovery.preview.is_none());
        assert!(old_tx.send(Err("late result".into())).is_err());
        let result = doc
            .recovery
            .recover_task
            .take()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(result.is_err());
        let (tx, rx) = channel();
        tx.send(result).unwrap();
        doc.recovery.recover_task = Some(rx);
        poll_recovery(&mut doc);
        assert!(doc.recovery.preview_error.is_some());
        assert!(doc.recovery.preview.is_none());
    }

    #[test]
    fn unsupported_recovery_does_not_launch_workers() {
        let mut doc = Document::new(data());
        let info = doc.data.report.recovery.as_mut().unwrap();
        info.supported = false;
        info.suspicious = true;
        start_recovery_preview(&mut doc, &egui::Context::default());
        start_search(&mut doc);
        assert!(doc.recovery.recover_task.is_none() && doc.recovery.search.is_none());
    }

    #[test]
    fn replacement_document_discards_pending_comparison() {
        let mut app = StegApp::new();
        app.doc = Some(Document::new(data()));
        let (second, rx) = channel();
        app.second_image_task = Some(SecondImageTask { rx });
        let (primary, rx) = channel();
        app.load_task = Some(LoadTask {
            path: PathBuf::new(),
            rx,
        });
        primary.send(Ok(data())).unwrap();
        app.poll_load();
        assert!(second.send(Ok(RgbaImage::new(1, 1))).is_err());
        app.poll_second_image();
        assert!(app.doc.unwrap().combine.is_none());
    }
}
