//! 크기·고친 시각 뒤채움 원천(RTMETA1). MFT 열거(`ntfs::index_volume`)는 이름·부모·속성만 주므로,
//! 색인을 연 뒤에 **폴더 목록**(`GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)`)을 폴더마다 한 번 읽어
//! 파일 참조 번호로 짝지어 채운다(`Names::meta_dirs`·`dir_path_of`·`fill_meta`).
//! 파일은 하나도 열지 않는다(내용 읽기·OneDrive 내려받기 없음). 폴더는 목록 읽기 권한으로만 연다.
use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdExtdDirectoryInfo,
    FileIdExtdDirectoryRestartInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, OPEN_EXISTING,
};

use crate::source::{EntryMeta, rec_of};

/// `FILE_ID_EXTD_DIR_INFO`에서 이름이 시작하는 위치. 8.3 짧은 이름을 주는 `FileIdBothDirectoryInfo`는
/// 항목마다 짝 이름을 더 찾아 여러 배 느려 쓰지 않는다.
const NAME_AT: usize = 88;

struct Dir(HANDLE);

impl Drop for Dir {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

impl Dir {
    /// `path`는 `C:`(볼륨 뿌리)나 `C:\a\b` 꼴. 재분석 지점은 따라가지 않는다.
    fn open(path: &str) -> io::Result<Dir> {
        let mut full = if path.starts_with("\\\\") { path.to_string() } else { format!("\\\\?\\{path}") };
        // `\\?\C:`는 볼륨 자체라 뿌리 폴더는 `\`를 붙인다.
        if full.ends_with(':') {
            full.push('\\');
        }
        let wide: Vec<u16> = full.encode_utf16().chain([0]).collect();
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(Dir(h)) }
    }

    fn rec(&self) -> io::Result<u64> {
        let mut d: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(self.0, &mut d) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(rec_of(((d.nFileIndexHigh as u64) << 32) | d.nFileIndexLow as u64))
    }
}

/// 폴더의 레코드 번호(파일 참조 번호의 아래 48비트).
pub fn dir_rec(path: &str) -> io::Result<u64> {
    Dir::open(path)?.rec()
}

/// 폴더 하나의 목록을 `out`에 더한다. `expect`가 있으면 연 폴더가 그 레코드가 아닐 때(그 사이 바뀜) 읽지 않는다.
/// `buf`는 호출 사이에 다시 쓰는 작업 공간(8바이트 정렬).
pub fn list_dir(path: &str, expect: Option<u64>, buf: &mut Vec<u64>, out: &mut Vec<EntryMeta>) -> io::Result<()> {
    let dir = Dir::open(path)?;
    if let Some(want) = expect {
        if dir.rec()? != rec_of(want) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "directory was replaced"));
        }
    }
    buf.resize(8 * 1024, 0);
    let bytes = buf.len() * 8;
    let mut class = FileIdExtdDirectoryRestartInfo;
    loop {
        let ok = unsafe { GetFileInformationByHandleEx(dir.0, class, buf.as_mut_ptr() as *mut c_void, bytes as u32) };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error().map(|c| c as u32) {
                Some(ERROR_NO_MORE_FILES) => Ok(()),
                Some(ERROR_FILE_NOT_FOUND) if class == FileIdExtdDirectoryRestartInfo => Ok(()),
                _ => Err(e),
            };
        }
        // SAFETY: u64 배열을 같은 길이의 바이트로 본다.
        let view = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, bytes) };
        let sound = parse_dir_info(view, |m, name| {
            let dot = name == [b'.' as u16] || name == [b'.' as u16, b'.' as u16];
            if !dot {
                out.push(m);
            }
        });
        if !sound {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "malformed directory listing"));
        }
        class = FileIdExtdDirectoryInfo;
    }
}

/// `FILE_ID_EXTD_DIR_INFO` 사슬을 읽는다. 길이·위치가 맞지 않으면 거기서 멈추고 false.
pub fn parse_dir_info(mut b: &[u8], mut f: impl FnMut(EntryMeta, &[u16])) -> bool {
    let mut name: Vec<u16> = Vec::new();
    loop {
        if b.len() < NAME_AT {
            return false;
        }
        let u32at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let next = u32at(0) as usize;
        let len = u32at(60) as usize;
        if len % 2 != 0 || len > b.len() - NAME_AT {
            return false;
        }
        if next != 0 && (next % 8 != 0 || next < NAME_AT + len || next >= b.len()) {
            return false;
        }
        name.clear();
        name.extend(b[NAME_AT..NAME_AT + len].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
        let meta = EntryMeta { rec: rec_of(u64at(72)), attrs: u32at(56), size: u64at(40), mtime: u64at(24) as i64 };
        f(meta, &name);
        if next == 0 {
            return true;
        }
        b = &b[next..];
    }
}
