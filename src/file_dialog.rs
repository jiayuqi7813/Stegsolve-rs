//! Non-blocking native file dialogs.
//!
//! rfd's synchronous portal API blocks the calling thread, which is why it must
//! never run on the egui event loop. Every dialog here runs on a dedicated worker
//! thread and reports the chosen path through a channel. The blocking backend is
//! used instead of `AsyncFileDialog` because repeated async portal dialogs could
//! leave the second request hanging with no window.

use crate::i18n::Text;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

/// What the dialog is for. The UI dispatches the result on the main thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogAction {
    OpenImage,
    OpenSecondImage,
    SaveMainImage,
    SaveStereo,
    SaveFrame(usize),
    SaveCombined,
    SaveAnalysis,
    SaveExtractBinary,
    SaveExtractText,
    SaveTrailingData,
    SaveRecovered,
}

pub struct DialogTask {
    pub action: DialogAction,
    pub rx: Receiver<Option<PathBuf>>,
}

pub fn spawn(action: DialogAction, t: &'static Text) -> DialogTask {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_dialog(action, t));
    });
    DialogTask { action, rx }
}

fn run_dialog(action: DialogAction, t: &Text) -> Option<PathBuf> {
    use DialogAction::*;
    let open = || {
        rfd::FileDialog::new().add_filter(
            t.filter_images,
            &["png", "jpg", "jpeg", "gif", "bmp", "webp"],
        )
    };
    let save =
        |title: &str, name: &str| rfd::FileDialog::new().set_title(title).set_file_name(name);
    let png = |title, name| save(title, name).add_filter(t.filter_images, &["png"]);
    let text = |title, name| save(title, name).add_filter(t.filter_text, &["txt"]);
    match action {
        OpenImage => return open().set_title(t.title_open_image).pick_file(),
        OpenSecondImage => return open().set_title(t.title_open_second).pick_file(),
        SaveMainImage => png(t.title_save_main, "solved.png"),
        SaveStereo => png(t.title_save_stereo, "stereo.png"),
        SaveFrame(index) => png(t.title_save_frame, &format!("frame{}.png", index + 1)),
        SaveCombined => png(t.title_save_combined, "combined.png"),
        SaveAnalysis => text(t.title_save_analysis, "analysis.txt"),
        SaveExtractBinary => save(t.title_save_extract_bin, "extract.bin"),
        SaveExtractText => text(t.title_save_extract_text, "extract.txt"),
        SaveTrailingData => save(t.title_save_extra, "extra_data.bin"),
        SaveRecovered => png(t.title_save_recovered, "recovered.png"),
    }
    .save_file()
}
