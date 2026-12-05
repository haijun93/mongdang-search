//! MONGSPLIT4: CSV·TSV 본문. 합성 자료만 쓴다.
use kfind_doctext::{BODY_LEVEL, Error, Format, Limits, Para, extract};
use std::io::Cursor;

fn run(bytes: &[u8]) -> Result<Vec<Para>, Error> {
    extract(Format::Csv, Cursor::new(bytes.to_vec()), &Limits::default())
}

fn rows(paras: &[Para]) -> Vec<(&str, &str)> {
    paras.iter().map(|p| (p.t.as_str(), p.loc.as_deref().unwrap_or(""))).collect()
}

#[test]
fn comma_rows_with_quotes_and_row_locations() {
    let csv = "사업명,예산,비고\r\n공영 주차장 확충,\"1,200\",\"따옴표 \"\"안\"\" 글\"\r\n\r\n하천 정비,,\"여러\n줄 칸\"\n마지막,행";
    let p = run(csv.as_bytes()).unwrap();
    assert_eq!(
        rows(&p),
        vec![
            ("사업명 예산 비고", "1행"),
            ("공영 주차장 확충 1,200 따옴표 \"안\" 글", "2행"),
            ("하천 정비 여러 줄 칸", "4행"),
            ("마지막 행", "6행"),
        ]
    );
    assert!(p.iter().all(|x| x.lv == BODY_LEVEL));
    assert!(p.iter().enumerate().all(|(i, x)| x.p == i as u32));
}

#[test]
fn semicolon_and_tab_delimiters_are_detected() {
    let p = run("항목;금액\n도로 보수;300\n".as_bytes()).unwrap();
    assert_eq!(rows(&p), vec![("항목 금액", "1행"), ("도로 보수 300", "2행")]);
    let p = run("항목\t금액, 원\n민원 처리\t5, 000\n".as_bytes()).unwrap();
    assert_eq!(rows(&p), vec![("항목 금액, 원", "1행"), ("민원 처리 5, 000", "2행")]);
}

#[test]
fn encodings_utf8_bom_utf16_and_cp949() {
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice("회의,결과\n".as_bytes());
    assert_eq!(rows(&run(&bom).unwrap()), vec![("회의 결과", "1행")]);
    let mut u16le = vec![0xFF, 0xFE];
    for u in "회의,결과\n".encode_utf16() {
        u16le.extend_from_slice(&u.to_le_bytes());
    }
    assert_eq!(rows(&run(&u16le).unwrap()), vec![("회의 결과", "1행")]);
    // CP949 "가,나" = B0 A1 2C B3 AA
    #[cfg(windows)]
    assert_eq!(rows(&run(&[0xB0, 0xA1, b',', 0xB3, 0xAA, b'\n']).unwrap()), vec![("가 나", "1행")]);
}

#[test]
fn malicious_csv_is_bounded() {
    // 구분자만 가득한 줄: 빈 칸은 세지 않으므로 문단 없음.
    assert!(run(&vec![b','; 2_000_000]).unwrap().is_empty());
    // 칸 수 폭탄.
    let many = "a,".repeat(20_000);
    assert!(matches!(run(many.as_bytes()), Err(Error::TooLarge(_))));
    // 닫히지 않은 따옴표: 끝까지 한 칸.
    let p = run(b"x,\"never closed\nstill,inside").unwrap();
    assert_eq!(rows(&p), vec![("x never closed still,inside", "1행")]);
    // 파일 크기 상한.
    let limits = Limits { max_total_bytes: 1000, ..Limits::default() };
    assert!(matches!(extract(Format::Csv, Cursor::new(vec![b'a'; 1001]), &limits), Err(Error::TooLarge(_))));
    // 문단 수 상한.
    let limits = Limits { max_paras: 10, ..Limits::default() };
    assert!(matches!(extract(Format::Csv, Cursor::new("r\n".repeat(11).into_bytes()), &limits), Err(Error::TooLarge(_))));
    // 이진 자료.
    assert!(matches!(run(b"a,b\0c"), Err(Error::NotDocument(_))));
    // 무작위 바이트 200회: 패닉 없음.
    let mut x: u64 = 0x1234_5678;
    for _ in 0..200 {
        let mut v = Vec::new();
        for _ in 0..(x % 4096) {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            v.push(b",;\t\"\r\nab\xEA\xB0"[(x >> 33) as usize % 10]);
        }
        let _ = run(&v);
    }
}
