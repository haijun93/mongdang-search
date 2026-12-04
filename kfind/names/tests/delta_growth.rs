//! KFINV1: 만든 직후의 색인 배열은 용량이 꼭 맞는다. 변경(USN)으로 덧붙일 때 배열 용량이 두 배로 늘면
//! 서비스의 전용 메모리가 그만큼 커진다(`Vec` 기본 증가). 덧붙임의 여유는 색인 크기의 작은 몫이어야 한다.
//! 합성 레코드만 쓴다.
use kfind_names::query::search;
use kfind_names::source::attr;
use kfind_names::{Builder, Names, Options, parse};

const N: usize = 200_000;
const DIRS: usize = 1_000;

fn file_name(i: usize) -> String {
    format!("보고서_{i:07}.hwp")
}

fn build(extra: usize) -> Names {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    for d in 0..DIRS {
        b.push(0, 10 + d as u64, 5, &format!("folder{d:04}"), attr::DIRECTORY);
    }
    for i in 0..N + extra {
        b.push(0, (10 + DIRS + i) as u64, 10 + (i % DIRS) as u64, &file_name(i), 0);
    }
    b.finish()
}

fn add(names: &mut Names, i: usize) {
    assert!(names.upsert(0, (10 + DIRS + i) as u64, 10 + (i % DIRS) as u64, &file_name(i), 0));
}

fn columns(n: &Names) -> [(&'static str, usize); 12] {
    let h = n.heap_breakdown();
    [
        ("parent", h.parent),
        ("fold_offsets", h.fold_offsets),
        ("name_offsets", h.name_offsets),
        ("depth", h.sort_keys),
        ("ext", h.extensions),
        ("flags", h.flags),
        ("size", h.size),
        ("mtime", h.mtime),
        ("end", h.subtree_ends),
        ("fold", h.folded_names),
        ("name", h.names),
        ("recmap", h.volume_record_maps),
    ]
}

/// 새 파일 하나(새 레코드 번호)로 어떤 배열도 5% 넘게 커지지 않는다.
#[test]
fn one_change_does_not_double_any_column() {
    let mut names = build(0);
    let before = columns(&names);
    add(&mut names, N);
    for ((label, was), (_, now)) in before.into_iter().zip(columns(&names)) {
        assert!(now <= was + was / 20, "{label}: {was} -> {now} bytes");
    }
}

/// 압축 기준(5%)만큼 덧붙여도 힙은 기본판의 12% 이내로 늘고, 질의 결과는 처음부터 만든 색인과 같다.
#[test]
fn growth_stays_proportional_and_results_match_a_fresh_build() {
    let added = N / 20;
    let mut names = build(0);
    let before = names.heap_bytes();
    for i in N..N + added {
        add(&mut names, i);
    }
    let after = names.heap_bytes();
    assert!(after <= before + before * 12 / 100, "{before} -> {after} bytes");

    let fresh = build(added);
    let opts = Options { limit: 50, ..Default::default() };
    for text in ["보고서", "0200001", "folder0001", "ext:hwp 77", "path:folder0007 9"] {
        let q = parse(text);
        let (a, b) = (names.view(), fresh.view());
        let (x, y) = (search(&a, &q, &opts).unwrap(), search(&b, &q, &opts).unwrap());
        assert_eq!(x.total, y.total, "{text}");
        let paths = |v: &kfind_names::View, ids: &[u32]| ids.iter().map(|&i| v.full_path(i)).collect::<Vec<_>>();
        assert_eq!(paths(&a, &x.top), paths(&b, &y.top), "{text}");
    }
}
