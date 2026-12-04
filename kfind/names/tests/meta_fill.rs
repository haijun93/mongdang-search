//! RTMETA1: 이름만 든 색인(MFT 열거와 같은 꼴)에 폴더 목록으로 크기·고친 시각을 뒤채운다.
//! 임시 폴더의 합성 파일만 쓴다. 레코드 번호는 실제 NTFS 파일 참조 번호를 쓴다(관리자 권한 불필요).
#![cfg(windows)]
use kfind_names::meta::{dir_rec, list_dir, parse_dir_info};
use kfind_names::query::{hits, search};
use kfind_names::source::attr;
use kfind_names::{Builder, EntryMeta, Names, Options, Sort, parse};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// 파일 참조 번호의 아래 48비트(시험의 정답: 제품 코드가 아니라 Win32를 직접 부른다).
fn file_rec(p: &Path) -> u64 {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let f = std::fs::OpenOptions::new().access_mode(0x80).open(p).unwrap();
    let mut d: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    assert_ne!(unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut d) }, 0);
    (((d.nFileIndexHigh as u64) << 32) | d.nFileIndexLow as u64) & 0x0000_FFFF_FFFF_FFFF
}

/// MFT 열거처럼 이름·속성만 넣는다.
fn names_only(root: &Path) -> Names {
    let root_text = root.to_str().unwrap();
    let mut b = Builder::new();
    let root_rec = dir_rec(root_text).unwrap();
    let vol = b.add_volume(root_text, root_rec);
    let mut stack = vec![(root.to_path_buf(), root_rec)];
    while let Some((path, rec)) = stack.pop() {
        for e in std::fs::read_dir(&path).unwrap() {
            let e = e.unwrap();
            let name = e.file_name().into_string().unwrap();
            let p = e.path();
            let is_dir = e.file_type().unwrap().is_dir();
            let r = if is_dir { dir_rec(p.to_str().unwrap()).unwrap() } else { file_rec(&p) };
            b.push(vol, r, rec, &name, if is_dir { attr::DIRECTORY } else { 0x20 });
            if is_dir {
                stack.push((p, r));
            }
        }
    }
    b.finish()
}

fn fill_all(n: &mut Names) -> usize {
    let mut buf = Vec::new();
    let mut filled = 0;
    for rec in n.meta_dirs(0) {
        let path = n.dir_path_of(0, rec).unwrap();
        let mut items = Vec::new();
        list_dir(&path, Some(rec), &mut buf, &mut items).unwrap();
        filled += n.fill_meta(0, rec, &items);
    }
    filled
}

fn meta_of(n: &Names, text: &str) -> (Option<u64>, Option<i64>) {
    let v = n.view();
    let r = search(&v, &parse(text), &Options::default()).unwrap();
    assert_eq!(r.total, 1, "{text}");
    let h = &hits(&v, &r.top)[0];
    (h.size, h.mtime)
}

fn filetime(p: &Path) -> i64 {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).unwrap().last_write_time() as i64
}

fn tree() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let deep = t.path().join("업무").join("2026 하반기");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::create_dir(t.path().join("빈폴더")).unwrap();
    std::fs::write(deep.join("합성_큰파일.bin"), vec![0u8; 9000]).unwrap();
    std::fs::write(deep.join("합성_작은파일.txt"), vec![0u8; 3]).unwrap();
    std::fs::write(t.path().join("업무").join("합성_빈파일.hwp"), b"").unwrap();
    std::fs::write(t.path().join("합성_뿌리파일.pdf"), vec![0u8; 77]).unwrap();
    // 목록 한 번에 다 담기지 않는 폴더.
    let many = t.path().join("많음");
    std::fs::create_dir(&many).unwrap();
    for i in 0..1500 {
        std::fs::write(many.join(format!("여러항목_아주_긴_이름을_붙인_합성_자료_{i:05}.dat")), b"ab").unwrap();
    }
    t
}

#[test]
fn names_are_searchable_before_and_sizes_after_backfill() {
    let t = tree();
    let r = t.path();
    let mut n = names_only(r);
    assert_eq!(meta_of(&n, "합성_큰파일"), (None, None));
    // 다른 프로세스가 배타로 쥔 파일도 목록으로 읽는다(파일을 열지 않는다).
    let big = r.join("업무").join("2026 하반기").join("합성_큰파일.bin");
    let _exclusive = std::fs::OpenOptions::new().read(true).share_mode(0).open(&big).unwrap();
    let filled = fill_all(&mut n);
    // 폴더 4 + 파일 4 + 여러 항목 1500
    assert_eq!(filled, 1508);
    assert_eq!(meta_of(&n, "합성_큰파일").0, Some(9000));
    assert_eq!(meta_of(&n, "합성_작은파일").0, Some(3));
    assert_eq!(meta_of(&n, "합성_빈파일").0, Some(0));
    let root_file = r.join("합성_뿌리파일.pdf");
    assert_eq!(meta_of(&n, "합성_뿌리파일"), (Some(77), Some(filetime(&root_file))));
    assert_eq!(meta_of(&n, "여러항목 01499").0, Some(2));
    // 폴더는 크기를 모름, 고친 시각은 있음.
    let (size, mtime) = meta_of(&n, "빈폴더");
    assert!(size.is_none() && mtime.is_some());
    let v = n.view();
    let got = search(&v, &parse("합성 file:"), &Options { limit: 2000, sort: Sort::Size, ..Default::default() }).unwrap();
    let order: Vec<&str> = got.top.iter().map(|&i| v.name_of(i)).filter(|s| s.starts_with("합성")).collect();
    assert_eq!(order, ["합성_큰파일.bin", "합성_뿌리파일.pdf", "합성_작은파일.txt", "합성_빈파일.hwp"]);
    // 다시 채워도 바뀌는 것이 없다.
    assert_eq!(fill_all(&mut n), 0);
    // 덧붙임·다시 만들기 뒤에도 남는다.
    assert_eq!(meta_of(&n.compact(), "합성_큰파일").0, Some(9000));
}

#[test]
fn fill_never_overwrites_known_values_and_checks_parent() {
    let mut b = Builder::new();
    let vol = b.add_volume("C:", 5);
    b.push(vol, 10, 5, "a", attr::DIRECTORY);
    b.push(vol, 11, 10, "preset.txt", 0x20);
    b.push(vol, 12, 10, "unknown.txt", 0x20);
    b.push(vol, 13, 5, "elsewhere.txt", 0x20);
    b.push(vol, 20, 5, "cloud", attr::DIRECTORY | 0x0040_0000);
    b.push(vol, 21, 20, "online.txt", 0x20);
    b.push(vol, 30, 5, "leaf", attr::DIRECTORY);
    let mut n = b.finish();
    // 온라인 전용 표지 폴더와 자식 없는 폴더는 목록을 열지 않는다.
    let mut dirs = n.meta_dirs(vol);
    dirs.sort();
    assert_eq!(dirs, [5, 10]);
    assert_eq!(n.dir_path_of(vol, 5).as_deref(), Some("C:"));
    assert_eq!(n.dir_path_of(vol, 10).as_deref(), Some("C:\\a"));
    assert_eq!(n.dir_path_of(vol, 11), None, "폴더가 아니다");
    assert_eq!(n.dir_path_of(vol, 999), None);
    // USN이 먼저 새 값을 적었다 → 오래된 목록 값이 덮지 않는다.
    n.upsert_meta(vol, 11, 10, "preset.txt", 0x20, Some(500), Some(900));
    let e = |rec, size| EntryMeta { rec, attrs: 0x20, size, mtime: 100 };
    let filled = n.fill_meta(vol, 10, &[e(11, 1), e(12, 2), e(13, 3), e(999_999, 4), e(5, 5)]);
    assert_eq!(filled, 1);
    assert_eq!(meta_of(&n, "preset"), (Some(500), Some(900)));
    assert_eq!(meta_of(&n, "unknown"), (Some(2), Some(100)));
    assert_eq!(meta_of(&n, "elsewhere"), (None, None));
    assert_eq!(n.fill_meta(7, 10, &[e(12, 2)]), 0);
    // 지운 항목은 채우지 않는다.
    n.remove(vol, 13);
    assert_eq!(n.fill_meta(vol, 5, &[e(13, 3)]), 0);
}

#[test]
fn replaced_directory_is_not_read_as_the_old_one() {
    let t = tree();
    let p = t.path().join("업무");
    let mut out = Vec::new();
    let wrong = dir_rec(p.to_str().unwrap()).unwrap() + 1;
    assert!(list_dir(p.to_str().unwrap(), Some(wrong), &mut Vec::new(), &mut out).is_err());
    assert!(out.is_empty());
    assert!(list_dir(t.path().join("없음").to_str().unwrap(), None, &mut Vec::new(), &mut out).is_err());
}

/// FILE_ID_EXTD_DIR_INFO 한 개(파일 ID는 128비트의 아래 64비트가 NTFS 참조 번호).
fn info(next: u32, name: &str, size: u64, id: u64) -> Vec<u8> {
    let nm: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let mut r = vec![0u8; (88 + nm.len()).div_ceil(8) * 8];
    r[0..4].copy_from_slice(&next.to_le_bytes());
    r[24..32].copy_from_slice(&7i64.to_le_bytes());
    r[40..48].copy_from_slice(&size.to_le_bytes());
    r[60..64].copy_from_slice(&(nm.len() as u32).to_le_bytes());
    r[72..80].copy_from_slice(&id.to_le_bytes());
    r[88..88 + nm.len()].copy_from_slice(&nm);
    r
}

#[test]
fn listing_buffer_parser_is_bounds_checked() {
    let mut first = info(0, "a.txt", 11, 0x0005_0000_0000_0010);
    let len = first.len() as u32;
    first[0..4].copy_from_slice(&len.to_le_bytes());
    let mut b = first.clone();
    b.extend(info(0, "b", 22, 0x11));
    let collect = |b: &[u8]| {
        let mut got = Vec::new();
        let ok = parse_dir_info(b, |m, name| got.push((m.rec, m.size, m.mtime, String::from_utf16_lossy(name))));
        (ok, got)
    };
    let (ok, got) = collect(&b);
    assert!(ok);
    assert_eq!(got, [(0x10, 11, 7, "a.txt".to_string()), (0x11, 22, 7, "b".to_string())]);
    // 어디서 잘려도 넘어 읽지 않는다.
    for cut in 0..b.len() {
        collect(&b[..cut]);
    }
    // 이름 길이·다음 위치가 거짓이면 실패로 알린다.
    for (at, value) in [(60, u32::MAX), (60, 4000), (60, 3), (0, 8), (0, u32::MAX), (0, 93)] {
        let mut bad = b.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        assert!(!collect(&bad).0, "offset {at} value {value}");
    }
    // 무작위 훼손: 멈추지 않거나 넘어 읽지 않는다.
    let mut state = 0x1234_5678u32;
    for _ in 0..20_000 {
        let mut bad = b.clone();
        for _ in 0..4 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let at = state as usize % bad.len();
            bad[at] = (state >> 24) as u8;
        }
        collect(&bad);
    }
}
