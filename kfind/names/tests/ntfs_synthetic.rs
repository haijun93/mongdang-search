//! MONGSPLIT5: NTFS 직접 색인 경로 중 장치 없이 시험할 수 있는 부분을 합성 바이트로 시험한다(가상 디스크·실제 볼륨 없음).
//! - MFT 열거(`FSCTL_ENUM_USN_DATA` 출력 덩어리) → `enum_loop` → `push_enum_record` → `Builder` → 경로·검색.
//! - USN 변경 기록(`FSCTL_READ_USN_JOURNAL` 출력) → `decode_usn_output` → `Names::apply`: 만들기·이름 바꾸기 짝·폴더
//!   옮기기(아래 경로가 따라감)·지우기·같은 레코드 번호 다시 쓰기(순번만 다름).
//! - 악성·깨진 출력: 길이 거짓말·이름 위치 밖·홀수 이름 길이·모르는 판·무작위 바이트, 앞으로 가지 않는 열거.
use kfind_names::ntfs::{ROOT_REC, decode_usn_output, enum_loop, parse_records, push_enum_record};
use kfind_names::source::{ChangeKind, attr, reason};
use kfind_names::{Builder, Error, Names, Options, Searcher, parse};

/// USN_RECORD_V2 한 개(8바이트 맞춤).
fn rec_v2(frn: u64, parent: u64, usn: i64, why: u32, attrs: u32, name: &[u16]) -> Vec<u8> {
    let nm: Vec<u8> = name.iter().flat_map(|c| c.to_le_bytes()).collect();
    let len = (60 + nm.len()).div_ceil(8) * 8;
    let mut r = vec![0u8; len];
    r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
    r[4..6].copy_from_slice(&2u16.to_le_bytes());
    r[8..16].copy_from_slice(&frn.to_le_bytes());
    r[16..24].copy_from_slice(&parent.to_le_bytes());
    r[24..32].copy_from_slice(&usn.to_le_bytes());
    r[32..40].copy_from_slice(&(133_000_000_000_000_000i64 + usn).to_le_bytes());
    r[40..44].copy_from_slice(&why.to_le_bytes());
    r[52..56].copy_from_slice(&attrs.to_le_bytes());
    r[56..58].copy_from_slice(&(nm.len() as u16).to_le_bytes());
    r[58..60].copy_from_slice(&60u16.to_le_bytes());
    r[60..60 + nm.len()].copy_from_slice(&nm);
    r
}

/// USN_RECORD_V3(128비트 파일 참조 번호, 아래 64비트만 씀).
fn rec_v3(frn: u64, parent: u64, usn: i64, why: u32, attrs: u32, name: &str) -> Vec<u8> {
    let nm: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let len = (76 + nm.len()).div_ceil(8) * 8;
    let mut r = vec![0u8; len];
    r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
    r[4..6].copy_from_slice(&3u16.to_le_bytes());
    r[8..16].copy_from_slice(&frn.to_le_bytes());
    r[24..32].copy_from_slice(&parent.to_le_bytes());
    r[40..48].copy_from_slice(&usn.to_le_bytes());
    r[48..56].copy_from_slice(&(133_000_000_000_000_000i64 + usn).to_le_bytes());
    r[56..60].copy_from_slice(&why.to_le_bytes());
    r[68..72].copy_from_slice(&attrs.to_le_bytes());
    r[72..74].copy_from_slice(&(nm.len() as u16).to_le_bytes());
    r[74..76].copy_from_slice(&76u16.to_le_bytes());
    r[76..76 + nm.len()].copy_from_slice(&nm);
    r
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// 파일 참조 번호: 순번(위 16비트) + 레코드 번호(아래 48비트).
fn frn(seq: u16, rec: u64) -> u64 {
    ((seq as u64) << 48) | rec
}

/// 열거 출력 덩어리: 다음 시작 번호 + 기록들.
fn chunk(next: u64, recs: &[Vec<u8>]) -> Vec<u8> {
    let mut out = next.to_le_bytes().to_vec();
    for r in recs {
        out.extend_from_slice(r);
    }
    out
}

const DIR: u32 = attr::DIRECTORY;
const FILE: u32 = 0x20;

/// 합성 MFT: 자식이 부모보다 먼저 오는 덩어리 포함, 순번 붙은 부모 참조, 고아 항목, 시스템 메타 폴더, 긴 이름, 짝 없는 대리 글자.
fn synthetic_mft() -> Vec<Vec<u8>> {
    let long: String = "가".repeat(255);
    let mut bad_name = w("깨진");
    bad_name.push(0xD800); // 짝 없는 대리 글자
    bad_name.extend(w(".txt"));
    vec![
        chunk(0x300, &[
            rec_v2(frn(3, 0x210), frn(2, 0x200), 0, 0, FILE, &w("예산 계획.hwpx")),
            rec_v2(frn(1, 0x100), frn(5, ROOT_REC), 0, 0, DIR, &w("문서")),
            rec_v2(frn(1, 0x0B), frn(5, ROOT_REC), 0, 0, DIR | attr::HIDDEN | attr::SYSTEM, &w("$Extend")),
        ]),
        chunk(0x500, &[
            rec_v3(frn(2, 0x200), frn(1, 0x100), 0, 0, DIR, "보고서"),
            rec_v2(frn(1, 0x220), frn(2, 0x200), 0, 0, FILE, &w(&format!("{long}.txt"))),
            rec_v2(frn(1, 0x230), frn(9, 0x9999), 0, 0, FILE, &w("고아 파일.txt")),
            rec_v2(frn(1, 0x0C), frn(1, 0x0B), 0, 0, FILE | attr::HIDDEN | attr::SYSTEM, &w("$UsnJrnl")),
        ]),
        chunk(0x600, &[rec_v2(frn(1, 0x300), frn(1, 0x100), 0, 0, FILE, &w("회의록.txt")), rec_v2(frn(1, 0x310), frn(1, 0x100), 0, 0, FILE, &bad_name)]),
    ]
}

fn build(chunks: Vec<Vec<u8>>) -> (Names, usize) {
    let mut b = Builder::new();
    let vol = b.add_volume("X:", ROOT_REC);
    let mut s = String::new();
    let mut it = chunks.into_iter();
    let mut starts = Vec::new();
    let n = enum_loop(
        |start| {
            starts.push(start);
            Ok(it.next())
        },
        &mut |f, p, name, a| push_enum_record(&mut b, vol, &mut s, f, p, name, a),
    )
    .unwrap();
    assert_eq!(starts, [0, 0x300, 0x500, 0x600], "다음 시작 번호를 따라간다");
    (b.finish(), n)
}

fn paths(n: &Names, q: &str, hidden: bool) -> Vec<String> {
    let v = n.view();
    let opts = Options { limit: 100, hidden, ..Default::default() };
    let r = Searcher::new().search(&v, n.generation(), &parse(q), &opts).unwrap();
    let mut out: Vec<String> = r.top.iter().map(|&i| v.full_path(i)).collect();
    out.sort();
    out
}

#[test]
fn mft_enumeration_builds_paths_from_synthetic_chunks() {
    let (n, count) = build(synthetic_mft());
    assert_eq!(count, 9);
    assert_eq!(paths(&n, "예산", true), [r"X:\문서\보고서\예산 계획.hwpx"]);
    assert_eq!(paths(&n, "회의록", true), [r"X:\문서\회의록.txt"]);
    // 부모가 열거에 없으면 뿌리 아래.
    assert_eq!(paths(&n, "고아", true), [r"X:\고아 파일.txt"]);
    // 긴 이름·짝 없는 대리 글자(대체 글자).
    assert_eq!(paths(&n, &"가".repeat(20), true).len(), 1);
    assert_eq!(paths(&n, "깨진", true), [format!(r"X:\문서\깨진{}.txt", '\u{FFFD}')]);
    // 시스템 메타 파일은 숨김 표지가 있어 숨김을 빼면 나오지 않는다.
    assert_eq!(paths(&n, "UsnJrnl", true), [r"X:\$Extend\$UsnJrnl"]);
    assert!(paths(&n, "UsnJrnl", false).is_empty());
}

#[test]
fn usn_changes_create_rename_move_delete_and_reuse_records() {
    let (mut n, _) = build(synthetic_mft());
    use reason::*;
    let mut out = 0x4000i64.to_le_bytes().to_vec();
    for r in [
        // 만들기(여러 기록이 같은 파일에 쌓임).
        rec_v2(frn(1, 0x400), frn(2, 0x200), 1, FILE_CREATE, FILE, &w("새 문서.txt")),
        rec_v2(frn(1, 0x400), frn(2, 0x200), 2, FILE_CREATE | CLOSE, FILE, &w("새 문서.txt")),
        // 이름 바꾸기 짝: 옛 이름(무시) → 새 이름.
        rec_v2(frn(3, 0x210), frn(2, 0x200), 3, RENAME_OLD_NAME, FILE, &w("예산 계획.hwpx")),
        rec_v3(frn(3, 0x210), frn(2, 0x200), 4, RENAME_NEW_NAME, FILE, "예산 계획 최종.hwpx"),
        // 폴더 옮기기: 보고서 → 뿌리 아래. 아래 파일 경로가 따라간다.
        rec_v2(frn(2, 0x200), frn(1, 0x100), 5, RENAME_OLD_NAME, DIR, &w("보고서")),
        rec_v2(frn(2, 0x200), frn(5, ROOT_REC), 6, RENAME_NEW_NAME | CLOSE, DIR, &w("보고서")),
        // 지우기, 그리고 같은 레코드 번호를 다른 순번으로 다시 씀.
        rec_v2(frn(1, 0x300), frn(1, 0x100), 7, FILE_DELETE | CLOSE, FILE, &w("회의록.txt")),
        rec_v2(frn(2, 0x300), frn(1, 0x100), 8, FILE_CREATE | CLOSE, FILE, &w("다른 파일.pdf")),
        // 모르는 판(4, 범위 기록)은 건너뛰고 다음 기록을 읽는다.
        {
            let mut v4 = vec![0u8; 80];
            v4[0..4].copy_from_slice(&80u32.to_le_bytes());
            v4[4..6].copy_from_slice(&4u16.to_le_bytes());
            v4
        },
        rec_v2(frn(1, 0x410), frn(5, ROOT_REC), 9, FILE_CREATE | CLOSE, FILE, &w("마지막.txt")),
    ] {
        out.extend(r);
    }
    let (next, changes, frns) = decode_usn_output(0, &out, 0);
    assert_eq!(next, 0x4000);
    assert_eq!(changes.len(), 9);
    assert_eq!(frns.len(), 9);
    assert_eq!(frns[2], frn(3, 0x210), "전체 파일 참조 번호(크기 읽기용)");
    assert_eq!(changes[2].kind, ChangeKind::Ignore);
    assert_eq!((changes[3].rec, changes[3].parent), (0x210, 0x200), "순번을 뺀 레코드 번호");
    assert!(changes.iter().all(|c| c.time > 0));
    for c in &changes {
        n.apply(c);
    }
    assert_eq!(paths(&n, "새 문서", true), [r"X:\보고서\새 문서.txt"]);
    assert_eq!(paths(&n, "예산", true), [r"X:\보고서\예산 계획 최종.hwpx"]);
    assert!(paths(&n, "회의록", true).is_empty());
    assert_eq!(paths(&n, "다른 파일", true), [r"X:\문서\다른 파일.pdf"]);
    assert_eq!(paths(&n, "마지막", true), [r"X:\마지막.txt"]);
    // 기본판을 다시 만들어도(compact) 같다.
    let n = n.compact();
    assert_eq!(paths(&n, "예산", true), [r"X:\보고서\예산 계획 최종.hwpx"]);
    assert_eq!(paths(&n, &"가".repeat(30), true), [format!(r"X:\보고서\{}.txt", "가".repeat(255))]);
    // 출력이 8바이트 미만이면 시작 USN 그대로, 변경 없음.
    assert_eq!(decode_usn_output(0, &[1, 2, 3], 77), (77, Vec::new(), Vec::new()));
}

#[test]
fn enumeration_stops_on_no_progress_short_output_and_errors() {
    // 다음 시작 번호가 앞으로 가지 않는 출력(깨진 장치·드라이버)을 끝없이 되풀이하지 않는다.
    let same = chunk(0, &[rec_v2(frn(1, 0x100), frn(5, ROOT_REC), 0, 0, DIR, &w("문서"))]);
    let mut calls = 0;
    let n = enum_loop(
        |_| {
            calls += 1;
            assert!(calls < 10, "끝없이 되풀이함");
            Ok(Some(same.clone()))
        },
        &mut |_, _, _, _| {},
    )
    .unwrap();
    assert_eq!((n, calls), (1, 1));
    let back = [chunk(0x50, &[]), chunk(0x10, &[])];
    let mut it = back.into_iter();
    assert_eq!(enum_loop(|_| Ok(it.next()), &mut |_, _, _, _| {}).unwrap(), 0);
    let mut calls = 0;
    assert_eq!(
        enum_loop(
            |_| {
                calls += 1;
                Ok(Some(vec![1, 2, 3]))
            },
            &mut |_, _, _, _| {}
        )
        .unwrap(),
        0
    );
    assert_eq!(calls, 1);
    assert!(matches!(enum_loop(|_| Err(Error::AccessDenied), &mut |_, _, _, _| {}), Err(Error::AccessDenied)));
}

#[test]
fn malformed_usn_records_never_panic_or_read_out_of_bounds() {
    let good = rec_v2(frn(1, 0x100), 5, 1, reason::FILE_CREATE, FILE, &w("정상.txt"));
    let count = |b: &[u8]| parse_records(b, |_| {});
    // 길이 0·60 미만·남은 길이보다 큼·8의 배수가 아닌 중간 기록에서 멈춘다(앞의 정상 기록은 읽음).
    for bad_len in [0u32, 8, 59, 4096] {
        let mut b = good.clone();
        let mut r = good.clone();
        r[0..4].copy_from_slice(&bad_len.to_le_bytes());
        b.extend(r);
        b.extend(good.clone());
        assert_eq!(count(&b), 1, "길이 {bad_len}");
    }
    let mut odd = good.clone();
    odd[0..4].copy_from_slice(&(good.len() as u32 - 4).to_le_bytes());
    assert_eq!(count(&[odd, good.clone()].concat()), 0, "8의 배수가 아닌 중간 기록");
    // 이름 위치·길이 거짓말, 홀수 이름 길이.
    for (off, len) in [(60u16, 4000u16), (4000, 2), (60, 3), (u16::MAX, u16::MAX)] {
        let mut r = good.clone();
        r[56..58].copy_from_slice(&len.to_le_bytes());
        r[58..60].copy_from_slice(&off.to_le_bytes());
        assert_eq!(count(&r), 0, "이름 {off}+{len}");
    }
    // 판 3 인데 76바이트보다 짧음.
    let mut v3 = vec![0u8; 64];
    v3[0..4].copy_from_slice(&64u32.to_le_bytes());
    v3[4..6].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(count(&[v3, good.clone()].concat()), 1);
    // 무작위 바이트·무작위로 망가뜨린 정상 기록 2,000회: 패닉 없음.
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for i in 0..2000 {
        let mut b = if i % 2 == 0 {
            (0..(next() % 600) as usize).map(|_| next() as u8).collect::<Vec<u8>>()
        } else {
            let mut b = [good.clone(), good.clone()].concat();
            for _ in 0..(1 + next() % 6) {
                let k = (next() as usize) % b.len();
                b[k] = next() as u8;
            }
            b
        };
        let _ = parse_records(&b, |r| {
            assert!(r.name.len() <= 2048);
        });
        b.splice(0..0, 7u64.to_le_bytes());
        let _ = decode_usn_output(0, &b, 0);
    }
}
