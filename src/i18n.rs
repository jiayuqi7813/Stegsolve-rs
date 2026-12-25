//! User-facing text. Chinese is the default; English is available at runtime.
//!
//! Keep all widget labels here so translations stay consistent and no business
//! logic needs to know about languages.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Chinese,
    English,
}

impl Language {
    pub fn text(self) -> &'static Text {
        match self {
            Language::Chinese => &ZH,
            Language::English => &EN,
        }
    }

    pub fn loading(self, path: &str) -> String {
        match self {
            Language::Chinese => format!("正在加载 {path}…"),
            Language::English => format!("Loading {path}…"),
        }
    }

    pub fn loaded(self, path: &str) -> String {
        match self {
            Language::Chinese => format!("已加载: {path}"),
            Language::English => format!("Loaded: {path}"),
        }
    }

    /// Accessible tooltip for a single bitplane checkbox.
    pub fn bit_hint(self, channel: &str, bit: u8) -> String {
        match self {
            Language::Chinese => format!("{channel} 第 {bit} 位"),
            Language::English => format!("{channel} bit {bit}"),
        }
    }

    /// Accessible tooltip for the select-all checkbox of a channel.
    pub fn select_all_hint(self, channel: &str) -> String {
        match self {
            Language::Chinese => format!("全选/取消全选 {channel} 通道"),
            Language::English => format!("Select/deselect all {channel} bits"),
        }
    }

    /// Compact warning shown above the format report when the image stream and
    /// declared geometry disagree.
    pub fn geometry_mismatch(
        self,
        declared_width: u32,
        declared_height: u32,
        estimated_width: Option<u32>,
        estimated_height: Option<u32>,
    ) -> String {
        let estimate = match (estimated_width, estimated_height) {
            (Some(w), Some(h)) => format!("{w}×{h}"),
            _ => "?".to_string(),
        };
        match self {
            Language::Chinese => format!(
                "几何检查: 声明 {declared_width}×{declared_height}，估算 {estimate}。可在「几何恢复」中预览。"
            ),
            Language::English => format!(
                "Geometry check: declared {declared_width}×{declared_height}, estimated {estimate}. Preview it in Geometry Recovery."
            ),
        }
    }

    pub fn bmp_trailer(self, bytes: usize) -> String {
        match self {
            Language::Chinese => format!("检测到 {bytes} 字节附加数据，无法可靠估算高度。可在「文件格式」中导出。"),
            Language::English => format!("{bytes} trailing bytes detected. No reliable height estimate. Export the data from File Format."),
        }
    }

    /// Warning shown when a PNG reconstruction has many invalid filter bytes.
    pub fn recovery_low_score(self, score: f32) -> String {
        match self {
            Language::Chinese => format!(
                "扫描行过滤器有效率仅 {score:.0}%，宽度或高度可能不正确；可点「使用检测尺寸」恢复。"
            ),
            Language::English => format!(
                "Only {score:.0}% of scanlines pass PNG filter validation; the width or height may be wrong. Try \"Use detected size\"."
            ),
        }
    }

    /// BMP-specific width warning: rows are fixed to the declared width.
    pub fn recovery_bmp_width_changed(self, declared_width: u32) -> String {
        match self {
            Language::Chinese => format!(
                "BMP 的像素行按文件头宽度（{declared_width}）排列。改宽度通常会错位；恢复隐藏行时请保持宽度不变，只增大高度。"
            ),
            Language::English => format!(
                "BMP rows are laid out using the declared width ({declared_width}). Changing it usually distorts the preview; keep the width and increase the height to recover hidden rows."
            ),
        }
    }

    pub fn load_failed(self, path: &str, error: &str) -> String {
        match self {
            Language::Chinese => format!("打开失败 {path}: {error}"),
            Language::English => format!("Failed to open {path}: {error}"),
        }
    }

    pub fn saved(self, path: &str) -> String {
        match self {
            Language::Chinese => format!("已保存: {path}"),
            Language::English => format!("Saved: {path}"),
        }
    }

    pub fn save_failed(self, error: &str) -> String {
        match self {
            Language::Chinese => format!("保存失败: {error}"),
            Language::English => format!("Save failed: {error}"),
        }
    }

    pub fn second_image(self) -> &'static str {
        match self {
            Language::Chinese => "第二张图片",
            Language::English => "second image",
        }
    }

    pub fn frame_counter(self, index: usize, total: usize) -> String {
        match self {
            Language::Chinese => format!("帧: {} / {}", index + 1, total),
            Language::English => format!("Frame: {} / {}", index + 1, total),
        }
    }

    pub fn combine_mode(self, index: usize, total: usize) -> String {
        match self {
            Language::Chinese => format!("模式 {}/{}（点击箭头切换）", index + 1, total),
            Language::English => format!("Mode {}/{} (click arrows to switch)", index + 1, total),
        }
    }

    pub fn combine_mode_name(self, mode: stegsolve_core::combine::CombineMode) -> &'static str {
        if self == Language::English {
            return mode.text();
        }
        match mode.index() {
            0 => "异或 XOR",
            1 => "或 OR",
            2 => "与 AND",
            3 => "加 ADD",
            4 => "加 ADD（分通道）",
            5 => "减 SUB",
            6 => "减 SUB（分通道）",
            7 => "乘 MUL",
            8 => "乘 MUL（分通道）",
            9 => "最亮 Lightest",
            10 => "最暗 Darkest",
            11 => "水平交错",
            12 => "垂直交错",
            _ => "",
        }
    }

    pub fn stereo_offset(self, offset: i32) -> String {
        match self {
            Language::Chinese => format!("偏移量: {offset}"),
            Language::English => format!("Offset: {offset}"),
        }
    }

    pub fn extra_summary(self, offset: usize, len: usize) -> String {
        match self {
            Language::Chinese => {
                format!("检测到 {len} 字节附加数据，起始偏移 0x{offset:X} ({offset})")
            }
            Language::English => {
                format!("{len} bytes of extra data at offset 0x{offset:X} ({offset})")
            }
        }
    }

    pub fn declared_dims(self, width: u32, height: u32) -> String {
        match self {
            Language::Chinese => format!("声明尺寸: {width}×{height}"),
            Language::English => format!("Declared: {width}×{height}"),
        }
    }

    pub fn estimated_dims(self, width: u32, height: u32) -> String {
        match self {
            Language::Chinese => format!("估算尺寸: {width}×{height}"),
            Language::English => format!("Estimated: {width}×{height}"),
        }
    }

    pub fn search_progress(self, done: usize, total: usize) -> String {
        match self {
            Language::Chinese => format!("搜索中… {done}/{total}"),
            Language::English => format!("Searching… {done}/{total}"),
        }
    }

    pub fn search_results(self, count: usize) -> String {
        match self {
            Language::Chinese => format!("找到 {count} 个候选"),
            Language::English => format!("{count} candidate(s) found"),
        }
    }

    pub fn candidate_label(self, width: u32, height: u32, valid_percent: f32) -> String {
        match self {
            Language::Chinese => {
                format!("{width}×{height}（有效过滤字节 {valid_percent:.0}%）")
            }
            Language::English => {
                format!("{width}×{height} ({valid_percent:.0}% valid filters)")
            }
        }
    }
}

// Keep each translation pair together so a new label requires both languages.
macro_rules! translations {
    ($($key:ident: ($zh:literal, $en:literal),)*) => {
        pub struct Text { $(pub $key: &'static str,)* }
        pub static ZH: Text = Text { $($key: $zh,)* };
        pub static EN: Text = Text { $($key: $en,)* };
    };
}

translations! {
    // Menu bar
    dialog_failed: ("文件对话框意外关闭", "File dialog closed unexpectedly"),
    file_menu: ("文件", "File"),
    open: ("打开", "Open"),
    save_as: ("另存为", "Save As"),
    exit: ("退出", "Exit"),
    analysis_menu: ("分析", "Analyze"),
    tools_menu: ("工具", "Tools"),
    mcp_service_menu: ("MCP 服务（供大模型调用）", "MCP Server (for LLMs)"),
    about: ("关于", "About"),
    no_image_menu: ("未打开图片（菜单→文件→打开，或拖入图片）", "No image open (File → Open, or drop an image)"),

    // Tabs
    tab_image: ("图像", "Image"),
    tab_extract: ("数据提取", "Data Extract"),
    tab_stereo: ("立体视图", "Stereo View"),
    tab_frames: ("帧浏览器", "Frame Browser"),
    tab_combine: ("图像合成器", "Image Combiner"),
    tab_analysis: ("文件格式", "File Format"),
    tab_recovery: ("几何恢复", "Geometry Recovery"),
    tab_mcp: ("MCP 服务", "MCP Server"),

    // Generic
    save: ("保存", "Save"),
    apply: ("应用", "Apply"),
    preview: ("预览", "Preview"),
    loading: ("加载中…", "Loading…"),
    no_image_title: ("请先打开一张图片", "Open an image first"),
    no_image_hint: ("（菜单 → 文件 → 打开，或直接拖入图片）", "(File → Open, or drag an image into the window)"),
    image_decode_error: (
        "图像解码失败（仍可进行格式分析与几何恢复）",
        "Image decoding failed (format analysis and geometry recovery are still available)"
    ),
    copy: ("复制", "Copy"),

    // Image tab
    channel: ("通道", "Channel"),
    channel_red: ("红", "Red"),
    channel_green: ("绿", "Green"),
    channel_blue: ("蓝", "Blue"),
    channel_alpha: ("Alpha", "Alpha"),
    zoom: ("缩放", "Zoom"),
    actual_size: ("1:1", "1:1"),
    fit_window: ("适应窗口", "Fit window"),

    // Stereo
    stereo_hint: ("点击箭头或按左右方向键调整偏移量", "Click the arrows or use the left and right keys to adjust the offset"),
    stereo_zero_hint: (
        "偏移为 0 时图像与自身异或，结果为全黑。",
        "At offset 0 the image is XORed with itself, so the result is always black."
    ),

    // Frames
    save_current_frame: ("保存当前帧", "Save Current Frame"),

    // Combine
    open_second: ("打开第二张图片", "Open Second Image"),
    choose_second: ("请选择或拖入第二张图片", "Choose or drop a second image"),

    // Analysis
    copy_clipboard: ("复制到剪贴板", "Copy to Clipboard"),
    export_report: ("导出报告", "Export Report"),
    extra_data: ("附加数据", "Extra Data"),
    extra_none: ("未检测到逻辑结束之后的附加数据。", "No data after the logical end."),
    export_extra: ("导出附加数据", "Export Extra Data"),

    // Extract
    bitplane_selection: ("位平面选择", "Bit Plane Selection"),
    select_all: ("全选", "All"),
    extract_options: ("提取选项", "Extraction Options"),
    direction: ("提取方向:", "Direction:"),
    by_row: ("按行", "Rows"),
    by_column: ("按列", "Columns"),
    bit_order: ("位顺序:", "Bit order:"),
    msb_first: ("MSB 优先", "MSB first"),
    lsb_first: ("LSB 优先", "LSB first"),
    channel_order: ("通道顺序:", "Channel order:"),
    preview_hex: ("预览十六进制", "Preview hex"),
    save_binary: ("保存二进制", "Save Binary"),
    save_text: ("保存文本", "Save Text"),

    // MCP
    mcp_heading: ("MCP 服务", "MCP Server"),
    mcp_desc: (
        "让大模型通过 MCP 调用本工具的隐写分析能力。点「启动」后，把下面的 URL（和令牌）加到你的 MCP 客户端即可。",
        "Expose this tool's steganography analysis to LLM clients over MCP. Start the server, then add the URL (and token) below to your client."
    ),
    port: ("端口:", "Port:"),
    require_token: ("需要令牌", "Require token"),
    start: ("启动", "Start"),
    stop: ("停止", "Stop"),
    status: ("状态:", "Status:"),
    requests: ("已处理请求:", "Requests handled:"),
    status_not_started: ("未启动", "Not started"),
    status_starting: ("启动中…", "Starting…"),
    status_running: ("运行中", "Running"),
    status_stopped: ("已停止", "Stopped"),
    status_failed: ("启动失败", "Start failed"),
    url: ("URL:", "URL:"),
    token: ("令牌:", "Token:"),
    auth_hint: (
        "客户端需在请求头带: Authorization: Bearer <令牌>",
        "Clients must send: Authorization: Bearer <token>"
    ),
    connect_hint: (
        "提示：在 Claude Desktop / Cline 等里把上面的 URL 添加为自定义 MCP/HTTP 连接器。",
        "Add the URL above as a custom MCP/HTTP connector in Claude Desktop / Cline, etc."
    ),
    request_log: ("请求日志:", "Request log:"),
    no_calls: ("(暂无调用)", "(no calls yet)"),

    // Dialog titles and filters
    filter_images: ("图片", "Images"),
    filter_text: ("文本", "Text"),
    title_open_image: ("打开图片", "Open Image"),
    title_open_second: ("打开第二张图片", "Open Second Image"),
    title_save_main: ("另存为", "Save As"),
    title_save_stereo: ("保存立体图", "Save Stereo Image"),
    title_save_frame: ("保存帧", "Save Frame"),
    title_save_combined: ("保存合成图", "Save Combined Image"),
    title_save_analysis: ("导出分析报告", "Export Analysis Report"),
    title_save_extract_bin: ("保存提取数据", "Save Extracted Data"),
    title_save_extract_text: ("保存提取文本", "Save Extracted Text"),
    title_save_extra: ("导出附加数据", "Export Extra Data"),
    title_save_recovered: ("保存恢复的图像", "Save Recovered Image"),

    // Recovery
    recovery_heading: ("图像几何恢复", "Image Geometry Recovery"),
    recovery_desc: (
        "检测头字段与实际图像数据不一致的情况，并在不修改原文件的前提下预览恢复结果。",
        "Detect headers that disagree with the actual image stream and preview a recovery without modifying the input file."
    ),
    recovery_suspected: (
        "图像数据与声明尺寸不符，请检查预览。",
        "The image data differs from the declared dimensions. Check the preview."
    ),
    recovery_no_extra: ("未发现可恢复的额外图像数据。", "No extra recoverable image data detected."),
    recovery_unsupported: ("该格式暂不支持自动恢复。", "Automatic recovery is not supported for this format."),
    manual_recovery: ("手动恢复", "Manual Recovery"),
    width: ("宽度", "Width"),
    height: ("高度", "Height"),
    row_orientation: ("行方向", "Row orientation"),
    top_down: ("自上而下", "Top-down"),
    bottom_up: ("自下而上", "Bottom-up"),
    preview_recovered: ("预览恢复图像", "Preview Recovered Image"),
    save_recovered: ("保存恢复图像", "Save Recovered Image"),
    use_detected: ("使用检测尺寸", "Use detected size"),
    recovery_width_hint: (
        "提示：多数题目只改高度。改宽度会改变每行像素的边界；除非隐藏数据确实使用该宽度，否则预览会错位。",
        "Tip: most challenges only change the height. Changing the width reinterprets row boundaries; the preview will look broken unless the payload really uses that width."
    ),
    brute_force: ("自动搜索", "Bounded Search"),
    min_width: ("最小宽度", "Min width"),
    max_width: ("最大宽度", "Max width"),
    min_height: ("最小高度", "Min height"),
    max_height: ("最大高度", "Max height"),
    max_pixels: ("最大像素数", "Max pixels"),
    start_search: ("开始搜索", "Start Search"),
    cancel_search: ("取消搜索", "Cancel Search"),
    no_candidates: ("没有符合边界的候选。", "No candidate within the bounds."),

    // About
    about_version: (
        "版本: 0.3.0 (egui + egui_dock 单窗口；内置 MCP 服务)",
        "Version: 0.3.0 (egui + egui_dock single window; built-in MCP server)"
    ),
    about_desc: (
        "基于 Rust + egui 重构的图像隐写分析工具",
        "An image steganography analysis tool rebuilt with Rust + egui"
    ),
    about_author: ("作者: Sn1waR", "Author: Sn1waR"),
}
