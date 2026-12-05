//! MONGSPLIT3: 악성·깨진 HWP(OLE)·PDF. 모두 오류로 거절하고 멈추거나 끝없이 돌지 않는다(시간 상한 안에서).
//! 합성 바이트만 쓴다.
use kfind_doctext::synth::{self, HwpOptions, PdfOptions, line, p};
use kfind_doctext::{Error, Format, Limits, extract};
use std::io::{Cursor, Write};
use std::time::{Duration, Instant};

fn run(format: Format, bytes: Vec<u8>, limits: &Limits) -> Result<Vec<kfind_doctext::Para>, Error> {
    extract(format, Cursor::new(bytes), limits)
}

fn quick() -> Limits {
    Limits { time: Duration::from_secs(5), ..Limits::default() }
}

/// 디렉터리 첫 섹터 번호(머리 48).
fn dir_sector(b: &[u8]) -> usize {
    u32::from_le_bytes(b[48..52].try_into().unwrap()) as usize
}

#[test]
fn broken_and_truncated_ole_files_are_rejected() {
    let good = synth::hwp_plan_document();
    // 서명만 있고 잘림.
    assert_eq!(run(Format::Hwp, good[..300].to_vec(), &quick()).unwrap_err().code(), "broken");
    // 반으로 잘림.
    assert!(run(Format::Hwp, good[..good.len() / 2].to_vec(), &quick()).is_err());
    // 섹터 크기 거짓.
    let mut bad = good.clone();
    bad[30] = 20;
    assert_eq!(run(Format::Hwp, bad, &quick()).unwrap_err().code(), "broken");
    // FAT 수를 거짓으로 크게.
    let mut bad = good.clone();
    bad[44..48].copy_from_slice(&0x00FF_FFFFu32.to_le_bytes());
    assert_eq!(run(Format::Hwp, bad, &quick()).unwrap_err().code(), "broken");
    // 무작위로 망가뜨려도 멈추지 않고 결과(성공이든 오류든)가 나온다.
    let mut seed = 0x1234_5678u32;
    for _ in 0..200 {
        let mut b = good.clone();
        for _ in 0..8 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let i = seed as usize % b.len();
            b[i] = (seed >> 8) as u8;
        }
        let t = Instant::now();
        let _ = run(Format::Hwp, b, &quick());
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn fat_chain_loops_and_directory_cycles_are_caught() {
    // 비압축·일반 섹터 문서에서 첫 스트림 사슬을 자기 자신으로 돌린다.
    let plain = HwpOptions { compressed: false, small_mini: false, ..HwpOptions::default() };
    let good = synth::hwp(&[vec![p(0, &"순환 ".repeat(300))]], &plain);
    let n_fat = u32::from_le_bytes(good[44..48].try_into().unwrap()) as usize;
    let fat_first = u32::from_le_bytes(good[76..80].try_into().unwrap()) as usize;
    let fat_off = (fat_first + 1) * 512;
    let entries = n_fat * 128;
    // FAT 에서 '사슬 끝'이 아닌 칸 하나를 자기 자신을 가리키게.
    let mut looped = good.clone();
    let mut done = false;
    for i in 0..entries {
        let off = fat_off + i * 4;
        let v = u32::from_le_bytes(looped[off..off + 4].try_into().unwrap());
        if v == i as u32 + 1 {
            looped[off..off + 4].copy_from_slice(&(i as u32).to_le_bytes());
            done = true;
            break;
        }
    }
    assert!(done);
    let t = Instant::now();
    assert_eq!(run(Format::Hwp, looped, &quick()).unwrap_err().code(), "broken");
    assert!(t.elapsed() < Duration::from_secs(2));
    // 디렉터리: 뿌리의 자식 항목이 자기 오른쪽 형제를 자기로.
    let mut cyc = good.clone();
    let d = (dir_sector(&good) + 1) * 512;
    let child = u32::from_le_bytes(cyc[d + 76..d + 80].try_into().unwrap()) as usize;
    let e = d + child * 128;
    cyc[e + 72..e + 76].copy_from_slice(&(child as u32).to_le_bytes());
    assert_eq!(run(Format::Hwp, cyc, &quick()).unwrap_err().code(), "broken");
    // 스트림 크기를 파일보다 크게 거짓으로.
    let mut lie = good.clone();
    for i in 1..8 {
        let e = d + i * 128;
        if lie[e + 66] == 2 {
            lie[e + 120..e + 124].copy_from_slice(&(3u32 << 20).to_le_bytes());
        }
    }
    assert!(run(Format::Hwp, lie, &quick()).is_err());
}

#[test]
fn hwp_record_lies_and_decompression_bombs_are_bounded() {
    let header = synth::hwp_file_header(0x0501_0001, 0);
    // 레코드 크기가 스트림보다 큼.
    let mut lie = synth::hwp_record(synth::TAG_PARA_HEADER, 0, &[0u8; 22]);
    lie.extend_from_slice(&(u32::from(synth::TAG_PARA_TEXT) | 1 << 10 | 0xFFF << 20).to_le_bytes());
    lie.extend_from_slice(&u32::MAX.to_le_bytes());
    lie.extend_from_slice(b"ab");
    let doc = synth::hwp_streams(&header, &synth::hwp_doc_info(), &[("BodyText/Section0".into(), lie)], true);
    assert_eq!(run(Format::Hwp, doc, &quick()).unwrap_err().code(), "broken");
    // 압축 폭탄: 0 으로 채운 80MB 구역(압축하면 수십 KB) → 실제 풀린 양 상한(64MB)에서 멈춤.
    let zheader = synth::hwp_file_header(0x0501_0001, 1);
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..80 {
        enc.write_all(&zeros).unwrap();
    }
    let bomb = enc.finish().unwrap();
    assert!(bomb.len() < 1 << 20, "폭탄 크기 {}", bomb.len());
    let zinfo = synth::deflate(&synth::hwp_doc_info());
    let doc = synth::hwp_streams(&zheader, &zinfo, &[("BodyText/Section0".into(), bomb)], false);
    let t = Instant::now();
    let r = run(Format::Hwp, doc, &quick());
    assert!(matches!(r, Err(Error::TooLarge(_))), "{r:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
    // 깨진 deflate.
    let doc = synth::hwp_streams(&zheader, &zinfo, &[("BodyText/Section0".into(), vec![0xFF; 64])], true);
    assert_eq!(run(Format::Hwp, doc, &quick()).unwrap_err().code(), "broken");
    // 거대 스트림: 스트림 크기 상한.
    let small = Limits { max_entry_bytes: 8 << 10, ..quick() };
    let big = synth::hwp(&[vec![p(0, &"큰 ".repeat(10_000))]], &HwpOptions { compressed: false, ..HwpOptions::default() });
    let r = run(Format::Hwp, big, &small);
    assert!(matches!(r, Err(Error::TooLarge(_))), "{r:?}");
    // 문단 수 폭탄: 빈 머리 레코드 수십만 개 → 문단 수 상한.
    let mut many = Vec::new();
    for _ in 0..50_000 {
        many.extend(synth::hwp_record(synth::TAG_PARA_HEADER, 0, &[0u8; 22]));
        many.extend(synth::hwp_record(synth::TAG_PARA_TEXT, 1, &[0x41, 0, 13, 0]));
    }
    let doc = synth::hwp_streams(&header, &[], &[("BodyText/Section0".into(), many)], false);
    let few = Limits { max_paras: 1000, ..quick() };
    assert!(matches!(run(Format::Hwp, doc, &few), Err(Error::TooLarge(_))));
}

/// 손으로 쓴 PDF(개체 몇 개).
fn raw_pdf(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    for (i, o) in objects.iter().enumerate() {
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    out.extend_from_slice(b"trailer\n<< /Root 1 0 R >>\n%%EOF\n");
    out
}

#[test]
fn broken_and_hostile_pdfs_are_bounded() {
    // 잘린 PDF·무작위 망가뜨림: 멈추지 않는다.
    let good = synth::pdf_plan_document(&PdfOptions { compress: true, ..PdfOptions::default() });
    assert!(run(Format::Pdf, good[..good.len() / 3].to_vec(), &quick()).is_err());
    let mut seed = 0x9E37_79B9u32;
    for _ in 0..200 {
        let mut b = good.clone();
        for _ in 0..8 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let i = 16 + seed as usize % (b.len() - 16);
            b[i] = (seed >> 8) as u8;
        }
        let t = Instant::now();
        let _ = run(Format::Pdf, b, &quick());
        assert!(t.elapsed() < Duration::from_secs(5));
    }
    // 쪽 트리 순환(Kids 가 자기 자신)·참조 순환.
    let cyc = raw_pdf(&["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [2 0 R 3 0 R] /Count 1 >>", "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>", "4 0 R"]);
    let e = run(Format::Pdf, cyc, &quick()).unwrap_err();
    assert_eq!(e.code(), "image_only", "{e:?}");
    // 깊은 중첩 배열.
    let deep = raw_pdf(&[&format!("<< /Type /Catalog /X {} >>", "[".repeat(10_000))]);
    assert!(run(Format::Pdf, deep, &quick()).is_err());
    // 글이 끝나지 않는 내용 스트림·모르는 연산자: 읽은 데까지.
    let content = "BT /F1 12 Tf 72 700 Td (Hello) Tj ET BT (unterminated";
    let odd = raw_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
        &format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]);
    let paras = run(Format::Pdf, odd, &quick()).unwrap();
    assert_eq!(paras[0].t, "Hello");
}

#[test]
fn pdf_flate_bomb_object_count_and_page_count_limits() {
    // Flate 폭탄: 0 으로 채운 80MB 내용 스트림 → 풀린 크기 상한(64MB).
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![b' '; 1 << 20];
    for _ in 0..80 {
        enc.write_all(&zeros).unwrap();
    }
    let bomb = enc.finish().unwrap();
    let mut b = b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] >>\nendobj\n3 0 obj\n<< /Type /Page /Contents 4 0 R >>\nendobj\n".to_vec();
    b.extend_from_slice(format!("4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", bomb.len()).as_bytes());
    b.extend_from_slice(&bomb);
    b.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
    let t = Instant::now();
    assert!(matches!(run(Format::Pdf, b, &quick()), Err(Error::TooLarge(_))));
    assert!(t.elapsed() < Duration::from_secs(5));
    // 개체 수 폭탄(작은 상한을 따로 둘 수 없어 기본 20만 + 1 개).
    let mut many = b"%PDF-1.4\n".to_vec();
    for i in 0..200_001 {
        many.extend_from_slice(format!("{i} 0 obj null endobj\n").as_bytes());
    }
    assert!(matches!(run(Format::Pdf, many, &quick()), Err(Error::TooLarge(_))));
    // 파일 크기 상한.
    let small = Limits { max_total_bytes: 1000, ..quick() };
    let doc = synth::pdf(&[vec![line(10.0, &"가".repeat(2000))]], &PdfOptions::default());
    assert!(matches!(run(Format::Pdf, doc, &small), Err(Error::TooLarge(_))));
}
