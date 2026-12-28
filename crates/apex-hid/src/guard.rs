//! Orijinal AJAZZ sürücüsünün çalışıp çalışmadığını algılar (ToolHelp32 süreç listesi).

/// Names that warrant yielding the device. This is deliberately broader than
/// the list eligible for user-requested legacy helper cleanup.
pub fn is_original_driver_name(name: &str) -> bool {
    blocks_cleanup(name) || is_helper_name(name)
}

// AJAZZ 3.2.17 can leave shared services running after its UI exits. A name
// alone cannot establish ownership, so none of these are cleanup targets.
fn blocks_cleanup(name: &str) -> bool {
    is_original_ui_name(name)
        || [
            "iot_manager_rs.exe",
            "common_hid_rs.exe",
            "rhythm_service.exe",
            "screen_capture_service.exe",
            "system_info_hid_rs.exe",
            "keyboard_monitor_service.exe",
        ]
        .iter()
        .any(|shared| name.eq_ignore_ascii_case(shared))
}

/// Orijinal yazılımın arayüzü (`AJAZZ Driver…`).
pub fn is_original_ui_name(name: &str) -> bool {
    name.to_lowercase().starts_with("ajazz driver")
}

/// Orijinal yazılımın arka plan süreci (`iot_driver*.exe`); arayüz kapansa da açık kalabiliyor.
pub fn is_helper_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("iot_driver") && lower.ends_with(".exe")
}

/// Sürücü süreçlerinden biri çalışıyor mu?
pub fn original_driver_running() -> bool {
    any_process(is_original_driver_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverState {
    Clear,
    LegacyOnly,
    Blocked,
}

/// Derive both the conflict and the cleanup affordance from one snapshot.
pub fn driver_state() -> DriverState {
    classify_snapshot(process_list().as_deref())
}

fn classify_snapshot(processes: Option<&[(String, u32)]>) -> DriverState {
    match processes.and_then(|list| helper_targets(list).ok()) {
        None => DriverState::Blocked,
        Some(pids) if pids.is_empty() => DriverState::Clear,
        Some(_) => DriverState::LegacyOnly,
    }
}

pub fn leftover_helper_only() -> bool {
    driver_state() == DriverState::LegacyOnly
}

/// Keep only matching processes from a single snapshot. Fail closed on scan errors.
fn process_list() -> Option<Vec<(String, u32)>> {
    let mut processes = Vec::new();
    scan(|name, pid| {
        if is_original_driver_name(name) {
            processes.push((name.to_string(), pid));
        }
        false
    })?;
    Some(processes)
}

/// `terminate_helpers` hatası.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillError {
    /// The UI or a shared service is running. Leave all processes alone.
    UiRunning,
    /// Süreç listesi alınamadı ya da sonlandırma reddedildi.
    Failed,
}

/// Only legacy helpers can be selected, and only in the absence of other blockers.
fn helper_targets(processes: &[(String, u32)]) -> Result<Vec<u32>, KillError> {
    if processes.iter().any(|(n, _)| blocks_cleanup(n)) {
        return Err(KillError::UiRunning);
    }
    Ok(processes
        .iter()
        .filter(|(n, _)| is_helper_name(n))
        .map(|&(_, pid)| pid)
        .collect())
}

/// Açık kalmış `iot_driver*.exe` süreçlerini sonlandırır. Yalnızca kullanıcı isteyince çağrılır;
/// orijinal arayüzün çalışmadığı burada yeniden denetlenir.
#[cfg(windows)]
pub fn terminate_helpers() -> Result<(), KillError> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };

    let processes = process_list().ok_or(KillError::Failed)?;
    let mut result = Ok(());
    for pid in helper_targets(&processes)? {
        // SAFETY: tutamaç aynı blokta kapatılır; yalnızca adı eşleşen sürecin kimliği kullanılır.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                result = Err(KillError::Failed);
                continue;
            }
            // Hemen ardından yapılan denetim süreci hâlâ görmesin; süre dolarsa kapanmamıştır.
            if TerminateProcess(h, 1) == 0 || WaitForSingleObject(h, 2000) != WAIT_OBJECT_0 {
                result = Err(KillError::Failed);
            }
            CloseHandle(h);
        }
    }
    result
}

#[cfg(not(windows))]
pub fn terminate_helpers() -> Result<(), KillError> {
    helper_targets(&[]).map(|_| ())
}

/// ToolHelp32 tutamacı; düşünce kapanır.
#[cfg(windows)]
struct Snapshot(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for Snapshot {
    fn drop(&mut self) {
        // SAFETY: tutamaç geçerli ve yalnızca burada bir kez kapatılıyor.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// Çalışan süreçlerden (exe adı) biri `pred`i sağlıyor mu?
///
/// Güvenli taraf: süreç listesi alınamazsa (anlık görüntü ya da ilk kayıt başarısız)
/// `true` döner, yani "çalışıyor" sayılır ve aygıt açılmaz.
pub fn any_process(pred: impl Fn(&str) -> bool) -> bool {
    scan(|name, _| pred(name)).unwrap_or(true)
}

/// Süreçleri (exe adı, kimlik) `visit` `true` dönene dek gezer; liste alınamazsa `None`.
#[cfg(windows)]
fn scan(mut visit: impl FnMut(&str, u32) -> bool) -> Option<bool> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: parametresiz değerli Win32 çağrısı.
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let snap = Snapshot(handle);
    // SAFETY: PROCESSENTRY32W düz veri yapısı; sıfır geçerli bir başlangıç değeridir.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: snap geçerli tutamaç, entry dwSize ayarlı ve yazılabilir.
    if unsafe { Process32FirstW(snap.0, &mut entry) } == 0 {
        return None;
    }
    loop {
        let len = entry
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
        if visit(&name, entry.th32ProcessID) {
            return Some(true);
        }
        // SAFETY: yukarıdakiyle aynı.
        if unsafe { Process32NextW(snap.0, &mut entry) } == 0 {
            // Yalnızca "liste bitti" güvenli sonuçtur; başka her hata "çalışıyor" sayılır.
            // SAFETY: parametresiz Win32 çağrısı.
            return (unsafe { GetLastError() } == ERROR_NO_MORE_FILES).then_some(false);
        }
    }
}

#[cfg(not(windows))]
fn scan(_visit: impl FnMut(&str, u32) -> bool) -> Option<bool> {
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_original_driver_names() {
        assert!(is_original_driver_name("AJAZZ Driver（R）.exe"));
        assert!(is_original_driver_name("ajazz driver (R).exe"));
        assert!(is_original_driver_name("iot_driver.exe"));
        assert!(is_original_driver_name("IOT_Driver.EXE"));
        assert!(is_original_driver_name("iot_driver_v193.exe"));
        assert!(is_original_driver_name("IOT_DRIVER_V200.EXE"));
    }

    #[test]
    fn rejects_other_names() {
        assert!(!is_original_driver_name("apexprobe.exe"));
        assert!(!is_original_driver_name("explorer.exe"));
        assert!(!is_original_driver_name("my_iot_driver.exe"));
        assert!(!is_original_driver_name("iot_driver.exe.bak"));
        assert!(!is_original_driver_name(""));
    }

    #[test]
    fn tells_ui_and_helper_apart() {
        assert!(is_original_ui_name("AJAZZ Driver（R）.exe"));
        assert!(!is_original_ui_name("iot_driver_v193.exe"));
        assert!(is_helper_name("iot_driver_v193.exe"));
        assert!(!is_helper_name("AJAZZ Driver（R）.exe"));
    }

    #[test]
    fn helper_targets_only_without_ui() {
        let p = |n: &str, pid| (n.to_string(), pid);
        let mut list = vec![p("explorer.exe", 1), p("iot_driver_v193.exe", 2)];
        assert_eq!(helper_targets(&list), Ok(vec![2]));
        list.push(p("AJAZZ Driver（R）.exe", 3));
        assert_eq!(helper_targets(&list), Err(KillError::UiRunning));
    }

    #[test]
    fn snapshot_distinguishes_a_legacy_leftover_from_scan_failure() {
        assert_eq!(classify_snapshot(None), DriverState::Blocked);
        assert_eq!(classify_snapshot(Some(&[])), DriverState::Clear);
        let mut list = vec![("iot_driver_v193.exe".into(), 1)];
        assert_eq!(classify_snapshot(Some(&list)), DriverState::LegacyOnly);
        list.push(("AJAZZ Driver (R).exe".into(), 2));
        assert_eq!(classify_snapshot(Some(&list)), DriverState::Blocked);
    }

    #[test]
    fn shared_services_are_conflicts_even_without_the_ui_and_never_cleanup_targets() {
        for name in [
            "IOT_MANAGER_RS.EXE",
            "common_hid_rs.exe",
            "Rhythm_Service.exe",
            "screen_capture_service.exe",
            "system_info_hid_rs.exe",
            "keyboard_monitor_service.exe",
        ] {
            assert!(is_original_driver_name(name));
            assert!(!is_helper_name(name));
            assert!(!is_original_driver_name(&format!("{name}.bak")));
            assert!(!is_original_driver_name(&format!("other_{name}")));
            let mut list = vec![(name.to_owned(), 7)];
            assert_eq!(classify_snapshot(Some(&list)), DriverState::Blocked);
            assert_eq!(helper_targets(&list), Err(KillError::UiRunning));
            list.push(("iot_driver_v193.exe".into(), 8));
            assert_eq!(classify_snapshot(Some(&list)), DriverState::Blocked);
            assert_eq!(helper_targets(&list), Err(KillError::UiRunning));
        }
    }

    #[cfg(windows)]
    #[test]
    fn any_process_finds_current_exe() {
        let exe = std::env::current_exe().unwrap();
        let me = exe.file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(any_process(|n| n.to_lowercase() == me));
        // Liste gerçekten okunuyor: hiçbir şeyle eşleşmeyen süzgeç false vermeli.
        assert!(!any_process(|_| false));
    }
}
