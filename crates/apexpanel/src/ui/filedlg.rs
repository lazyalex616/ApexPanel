//! Win32 "Aç" iletişim kutusuyla dosya seçimi (exe, resim, GIF).

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;

/// Modal dosya iletişim kutusu açık mı (kapanış bekçisi bu sırada süreci öldürmez).
static MODAL_OPEN: AtomicBool = AtomicBool::new(false);

pub(crate) fn modal_open() -> bool {
    MODAL_OPEN.load(Ordering::SeqCst)
}

struct ModalGuard;

impl ModalGuard {
    fn enter() -> Self {
        MODAL_OPEN.store(true, Ordering::SeqCst);
        ModalGuard
    }
}

impl Drop for ModalGuard {
    fn drop(&mut self) {
        MODAL_OPEN.store(false, Ordering::SeqCst);
    }
}

/// Etkin pencere (arayüz iş parçacığının penceresi); `pick_exe`ya sahip olarak verilir.
pub fn active_window() -> Option<HWND> {
    // SAFETY: parametresiz sorgu; dönen tutamaç yalnızca hemen kullanılır.
    let h = unsafe { GetActiveWindow() };
    (!h.is_null()).then_some(h)
}

/// Kullanıcıya bir `.exe` seçtirir; tam yolu döndürür, vazgeçilirse `None`. Çağıran iş
/// parçacığını iletişim kutusu kapanana dek bloklar (modal).
pub fn pick_exe(owner: Option<HWND>) -> Option<String> {
    let filter = crate::i18n::pick(
        "Programs (*.exe)\0*.exe\0\0",
        "应用程序 (*.exe)\0*.exe\0\0",
        "Programlar (*.exe)\0*.exe\0\0",
    );
    let title = crate::i18n::pick("Select program\0", "选择程序\0", "Program seç\0");
    pick(owner, filter, title)
}

pub fn pick_media(owner: Option<HWND>) -> Option<String> {
    let filter = crate::i18n::pick(
        "Images and GIFs (*.png;*.jpg;*.jpeg;*.gif)\0*.png;*.jpg;*.jpeg;*.gif\0\0",
        "图片与 GIF (*.png;*.jpg;*.jpeg;*.gif)\0*.png;*.jpg;*.jpeg;*.gif\0\0",
        "Resim ve GIF (*.png;*.jpg;*.jpeg;*.gif)\0*.png;*.jpg;*.jpeg;*.gif\0\0",
    );
    let title = crate::i18n::pick(
        "Select image or GIF\0",
        "选择图片或 GIF\0",
        "Resim ya da GIF seç\0",
    );
    pick(owner, filter, title)
}

pub fn save_png(owner: Option<HWND>, suggested: &str) -> Option<String> {
    let filter = crate::i18n::pick(
        "PNG image (*.png)\0*.png\0\0",
        "PNG 图片 (*.png)\0*.png\0\0",
        "PNG resmi (*.png)\0*.png\0\0",
    );
    let title = crate::i18n::pick(
        "Export 128×128 PNG\0",
        "导出 128×128 PNG\0",
        "128×128 PNG dışa aktar\0",
    );
    save(owner, filter, title, "png\0", suggested)
}

#[allow(dead_code)]
pub fn pick_toml(owner: Option<HWND>) -> Option<String> {
    let filter = crate::i18n::pick(
        "TOML profile (*.toml)\0*.toml\0\0",
        "TOML 配置文件 (*.toml)\0*.toml\0\0",
        "TOML profili (*.toml)\0*.toml\0\0",
    );
    let title = crate::i18n::pick(
        "Import profile (.toml)\0",
        "导入配置 (.toml)\0",
        "Profil içe aktar (.toml)\0",
    );
    pick(owner, filter, title)
}

#[allow(dead_code)]
pub fn save_toml(owner: Option<HWND>, suggested: &str) -> Option<String> {
    let filter = crate::i18n::pick(
        "TOML profile (*.toml)\0*.toml\0\0",
        "TOML 配置文件 (*.toml)\0*.toml\0\0",
        "TOML profili (*.toml)\0*.toml\0\0",
    );
    let title = crate::i18n::pick(
        "Export profile (.toml)\0",
        "导出配置 (.toml)\0",
        "Profil dışa aktar (.toml)\0",
    );
    save(owner, filter, title, "toml\0", suggested)
}

pub(crate) fn sanitize_suggested_filename(raw: &str, fallback: &str, ext: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
            {
                '-'
            } else {
                c
            }
        })
        .collect();
    let stem = cleaned.trim().trim_matches('.');
    let base = if stem.is_empty() { fallback } else { stem };
    let suffix = format!(".{ext}");
    if base.to_ascii_lowercase().ends_with(&suffix) {
        base.to_string()
    } else {
        format!("{base}{suffix}")
    }
}

fn save(
    owner: Option<HWND>,
    filter: &str,
    title: &str,
    def_ext: &str,
    suggested: &str,
) -> Option<String> {
    let mut buf = [0u16; 1024];
    for (dst, u) in buf
        .iter_mut()
        .take(1023)
        .zip(suggested.encode_utf16())
    {
        *dst = u;
    }
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let title: Vec<u16> = title.encode_utf16().collect();
    let def_ext: Vec<u16> = def_ext.encode_utf16().collect();
    let _modal = ModalGuard::enter();
    // SAFETY: OPENFILENAMEW tümüyle sıfırlanıp ardından gerekli alanlar dolduruluyor; işaret
    // edilen tamponlar çağrı boyunca yaşıyor.
    let ok = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner.unwrap_or(null_mut());
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrDefExt = def_ext.as_ptr();
        ofn.lpstrInitialDir = null();
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        GetSaveFileNameW(&mut ofn)
    };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// `filter` ve `title` sıfır sonlandırmalı (filtre çift sıfırlı) olmalı.
fn pick(owner: Option<HWND>, filter: &str, title: &str) -> Option<String> {
    let mut buf = [0u16; 1024];
    let filter: Vec<u16> = filter.encode_utf16().collect();
    let title: Vec<u16> = title.encode_utf16().collect();
    let _modal = ModalGuard::enter();
    // SAFETY: OPENFILENAMEW tümüyle sıfırlanıp ardından gerekli alanlar dolduruluyor; işaret
    // edilen tamponlar (buf, filter, title) çağrı boyunca yaşıyor.
    let ok = unsafe {
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner.unwrap_or(null_mut());
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.lpstrInitialDir = null();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR;
        GetOpenFileNameW(&mut ofn)
    };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

#[cfg(test)]
mod tests {
    #[test]
    fn modal_guard_tracks_open_state() {
        assert!(!super::modal_open());
        {
            let _guard = super::ModalGuard::enter();
            assert!(super::modal_open());
        }
        assert!(!super::modal_open());
    }
}
