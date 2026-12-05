//! MONGSPLIT3: 이진 문서(HWP·PDF) 추출을 자식 프로세스로 떼어 낸다(`docs/ARCHITECTURE.md` §4.6).
//!
//! 복잡한 이진 형식의 해석기 결함(무한 반복·패닉·메모리 폭주)이 색인 서비스·앱을 멈추지 않게 한다.
//!
//! - 자식: `mongdang-index.exe --extract`([`serve`]). 시작하자마자 자기 무결성 수준을 **낮음**으로 내린다(쓰기 권한이
//!   거의 없는 프로세스: 문서는 읽을 수 있으나 사용자 폴더에 쓸 수 없음). 표준 입력 한 줄 = 요청(경로·상한),
//!   표준 출력 = 응답(`OK n` + 문단 n 줄, 또는 `ERR 상태 이름 자세히`). 요청 사이에는 입력을 기다리며 쉰다(CPU 0%).
//! - 부모: [`Extractor`]. 자식을 작업 개체(Job Object)에 넣어 메모리(기본 256MB)·프로세스 수(1)를 묶고, 부모가 닫히면
//!   자식도 끝나게 한다(`KILL_ON_JOB_CLOSE`). 응답을 `상한 시간 + 3초` 기다리고 넘으면 자식을 끝내고 '시간 초과'.
//!   자식이 죽으면(패닉·메모리 상한·결함) 그 문서만 건너뛰고(이유: 멈춤·너무 큼) 다음 문서에서 새 자식을 띄운다.
//!   쉴 때는 [`Extractor::close`] 로 자식을 끝내 상주 프로세스를 남기지 않는다.
use crate::{Error, Limits, Para, Result};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

/// 자식 프로세스 메모리 상한(작업 개체).
pub const CHILD_MEMORY: usize = 256 << 20;
/// 응답 기다림 = 문서 시간 상한 + 이만큼.
const GRACE: Duration = Duration::from_secs(3);
/// 자식 실행 인자.
pub const EXTRACT_ARG: &str = "--extract";

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

/// 자식 프로세스 본체: 요청을 읽어 답한다. 표준 입력이 닫히면 0 으로 끝난다.
pub fn serve() -> i32 {
    lower_integrity();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let mut parts = line.split('\t');
        let path = PathBuf::from(parts.next().unwrap_or(""));
        let max_total = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(crate::MAX_TOTAL_BYTES);
        let time_ms = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(30_000);
        let limits = Limits { max_total_bytes: max_total, time: Duration::from_millis(time_ms), ..Limits::default() };
        #[cfg(debug_assertions)]
        fault(&path);
        let r = std::panic::catch_unwind(|| crate::extract_path(&path, &limits))
            .unwrap_or_else(|_| Err(Error::Crashed("해석기 패닉".into())));
        let ok = match r {
            Ok(paras) => {
                let mut ok = writeln!(out, "OK\t{}", paras.len()).is_ok();
                for p in &paras {
                    ok &= writeln!(out, "{}\t{}\t{}\t{}", p.p, p.lv, p.loc.as_deref().map(clean).unwrap_or_default(), clean(&p.t)).is_ok();
                }
                ok
            }
            Err(e) => writeln!(out, "ERR\t{}\t{}", e.code(), clean(&e.to_string())).is_ok(),
        };
        if !ok || out.flush().is_err() {
            return 2;
        }
    }
    0
}

/// 시험용 결함 흉내(디버그 빌드에서만): 환경 변수 `MONGDANG_EXTRACT_FAULT=표지=종류[;표지=종류…]`, 경로에 표지가 있으면
/// `panic`·`abort`·`hang`·`oom`. MONGSPLIT4 격리 확인용: `write`(문서 옆에 `.written` 파일 쓰기를 시도, 낮은 무결성이면
/// 보통 수준 폴더에 쓰지 못해야 함), `spawn`(프로세스 띄우기를 시도, 작업 개체 프로세스 1개 제한이면 실패해야 함 — 성공하면
/// 패닉으로 알린다).
#[cfg(debug_assertions)]
fn fault(path: &Path) {
    let Ok(v) = std::env::var("MONGDANG_EXTRACT_FAULT") else { return };
    let p = path.to_string_lossy();
    let Some(kind) = v.split(';').filter_map(|x| x.split_once('=')).find(|(m, _)| !m.is_empty() && p.contains(m)).map(|(_, k)| k) else {
        return;
    };
    match kind {
        "panic" => panic!("시험용 패닉"),
        "abort" => std::process::abort(),
        "hang" => loop {
            std::thread::sleep(Duration::from_secs(1));
        },
        "oom" => {
            let mut keep: Vec<Vec<u8>> = Vec::new();
            loop {
                let mut v = vec![0u8; 16 << 20];
                v[0] = 1;
                let last = v.len() - 1;
                v[last] = 1;
                keep.push(v);
            }
        }
        "write" => {
            let _ = std::fs::write(path.with_extension("written"), b"x");
        }
        "spawn" => {
            if let Ok(mut c) = std::process::Command::new(std::env::current_exe().unwrap_or_default())
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                let _ = c.kill();
                panic!("자식이 프로세스를 띄웠다(작업 개체 제한이 걸리지 않음)");
            }
        }
        _ => {}
    }
}

/// 자기 프로세스 무결성 수준을 낮음(S-1-16-4096)으로 내린다. 실패해도 계속한다(작업 개체 제한은 그대로).
#[cfg(windows)]
fn lower_integrity() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        AllocateAndInitializeSid, FreeSid, PSID, SID_AND_ATTRIBUTES, SID_IDENTIFIER_AUTHORITY, SetTokenInformation,
        TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT | TOKEN_QUERY, &mut token) == 0 {
            return;
        }
        let authority = SID_IDENTIFIER_AUTHORITY { Value: [0, 0, 0, 0, 0, 16] };
        let mut sid: PSID = std::ptr::null_mut();
        if AllocateAndInitializeSid(&authority, 1, 0x1000, 0, 0, 0, 0, 0, 0, 0, &mut sid) != 0 {
            let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0x20 /* SE_GROUP_INTEGRITY */ } };
            SetTokenInformation(token, TokenIntegrityLevel, &label as *const _ as *const _, std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32);
            FreeSid(sid);
        }
        CloseHandle(token);
    }
}

#[cfg(not(windows))]
fn lower_integrity() {}

/// 지금 프로세스의 무결성 수준 RID(시험용: 낮음 0x1000, 보통 0x2000).
#[cfg(windows)]
pub fn integrity_rid() -> Option<u32> {
    process_integrity_rid(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })
}

/// 프로세스 핸들의 토큰 무결성 수준 RID.
#[cfg(windows)]
fn process_integrity_rid(process: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut buf = vec![0u64; 16];
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenIntegrityLevel, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let n = *GetSidSubAuthorityCount(label.Label.Sid);
        Some(*GetSidSubAuthority(label.Label.Sid, u32::from(n) - 1))
    }
}

/// MONGSPLIT4: 부모가 자식의 토큰·작업 개체를 직접 읽어 본 격리 상태(시험·진단용).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sandbox {
    /// 자식 토큰의 무결성 수준 RID(낮음 0x1000).
    pub integrity_rid: Option<u32>,
    /// 자식이 우리 작업 개체 안에 있는가.
    pub in_job: bool,
    /// 작업 개체의 프로세스 메모리 상한(바이트, 걸리지 않았으면 0).
    pub memory_limit: usize,
    /// 작업 개체의 동시 프로세스 수 상한(걸리지 않았으면 0).
    pub active_process_limit: u32,
    /// 작업 개체를 닫으면 자식이 끝나는가.
    pub kill_on_close: bool,
    /// 처리 안 된 예외에서 오류 창 없이 바로 끝나는가.
    pub die_on_unhandled_exception: bool,
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    reader: Option<std::thread::JoinHandle<()>>,
    /// 표준 오류의 마지막 4KB(메모리 할당 실패 알림을 알아보려고).
    err_tail: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    err_reader: Option<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    job: isize,
}

/// 부모 쪽: 자식 추출 프로세스 하나를 필요할 때 띄워 쓴다.
pub struct Extractor {
    exe: PathBuf,
    proc: Option<Proc>,
    memory: usize,
    /// 띄운 자식 수(측정·시험용).
    pub spawned: u64,
    /// 비정상으로 끝난 자식 수.
    pub crashes: u64,
}

impl Extractor {
    /// `exe` 는 `--extract` 를 아는 실행 파일(`mongdang-index.exe`).
    pub fn new(exe: PathBuf) -> Self {
        Extractor { exe, proc: None, memory: CHILD_MEMORY, spawned: 0, crashes: 0 }
    }

    /// 메모리 상한을 바꾼다(시험용).
    pub fn with_memory_limit(mut self, bytes: usize) -> Self {
        self.memory = bytes;
        self
    }

    pub fn exe(&self) -> &Path {
        &self.exe
    }

    /// 자식이 살아 있는가.
    pub fn running(&self) -> bool {
        self.proc.is_some()
    }

    /// 자식 프로세스 ID(시험용).
    pub fn child_pid(&self) -> Option<u32> {
        self.proc.as_ref().map(|p| p.child.id())
    }

    /// 살아 있는 자식의 실제 격리 상태(자식 토큰과 작업 개체를 부모 쪽에서 읽음). 자식이 없으면 None.
    #[cfg(windows)]
    pub fn sandbox(&self) -> Option<Sandbox> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        };
        let p = self.proc.as_ref()?;
        let handle = p.child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        unsafe {
            let mut in_job = 0;
            IsProcessInJob(handle, p.job as _, &mut in_job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            let ok = p.job != 0
                && QueryInformationJobObject(
                    p.job as _,
                    JobObjectExtendedLimitInformation,
                    &mut info as *mut _ as *mut _,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                ) != 0;
            let flags = if ok { info.BasicLimitInformation.LimitFlags } else { 0 };
            Some(Sandbox {
                integrity_rid: process_integrity_rid(handle),
                in_job: in_job != 0,
                memory_limit: if flags & JOB_OBJECT_LIMIT_PROCESS_MEMORY != 0 { info.ProcessMemoryLimit } else { 0 },
                active_process_limit: if flags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0 { info.BasicLimitInformation.ActiveProcessLimit } else { 0 },
                kill_on_close: flags & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE != 0,
                die_on_unhandled_exception: flags & JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION != 0,
            })
        }
    }

    fn spawn(&mut self) -> Result<()> {
        let mut cmd = Command::new(&self.exe);
        cmd.arg(EXTRACT_ARG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        let mut child = cmd.spawn().map_err(|e| Error::Crashed(format!("추출 프로세스를 띄우지 못함: {e}")))?;
        #[cfg(windows)]
        let job = match job_for(&child, self.memory) {
            Ok(j) => j,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let stdin = child.stdin.take().ok_or_else(|| Error::Crashed("stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| Error::Crashed("stdout".into()))?;
        let stderr = child.stderr.take().ok_or_else(|| Error::Crashed("stderr".into()))?;
        let err_tail = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let tail2 = err_tail.clone();
        let err_reader = std::thread::Builder::new()
            .name("extract-stderr".into())
            .spawn(move || {
                let mut stderr = stderr;
                let mut buf = [0u8; 1024];
                while let Ok(n) = std::io::Read::read(&mut stderr, &mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut t) = tail2.lock() {
                        t.extend_from_slice(&buf[..n]);
                        let excess = t.len().saturating_sub(4096);
                        t.drain(..excess);
                    }
                }
            })
            .ok();
        let (tx, rx) = channel();
        let reader = std::thread::Builder::new()
            .name("extract-reader".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
            .ok();
        self.spawned += 1;
        self.proc = Some(Proc {
            child,
            stdin,
            rx,
            reader,
            err_tail,
            err_reader,
            #[cfg(windows)]
            job,
        });
        Ok(())
    }

    /// 문서 하나를 자식에서 읽는다.
    pub fn extract(&mut self, path: &Path, limits: &Limits) -> Result<Vec<Para>> {
        let p = path.to_string_lossy();
        if p.contains(['\n', '\r', '\t']) {
            return Err(Error::NotDocument("경로에 제어 문자"));
        }
        if self.proc.is_none() {
            self.spawn()?;
        }
        let wait = limits.time + GRACE;
        let proc = self.proc.as_mut().unwrap();
        let sent = writeln!(proc.stdin, "{p}\t{}\t{}", limits.max_total_bytes, limits.time.as_millis()).and_then(|_| proc.stdin.flush());
        if sent.is_err() {
            return Err(self.died());
        }
        let head = match proc.rx.recv_timeout(wait) {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => {
                self.kill();
                return Err(Error::Timeout);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(self.died()),
        };
        let mut f = head.split('\t');
        match f.next() {
            Some("OK") => {
                let n: usize = f.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut paras = Vec::with_capacity(n.min(1 << 16));
                for _ in 0..n {
                    let line = match proc.rx.recv_timeout(wait) {
                        Ok(l) => l,
                        Err(RecvTimeoutError::Timeout) => {
                            self.kill();
                            return Err(Error::Timeout);
                        }
                        Err(RecvTimeoutError::Disconnected) => return Err(self.died()),
                    };
                    let mut c = line.splitn(4, '\t');
                    let (Some(pn), Some(lv), Some(loc), Some(t)) = (c.next(), c.next(), c.next(), c.next()) else {
                        self.kill();
                        return Err(Error::Crashed("응답 꼴이 틀림".into()));
                    };
                    paras.push(Para {
                        p: pn.parse().unwrap_or(0),
                        lv: lv.parse().unwrap_or(crate::BODY_LEVEL),
                        t: t.to_owned(),
                        loc: (!loc.is_empty()).then(|| loc.to_owned()),
                    });
                }
                Ok(paras)
            }
            Some("ERR") => {
                let code = f.next().unwrap_or("");
                let detail = f.next().unwrap_or("");
                Err(Error::from_code(code, detail))
            }
            _ => {
                self.kill();
                Err(Error::Crashed("응답 꼴이 틀림".into()))
            }
        }
    }

    /// 자식이 죽었다: 메모리 상한 때문이면 '너무 큼', 아니면 '멈춤'.
    fn died(&mut self) -> Error {
        self.crashes += 1;
        let Some(mut p) = self.proc.take() else { return Error::Crashed("없음".into()) };
        let status = p.child.wait().ok();
        #[cfg(windows)]
        let peak = peak_memory(p.job);
        #[cfg(not(windows))]
        let peak = 0usize;
        finish(&mut p);
        let oom_note = p.err_tail.lock().map(|t| String::from_utf8_lossy(&t).contains("memory allocation of")).unwrap_or(false);
        // 상한 근처에서 큰 할당이 실패하면 최고 사용량이 상한보다 조금 낮다.
        if oom_note || peak + (64 << 20) >= self.memory {
            return Error::TooLarge("메모리");
        }
        Error::Crashed(format!("종료 코드 {:#x}", status.and_then(|s| s.code()).unwrap_or(-1) as u32))
    }

    /// 자식을 바로 끝낸다(시간 초과).
    fn kill(&mut self) {
        if let Some(mut p) = self.proc.take() {
            self.crashes += 1;
            let _ = p.child.kill();
            let _ = p.child.wait();
            finish(&mut p);
        }
    }

    /// 쉴 때: 입력을 닫아 자식이 스스로 끝나게 한다(1초 안에 안 끝나면 끝낸다).
    pub fn close(&mut self) {
        let Some(p) = self.proc.take() else { return };
        let Proc { mut child, stdin, rx, reader, err_reader, #[cfg(windows)] job, .. } = p;
        drop(stdin);
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        drop(rx);
        for r in [reader, err_reader].into_iter().flatten() {
            let _ = r.join();
        }
        #[cfg(windows)]
        close_job(job);
    }
}

impl Drop for Extractor {
    fn drop(&mut self) {
        self.close();
    }
}

fn finish(p: &mut Proc) {
    for r in [p.reader.take(), p.err_reader.take()].into_iter().flatten() {
        let _ = r.join();
    }
    #[cfg(windows)]
    {
        close_job(p.job);
        p.job = 0;
    }
}

#[cfg(windows)]
fn close_job(job: isize) {
    if job != 0 {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(job as _) };
    }
}

/// 작업 개체를 만들어 자식을 넣는다: 프로세스 메모리 상한, 프로세스 1개, 부모가 닫으면 끝냄, 처리 안 된 예외는 바로 끝냄.
#[cfg(windows)]
fn job_for(child: &Child, memory: usize) -> Result<isize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(Error::Crashed("작업 개체를 만들지 못함".into()));
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
        info.ProcessMemoryLimit = memory;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(job, child.as_raw_handle() as _) != 0;
        if !ok {
            windows_sys::Win32::Foundation::CloseHandle(job);
            return Err(Error::Crashed("작업 개체 제한을 걸지 못함".into()));
        }
        Ok(job as isize)
    }
}

#[cfg(windows)]
fn peak_memory(job: isize) -> usize {
    use windows_sys::Win32::System::JobObjects::{JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, QueryInformationJobObject};
    if job == 0 {
        return 0;
    }
    unsafe {
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        let ok = QueryInformationJobObject(
            job as _,
            JobObjectExtendedLimitInformation,
            &mut info as *mut _ as *mut _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        );
        if ok == 0 { 0 } else { info.PeakProcessMemoryUsed }
    }
}
