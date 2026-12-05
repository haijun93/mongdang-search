//! MONGSPLIT3: 설정 창 '본문 색인' 탭을 실제 `mongdang.exe` 화면 캡처 모드로 그려 본다(96·144dpi, 고대비 흉내).
//! 캡처 모드는 단축키·트레이·검색 스레드·색인 서비스 연결을 만들지 않고, 탭 내용은 합성 상태(고정 자료)다.
#![cfg(windows)]
use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mongsplit3-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".ktm-capture-data")).unwrap();
    dir
}

/// 캡처 모드의 압축 없는 RGB PNG → (너비, 높이, COLORREF 화소).
fn pixels(path: &Path) -> (usize, usize, Vec<u32>) {
    let png = std::fs::read(path).unwrap();
    let be = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
    let (width, height) = (be(16), be(20));
    let mut at = 8;
    while &png[at + 4..at + 8] != b"IDAT" {
        at += 12 + be(at);
    }
    let z = &png[at + 8..at + 8 + be(at)];
    let (mut raw, mut i) = (Vec::new(), 2);
    loop {
        let last = z[i] == 1;
        let len = u16::from_le_bytes([z[i + 1], z[i + 2]]) as usize;
        raw.extend_from_slice(&z[i + 5..i + 5 + len]);
        i += 5 + len;
        if last {
            break;
        }
    }
    let out = raw.chunks(width * 3 + 1).flat_map(|row| row[1..].chunks(3).map(|c| ui_theme::rgb(c[0], c[1], c[2]))).collect();
    (width, height, out)
}

fn capture(name: &str, dpi: u32, extra: &[&str]) -> (PathBuf, String, (usize, usize, Vec<u32>)) {
    let dir = temp(name);
    std::fs::write(dir.join(".ktm-capture-data/settings.json"), r#"{"ui_theme":"light"}"#).unwrap();
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_mongdang"))
        .env_remove("KTM_TEST_ROOT")
        .env("KTM_ERROR_FILE", dir.join("error.txt"))
        .arg("--capture-dir")
        .arg(&dir)
        .args(["--scenario", "30_content_index", "--dpi", &dpi.to_string()])
        .args(extra)
        .status()
        .unwrap();
    assert!(status.success(), "{name}: {}", std::fs::read_to_string(dir.join("error.txt")).unwrap_or_default());
    let report = std::fs::read_to_string(dir.join(format!("capture-report_{dpi}dpi.txt"))).unwrap();
    let px = pixels(&dir.join(format!("30_content_index_{dpi}dpi.png")));
    (dir, report, px)
}

#[test]
fn content_tab_fits_and_reads_at_100_and_150_percent_and_high_contrast() {
    let mut sizes = Vec::new();
    for (name, dpi, extra) in [("c96", 96, &[][..]), ("c144", 144, &[][..]), ("hc", 120, &["high-contrast"][..])] {
        let (dir, report, (w, h, px)) = capture(name, dpi, extra);
        for want in ["PASS 본문 색인 배치", "PASS 본문 색인 누르기"] {
            assert!(report.contains(want), "{name}: {want} 없음\n{report}");
        }
        assert!(!report.lines().any(|l| l.starts_with("FAIL")), "{name}\n{report}");
        // 값 글자는 강조색으로 그린다(고대비는 시스템 '링크' 색).
        let accent = if extra.is_empty() {
            if ui_theme::high_contrast_on() { None } else { Some(ui_theme::Palette::LIGHT.accent) }
        } else {
            Some(0x0000_FFFF)
        };
        if let Some(a) = accent {
            let n = px.iter().filter(|p| **p == a).count();
            assert!(n > 200, "{name}: 강조색 화소 {n}개");
        }
        sizes.push((w, h));
        let _ = std::fs::remove_dir_all(dir);
    }
    // 150% 배율은 창도 1.5배.
    assert_eq!(sizes[1].0 * 2, sizes[0].0 * 3);
}
