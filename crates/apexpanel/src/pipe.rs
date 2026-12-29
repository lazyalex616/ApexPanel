//! Adlandırılmış boru sunucusu: tek örnek, tek iş parçacığı, sırayla bir istemci. Her ileti tek
//! satır JSON; satır en çok 64 KiB. İstekleri `handler` karşılar (uygulamada hub'a iletir).

use crate::ipc::{PipeRequest, PipeResponse};
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::IO::CancelSynchronousIo;

/// Bir satırın (`\n` hariç) üst sınırı.
pub const MAX_LINE: usize = 64 * 1024;
const CHUNK: usize = 4096;

pub enum Line {
    Got(Vec<u8>),
    TooLong,
    Eof,
}

/// `buf`, önceki okumalardan kalan baytları tutar (bağlantı başına bir tane).
pub fn read_line<R: Read>(r: &mut R, buf: &mut Vec<u8>) -> Line {
    let mut chunk = [0u8; CHUNK];
    // Only the suffix added by the last read can contain a new delimiter.
    // Start at zero on each call: the previous read may have returned two lines.
    let mut scanned = 0;
    loop {
        if let Some(offset) = buf[scanned..].iter().position(|&b| b == b'\n') {
            let pos = scanned + offset;
            if pos > MAX_LINE {
                return Line::TooLong;
            }
            let mut line: Vec<u8> = buf.drain(..=pos).collect();
            line.pop();
            if buf.is_empty() {
                buf.shrink_to(CHUNK);
            }
            return Line::Got(line);
        }
        if buf.len() > MAX_LINE {
            return Line::TooLong;
        }
        scanned = buf.len();
        match r.read(&mut chunk) {
            Ok(0) | Err(_) => return Line::Eof,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// Boru tutamacı üzerinde `Read`/`Write` (tutamacı kapatmaz).
struct PipeFile(HANDLE);

impl Read for PipeFile {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut n = 0u32;
        let len = out.len().min(u32::MAX as usize) as u32;
        // SAFETY: out geçerli ve len baytlıktır; eşzamanlı (örtüşmesiz) tutamaç.
        let ok = unsafe { ReadFile(self.0, out.as_mut_ptr(), len, &mut n, null_mut()) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

impl Write for PipeFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut n = 0u32;
        let len = data.len().min(u32::MAX as usize) as u32;
        // SAFETY: data geçerli ve len baytlıktır; eşzamanlı (örtüşmesiz) tutamaç.
        let ok = unsafe { WriteFile(self.0, data.as_ptr(), len, &mut n, null_mut()) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct PipeServer {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Boruyu (ilk örnek olarak) oluşturur ve sunucu iş parçacığını başlatır. Ad başka bir
/// süreçte kullanılıyorsa hata döner.
pub fn spawn<F>(name: &str, handler: F) -> io::Result<PipeServer>
where
    F: Fn(PipeRequest) -> PipeResponse + Send + 'static,
{
    let wname: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // Yalnızca boruyu oluşturan kullanıcı (OW = sahip) ve SYSTEM bağlanabilir; başka
    // kullanıcıların bağlantısı erişim reddiyle düşer.
    let sddl: Vec<u16> = "D:P(A;;GA;;;OW)(A;;GA;;;SY)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: sddl sıfır sonlandırmalı; sd başarıda LocalAlloc ile ayrılır ve aşağıda bırakılır.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    // SAFETY: ad sıfır sonlandırmalı; sa ve sd çağrı süresince yaşar.
    let h = unsafe {
        CreateNamedPipeW(
            wname.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            CHUNK as u32,
            CHUNK as u32,
            0,
            &sa,
        )
    };
    let create_err = io::Error::last_os_error();
    // SAFETY: sd yukarıda ConvertString... ile ayrıldı; boru oluşturulduktan sonra gerekmez.
    unsafe {
        LocalFree(sd);
    }
    if h == INVALID_HANDLE_VALUE {
        return Err(create_err);
    }
    let raw = h as isize;
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let thread = std::thread::Builder::new()
        .name("apexpanel-boru".into())
        .stack_size(256 * 1024)
        .spawn(move || serve(raw as HANDLE, &stop2, handler))
        .inspect_err(|_| {
            // SAFETY: tutamaç henüz kimseye verilmedi.
            unsafe {
                CloseHandle(h);
            }
        })?;
    Ok(PipeServer {
        name: name.to_string(),
        stop,
        thread: Some(thread),
    })
}

impl PipeServer {
    /// Sunucuyu durdurur: bekleyen `ConnectNamedPipe`/`ReadFile` iptal edilir ya da kendi
    /// borusuna bağlanılarak uyandırılır.
    pub fn stop(&mut self) {
        let Some(t) = self.thread.take() else { return };
        self.stop.store(true, Ordering::SeqCst);
        for _ in 0..40 {
            if t.is_finished() {
                break;
            }
            // SAFETY: tutamaç, `t` yaşadıkça geçerlidir; iş parçacığında bekleyen G/Ç yoksa
            // çağrı yalnızca başarısız olur.
            unsafe {
                CancelSynchronousIo(t.as_raw_handle() as HANDLE);
            }
            // Bağlanmayı bekleyen sunucuyu uyandırır (meşgulse başarısız olur, sorun değil).
            let _ = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.name);
            std::thread::sleep(Duration::from_millis(50));
        }
        if t.is_finished() {
            let _ = t.join();
        }
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve<F>(h: HANDLE, stop: &AtomicBool, handler: F)
where
    F: Fn(PipeRequest) -> PipeResponse,
{
    while !stop.load(Ordering::SeqCst) {
        // SAFETY: h bu iş parçacığına aittir ve döngü bitene dek açıktır.
        let connected = unsafe {
            ConnectNamedPipe(h, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED
        };
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if connected {
            serve_client(h, &handler);
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
        // SAFETY: h geçerlidir; bağlı istemci yoksa çağrı yalnızca başarısız olur.
        unsafe {
            DisconnectNamedPipe(h);
        }
    }
    // SAFETY: h tek sahibi bu iş parçacığıdır ve burada bir kez kapatılır.
    unsafe {
        CloseHandle(h);
    }
}

fn serve_client<F>(h: HANDLE, handler: &F)
where
    F: Fn(PipeRequest) -> PipeResponse,
{
    let mut f = PipeFile(h);
    let mut buf = Vec::new();
    loop {
        let line = match read_line(&mut f, &mut buf) {
            Line::Got(l) => l,
            Line::TooLong | Line::Eof => return,
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let resp = match serde_json::from_slice::<PipeRequest>(&line) {
            Ok(req) => handler(req),
            Err(_) => PipeResponse::err(crate::i18n::pick(
                "invalid request",
                "无效的请求",
                "geçersiz istek",
            )),
        };
        let mut out = serde_json::to_vec(&resp).unwrap_or_default();
        out.push(b'\n');
        if f.write_all(&out).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::StatusData;
    use std::io::{BufRead, BufReader, Cursor};

    #[test]
    fn fragments_complete_an_existing_prefix_and_leave_following_lines_intact() {
        let mut buf = b"first\nsec".to_vec();
        let mut reader = Cursor::new(b"ond\n\nlast\npartial");
        for expected in ["first", "second", "", "last"] {
            let Line::Got(line) = read_line(&mut reader, &mut buf) else {
                panic!("expected a complete line");
            };
            assert_eq!(line, expected.as_bytes());
        }
        assert!(matches!(read_line(&mut reader, &mut buf), Line::Eof));
        assert_eq!(buf, b"partial");
    }

    #[test]
    fn fragmented_line_limit_includes_the_already_scanned_prefix() {
        for (extra, accepted) in [(0, true), (1, false)] {
            let mut buf = vec![b'x'; MAX_LINE - 1];
            let mut rest = vec![b'y'; 1 + extra];
            rest.push(b'\n');
            let result = read_line(&mut Cursor::new(rest), &mut buf);
            if accepted {
                assert!(matches!(result, Line::Got(v) if v.len() == MAX_LINE));
            } else {
                assert!(matches!(result, Line::TooLong));
            }
        }
    }

    #[test]
    fn oversized_line_rejected() {
        let mut buf = Vec::new();
        let mut r = Cursor::new(vec![b'a'; MAX_LINE + 10]);
        assert!(matches!(read_line(&mut r, &mut buf), Line::TooLong));
        // Yeni satırlı ama çok uzun satır da reddedilir.
        let mut data = vec![b'a'; MAX_LINE + 10];
        data.push(b'\n');
        let mut buf = Vec::new();
        assert!(matches!(
            read_line(&mut Cursor::new(data), &mut buf),
            Line::TooLong
        ));
        // Sınırdaki satır kabul edilir; kalan bayt sonraki satıra kalır.
        let mut data = vec![b'a'; MAX_LINE];
        data.extend_from_slice(b"\nb\n");
        let mut buf = Vec::new();
        let mut r = Cursor::new(data);
        match read_line(&mut r, &mut buf) {
            Line::Got(l) => assert_eq!(l.len(), MAX_LINE),
            _ => panic!("satır bekleniyordu"),
        }
        match read_line(&mut r, &mut buf) {
            Line::Got(l) => assert_eq!(l, b"b"),
            _ => panic!("satır bekleniyordu"),
        }
        assert!(matches!(read_line(&mut r, &mut buf), Line::Eof));
    }

    fn request(name: &str, line: &str) -> String {
        // Önceki istemci bırakılırken sunucu yeniden dinlemeye geçene dek boru meşgul olabilir.
        let mut f = (0..100)
            .find_map(|_| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(name)
                    .ok()
                    .or_else(|| {
                        std::thread::sleep(Duration::from_millis(20));
                        None
                    })
            })
            .expect("boru açılamadı");
        f.write_all(line.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
        let mut reply = String::new();
        BufReader::new(&mut f).read_line(&mut reply).unwrap();
        reply
    }

    #[test]
    fn pipe_roundtrip() {
        let name = format!(r"\\.\pipe\ApexPanel-test-{}", std::process::id());
        let mut srv = spawn(&name, |req| match req {
            PipeRequest::Status => PipeResponse::from_data(Ok(StatusData {
                connected: true,
                battery: Some(80),
                active_profile: "Varsayılan".into(),
                ..Default::default()
            })),
            _ => PipeResponse::err("beklenmeyen"),
        })
        .unwrap();

        // İkinci örnek (aynı ad) oluşturulamaz.
        assert!(spawn(&name, |_| PipeResponse::ok_empty()).is_err());

        let reply = request(&name, r#"{"cmd":"status"}"#);
        let resp: PipeResponse = serde_json::from_str(reply.trim_end()).unwrap();
        assert!(resp.ok);
        let st: StatusData = serde_json::from_value(resp.data.unwrap()).unwrap();
        assert!(st.connected);
        assert_eq!(st.battery, Some(80));
        assert_eq!(st.active_profile, "Varsayılan");

        // Bozuk istek hata döner, bağlantı sonraki istemciye açık kalır.
        let reply = request(&name, "bu json degil");
        let resp: PipeResponse = serde_json::from_str(reply.trim_end()).unwrap();
        assert!(!resp.ok);

        srv.stop();
    }

    #[test]
    fn slow_fragmented_reads_and_abrupt_client_disconnect_recover() {
        struct Trickle<'a> {
            data: &'a [u8],
            pos: usize,
            step: usize,
            fail_at: Option<usize>,
        }
        impl Read for Trickle<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.fail_at.is_some_and(|f| self.pos >= f) {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "disconnected"));
                }
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                let n = (self.data.len() - self.pos).min(self.step).min(out.len());
                out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        let mut payload = vec![b'x'; 24 * 1024];
        payload.push(b'\n');
        let mut buf = Vec::new();
        let mut ok_reader = Trickle {
            data: &payload,
            pos: 0,
            step: 37,
            fail_at: None,
        };
        match read_line(&mut ok_reader, &mut buf) {
            Line::Got(l) => assert_eq!(l.len(), 24 * 1024),
            _ => panic!("parçalı okuma tam satır döndürmeli"),
        }

        let mut broken = Trickle {
            data: b"{\"cmd\":\"status\"",
            pos: 0,
            step: 3,
            fail_at: Some(9),
        };
        buf.clear();
        assert!(matches!(read_line(&mut broken, &mut buf), Line::Eof));

        // Gerçek boruda yarıda kopan istemciden sonra sonraki istemci sorunsuz hizmet alır.
        let name = format!(r"\\.\pipe\ApexPanel-disc-{}", std::process::id());
        let mut srv = spawn(&name, |_| PipeResponse::ok_empty()).unwrap();
        {
            let mut f = (0..50)
                .find_map(|_| {
                    std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&name)
                        .ok()
                        .or_else(|| {
                            std::thread::sleep(Duration::from_millis(10));
                            None
                        })
                })
                .unwrap();
            f.write_all(b"{\"cmd\":\"sta").unwrap();
            // Yeni satır göndermeden bağlantıyı kapat.
        }
        let reply = request(&name, r#"{"cmd":"status"}"#);
        let resp: PipeResponse = serde_json::from_str(reply.trim_end()).unwrap();
        assert!(resp.ok);
        srv.stop();
    }

    #[test]
    fn neon_slow_local_pipe_ipc_latency_and_large_config_roundtrip() {
        use crate::config::{Config, GameBinding, Profile};
        use std::io::BufRead;

        let mut big = Config::default();
        for i in 0..100 {
            big.profiles.push(Profile {
                name: format!("Profil-{i:03}"),
                dpi_stages: vec![0, 800, 1200, 1600, 0, 0, 0, 0],
                xy_dpi: Some(true),
                dpi_stages_y: vec![0, 0, 1400, 0, 0, 0, 0, 0],
                stage_colors: vec![[10, 20, 30]; 4],
                stage_color_mask: Some(0b0000_0100),
                active_stage: 2,
                ..Profile::default()
            });
            big.games.push(GameBinding {
                exe: format!("game_{i:03}.exe"),
                profile: format!("Profil-{i:03}"),
            });
        }
        let mut req_bytes = serde_json::to_vec(&PipeRequest::SetConfig {
            config: Box::new(big.clone()),
        })
        .unwrap();
        req_bytes.push(b'\n');
        assert!(req_bytes.len() > 25_000 && req_bytes.len() < MAX_LINE);

        let name = format!(r"\\.\pipe\ApexPanel-slow-ipc-{}", std::process::id());
        let mut srv = spawn(&name, |req| match req {
            PipeRequest::SetConfig { config } => PipeResponse::ok(serde_json::json!({
                "config": config,
                "warnings": [],
                "config_revision": 9
            })),
            _ => PipeResponse::ok_empty(),
        })
        .unwrap();

        let mut f = (0..50)
            .find_map(|_| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&name)
                    .ok()
                    .or_else(|| {
                        std::thread::sleep(Duration::from_millis(10));
                        None
                    })
            })
            .unwrap();

        let mut samples_us = Vec::with_capacity(12);
        for _ in 0..12 {
            let t0 = std::time::Instant::now();
            for (idx, chunk) in req_bytes.chunks(512).enumerate() {
                f.write_all(chunk).unwrap();
                if idx % 16 == 0 {
                    // Simulate slow / scheduled local IPC writer bursts.
                    std::thread::yield_now();
                }
            }
            let mut line = String::new();
            let mut reader = BufReader::new(&mut f);
            reader.read_line(&mut line).unwrap();
            samples_us.push(t0.elapsed().as_micros() as u64);
            let resp: PipeResponse = serde_json::from_str(line.trim_end()).unwrap();
            assert!(resp.ok);
            assert_eq!(resp.data.unwrap()["config_revision"], 9);
        }
        samples_us.sort_unstable();
        let median_us = samples_us[samples_us.len() / 2];
        let p95_us = samples_us[(samples_us.len() * 95) / 100];
        println!(
            "MEASURED_SLOW_LOCAL_PIPE_IPC bytes={} samples={} median_us={} p95_us={}",
            req_bytes.len(),
            samples_us.len(),
            median_us,
            p95_us
        );
        srv.stop();
    }
}
