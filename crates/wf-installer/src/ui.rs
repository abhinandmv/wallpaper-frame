//! The setup window: one Windows task dialog that moves through its pages (choose → working
//! → done) instead of a string of message boxes. The work itself runs on a worker thread
//! while the dialog shows a progress bar.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, S_FALSE, S_OK, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    LoadIconWithScaleDown, TASKDIALOG_BUTTON, TASKDIALOG_COMMON_BUTTON_FLAGS, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0,
    TASKDIALOGCONFIG_1, TD_ERROR_ICON, TD_INFORMATION_ICON, TDCBF_CANCEL_BUTTON, TDCBF_CLOSE_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER,
    TDF_SHOW_MARQUEE_PROGRESS_BAR, TDF_USE_COMMAND_LINKS, TDF_USE_HICON_MAIN, TDF_VERIFICATION_FLAG_CHECKED, TDM_ENABLE_BUTTON, TDM_NAVIGATE_PAGE,
    TDM_SET_PROGRESS_BAR_MARQUEE, TDN_BUTTON_CLICKED, TDN_CREATED, TDN_NAVIGATED, TDN_TIMER, TDN_VERIFICATION_CLICKED, TaskDialogIndirect,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{HICON, ICON_BIG, ICON_SMALL, IDCANCEL, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON};
use windows::core::{HRESULT, PCWSTR};

/// The work: folder and page-one checkbox in, done-page text (or an error) out.
pub type Work = Box<dyn FnOnce(PathBuf, bool) -> Result<String, String> + Send>;

const CHANGE: i32 = 101;
const GO: i32 = 102;
const FINISH: i32 = 103;

/// What one run of the window says and does.
pub struct Flow {
    pub heading: String,
    /// Page-one text under the heading ("" for none).
    pub content: String,
    /// The note under the action button for the chosen folder ("Into C:\…").
    pub describe: Box<dyn Fn(&Path) -> String>,
    /// Page-one checkbox and whether it starts ticked.
    pub option: (String, bool),
    /// The page-one button that starts the work ("Install", "Uninstall").
    pub action: String,
    /// Offer "Change location…" (install only).
    pub change_dir: bool,
    /// Page-one footer, shown with an info icon ("" for none).
    pub footer: String,
    pub working: String,
    pub done_heading: String,
    /// Done-page checkbox ("Start wallpaper frame now"), if any.
    pub done_option: Option<(String, bool)>,
    pub work: Work,
}

/// How it ended.
pub struct Outcome {
    pub dir: PathBuf,
    /// The work ran and succeeded.
    pub done: bool,
    /// The done-page checkbox was ticked.
    pub done_option: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Choose,
    Working,
    Done,
    Failed,
}

struct State {
    flow: Flow,
    work: Option<Work>,
    stage: Stage,
    dir: PathBuf,
    checked: bool,
    done_option: bool,
    result: Option<Receiver<Result<String, String>>>,
    /// The window's DPI (the system's until the window exists).
    dpi: u32,
    /// The logo, loaded once per pixel size.
    icons: Vec<(i32, HICON)>,
    // Everything a page points at lives here until the window closes.
    text: Vec<Vec<u16>>,
    buttons: Vec<Vec<TASKDIALOG_BUTTON>>,
    page: Box<TASKDIALOGCONFIG>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn instance() -> HINSTANCE {
    // SAFETY: our own module handle.
    unsafe { GetModuleHandleW(None) }.map(|m| HINSTANCE(m.0)).unwrap_or_default()
}

/// A command link: `label` with an access key, `note` in small type below it.
fn link(label: &str, note: &str) -> String {
    // the note is plain text: a path's '&' must not become an access key
    format!("&{label}\n{}", note.replace('&', "&&"))
}

impl State {
    fn keep(&mut self, s: &str) -> PCWSTR {
        self.text.push(wide(s));
        PCWSTR(self.text.last().expect("just pushed").as_ptr())
    }

    /// The logo at `px` × `px`, scaled down from the next larger frame so it stays sharp.
    fn logo(&mut self, px: i32) -> HICON {
        if let Some(&(_, icon)) = self.icons.iter().find(|i| i.0 == px) {
            return icon;
        }
        // SAFETY: resource 1 is the icon the build script embeds; it lives as long as the process.
        let icon = unsafe { LoadIconWithScaleDown(Some(instance()), PCWSTR(std::ptr::without_provenance(1)), px, px) }.unwrap_or_default();
        self.icons.push((px, icon));
        icon
    }

    /// Builds the page for the current stage into `self.page`.
    fn build(&mut self, done_text: &str) {
        let mut flags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER;
        let mut common = TASKDIALOG_COMMON_BUTTON_FLAGS(0);
        let mut custom: Vec<(i32, String)> = Vec::new();
        let mut check: Option<(String, bool)> = None;
        let mut footer = String::new();
        let (heading, content) = match self.stage {
            Stage::Choose => {
                flags |= TDF_USE_COMMAND_LINKS;
                custom.push((GO, link(&self.flow.action, &(self.flow.describe)(&self.dir))));
                if self.flow.change_dir {
                    custom.push((CHANGE, link("Change location…", "Pick another folder")));
                }
                common = TDCBF_CANCEL_BUTTON;
                // keeps the tick across a folder change
                check = Some((self.flow.option.0.clone(), self.checked));
                footer = self.flow.footer.clone();
                (self.flow.heading.clone(), self.flow.content.clone())
            }
            Stage::Working => {
                flags |= TDF_SHOW_MARQUEE_PROGRESS_BAR;
                common = TDCBF_CANCEL_BUTTON;
                (self.flow.working.clone(), format!("{}", self.dir.display()))
            }
            Stage::Done => {
                if self.flow.done_option.is_some() {
                    custom.push((FINISH, "Finish".into()));
                } else {
                    common = TDCBF_CLOSE_BUTTON;
                }
                check = self.flow.done_option.clone();
                (self.flow.done_heading.clone(), done_text.to_string())
            }
            Stage::Failed => {
                common = TDCBF_CLOSE_BUTTON;
                ("Something went wrong".to_string(), done_text.to_string())
            }
        };
        if let Some((_, on)) = &check {
            self.checked = *on;
            if *on {
                flags |= TDF_VERIFICATION_FLAG_CHECKED;
            }
        }
        let main_icon = if self.stage == Stage::Failed {
            TASKDIALOGCONFIG_0 { pszMainIcon: TD_ERROR_ICON }
        } else {
            flags |= TDF_USE_HICON_MAIN;
            // the dialog draws its icon at the standard size: hand it one made for that size,
            // not a bigger one it would stretch down
            // SAFETY: plain query.
            TASKDIALOGCONFIG_0 { hMainIcon: self.logo(unsafe { GetSystemMetricsForDpi(SM_CXICON, self.dpi) }) }
        };
        let title = self.keep("wallpaper frame setup");
        let heading = self.keep(&heading);
        let content = if content.is_empty() { PCWSTR::null() } else { self.keep(&content) };
        let footer = if footer.is_empty() { PCWSTR::null() } else { self.keep(&footer) };
        let verification = check.as_ref().map_or(PCWSTR::null(), |(t, _)| self.keep(t));
        let buttons: Vec<TASKDIALOG_BUTTON> = custom.iter().map(|(id, t)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: self.keep(t) }).collect();
        self.buttons.push(buttons);
        let b = self.buttons.last().expect("just pushed");
        let default = custom.iter().map(|c| c.0).find(|&id| id == GO || id == FINISH).unwrap_or(0);
        *self.page = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: instance(),
            dwFlags: flags,
            dwCommonButtons: common,
            pszWindowTitle: title,
            Anonymous1: main_icon,
            pszMainInstruction: heading,
            pszContent: content,
            cButtons: b.len() as u32,
            pButtons: if b.is_empty() { std::ptr::null() } else { b.as_ptr() },
            nDefaultButton: default,
            pszVerificationText: verification,
            pszFooter: footer,
            Anonymous2: TASKDIALOGCONFIG_1 { pszFooterIcon: if footer.is_null() { PCWSTR::null() } else { TD_INFORMATION_ICON } },
            pfCallback: Some(callback),
            lpCallbackData: self as *mut State as isize,
            cxWidth: 300,
            ..Default::default()
        };
    }
}

/// Switches the dialog to the page for the current stage. The dialog calls `callback` again
/// from inside this send, so no reference into the state may be alive across it: only `st`.
///
/// # Safety
/// `st` points at the live State of this dialog.
unsafe fn navigate(st: *mut State, hwnd: HWND, done_text: &str) {
    // SAFETY: short borrow, ended before the send below.
    let page: *const TASKDIALOGCONFIG = unsafe {
        (*st).build(done_text);
        &*(*st).page
    };
    // SAFETY: the page lives in the state for as long as the dialog runs.
    unsafe { SendMessageW(hwnd, TDM_NAVIGATE_PAGE.0 as u32, Some(WPARAM(0)), Some(LPARAM(page as isize))) };
}

unsafe extern "system" fn callback(hwnd: HWND, msg: TASKDIALOG_NOTIFICATIONS, wparam: WPARAM, _: LPARAM, data: isize) -> HRESULT {
    // `data` is the State that `run` keeps alive until TaskDialogIndirect returns. The dialog
    // re-enters this function (navigation, the folder picker's message loop), so every access
    // below is a short borrow that ends before anything that can call back in.
    let st = data as *mut State;
    // SAFETY (all blocks below): `st` is live; no borrow outlives its block.
    let stage = unsafe { (*st).stage };
    match msg {
        TDN_CREATED => {
            // the logo in the title bar and on the taskbar, sized for the screen the window is on
            let icons = unsafe {
                let dpi = GetDpiForWindow(hwnd);
                (*st).dpi = dpi;
                [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)].map(|(which, size)| (which, (*st).logo(GetSystemMetricsForDpi(size, dpi))))
            };
            for (which, icon) in icons {
                unsafe { SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0 as isize))) };
            }
            // shortcut: the first page's logo stays sized for the system DPI on another monitor; later pages use the window's
        }
        TDN_VERIFICATION_CLICKED => unsafe { (*st).checked = wparam.0 != 0 },
        TDN_NAVIGATED if stage == Stage::Working => unsafe {
            SendMessageW(hwnd, TDM_SET_PROGRESS_BAR_MARQUEE.0 as u32, Some(WPARAM(1)), Some(LPARAM(30)));
            SendMessageW(hwnd, TDM_ENABLE_BUTTON.0 as u32, Some(WPARAM(IDCANCEL.0 as usize)), Some(LPARAM(0)));
        },
        TDN_TIMER if stage == Stage::Working => {
            let got = unsafe { (*st).result.as_ref().map(Receiver::try_recv) };
            let next = match got {
                Some(Ok(Ok(text))) => Some((Stage::Done, text)),
                Some(Ok(Err(e))) => Some((Stage::Failed, e)),
                Some(Err(TryRecvError::Disconnected)) => Some((Stage::Failed, "Setup stopped unexpectedly.".to_string())),
                _ => None,
            };
            if let Some((stage, text)) = next {
                unsafe {
                    (*st).stage = stage;
                    navigate(st, hwnd, &text);
                }
            }
        }
        TDN_BUTTON_CLICKED => {
            let id = wparam.0 as i32;
            match stage {
                Stage::Choose if id == CHANGE => {
                    let start = unsafe { (*st).dir.clone() };
                    // modal: its message loop re-enters `callback` (timer ticks)
                    if let Some(p) = crate::win::choose_folder(Some(hwnd), &start) {
                        // the folder is in the Install button's note: rebuild the page around it
                        unsafe {
                            (*st).dir = crate::setup::install_folder(&p);
                            navigate(st, hwnd, "");
                        }
                    }
                    return S_FALSE;
                }
                Stage::Choose if id == GO => {
                    let (tx, rx) = channel();
                    let (dir, option, work) = unsafe { ((*st).dir.clone(), (*st).checked, (*st).work.take()) };
                    if let Some(work) = work {
                        std::thread::spawn(move || {
                            let _ = tx.send(work(dir, option));
                        });
                    }
                    unsafe {
                        (*st).result = Some(rx);
                        (*st).stage = Stage::Working;
                        navigate(st, hwnd, "");
                    }
                    return S_FALSE;
                }
                Stage::Working => return S_FALSE, // can't stop halfway
                Stage::Done => unsafe { (*st).done_option = (*st).checked && (*st).flow.done_option.is_some() },
                _ => {}
            }
        }
        _ => {}
    }
    S_OK
}

/// Shows the window and runs the flow; returns once it is closed.
pub fn run(flow: Flow, dir: PathBuf) -> Outcome {
    let mut flow = flow;
    let work = Some(std::mem::replace(&mut flow.work, Box::new(|_, _| Ok(String::new()))));
    let checked = flow.option.1;
    // The dialog calls back into this state while TaskDialogIndirect runs, so it lives behind
    // one raw pointer for the whole run (not a Box the optimiser may treat as untouched).
    let st: *mut State = Box::into_raw(Box::new(State {
        work,
        flow,
        stage: Stage::Choose,
        dir,
        checked,
        done_option: false,
        result: None,
        // SAFETY: plain query.
        dpi: unsafe { GetDpiForSystem() },
        icons: Vec::new(),
        text: Vec::new(),
        buttons: Vec::new(),
        page: Box::default(),
    }));
    // SAFETY: `st` is valid until the Box::from_raw below; the dialog only touches it on this
    // thread, inside TaskDialogIndirect.
    unsafe {
        (*st).build("");
        let page: *const TASKDIALOGCONFIG = &*(*st).page;
        // without somewhere to report the checkbox, Windows shows it disabled
        let mut checked = windows::core::BOOL(0);
        let _ = TaskDialogIndirect(page, None, None, Some(&mut checked));
        let st = Box::from_raw(st);
        Outcome { dir: st.dir.clone(), done: st.stage == Stage::Done, done_option: st.done_option }
    }
}
