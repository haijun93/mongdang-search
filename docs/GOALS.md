# Everything 보다 우수함: 측정 기준표

원칙 3("Everything 보다 우수한 검색 앱")을 숫자로 판단하기 위한 표다. **측정하지 못한 칸은 비워 둔다(추측 금지).**
모든 값은 합성 자료로 잰 것이다(사용자 문서·실제 드라이브 없음). 재현 방법은 §3. 원자료는
[MONGSPLIT2 결과 문서](MONGSPLIT2_RESULT_2026-12-05.md) §4, [MONGSPLIT3 결과 문서](MONGSPLIT3_RESULT_2026-12-05.md) §4.

## 1. 기준표

| 지표 | 목표 | 몽땅검색 현재 값 | Everything | 비고 |
|---|---|---|---|---|
| 첫 결과 ms — 파일명(합성 3,343,334개, 보통 낱말) | Everything 이하 | p50 12.2 ~ 58.7ms (질의 8종, 12-04) | | `searchq1_bench`, 상위 결과 + 전체 개수 |
| 첫 결과 ms — 파일명 와일드카드 `보고*` | Everything 이하 | p50 44.4 ~ 55.2ms (12-05, 5회) | | 같음 |
| 첫 결과 ms — 파일명 초성 `ㅂㄱㅅ` | 100ms 이하 | **p50 28.8 ~ 30.6ms** (개선 전 같은 날 97 ~ 112ms) | (기능 없음) | 같음, 3회씩. **목표 달성**(MONGSPLIT2 §1-6) |
| 첫 결과 ms — 파일명 초성 `ㅇㅅ ㅈㅎ` | 100ms 이하 | **p50 40.4 ~ 46.0ms** (개선 전 106 ~ 113ms) | (기능 없음) | 같음 |
| 첫 결과 ms — 본문(합성 30,000문서·240,000문장, 엔진 직접) | 10ms 이하 | p50 0.03 ~ 5.74ms (질의 9종, 12-04) | (기능 없음) | 같음 |
| 본문 질의 ms — 색인 서비스 본문 일꾼 색인(합성 HWPX 1천 / 1만 / 3만) | 10ms 이하 | 서비스 안 p50 0.51 ~ 0.63 / 0.33 ~ 2.20 / 0.43 ~ 1.98ms, 파이프 왕복 p50 1.01 ~ 1.40 / 0.78 ~ 3.95 / 0.88 ~ 2.88ms | (기능 없음) | `content_bench`, 질의 5종 × 15회 |
| 파일명 질의 p50 / p95(100회) | | 15.4ms / 63.9ms | | `mem_probe` 질의 묶음 |
| 색인 갱신 지연 — 파일명 첫 변경 반영 | 100ms 이하 | 148.7ms(색인 안 첫 변경 적용) | | `mem_probe` `first_change_ms` |
| 색인 갱신 지연 — 본문 문서 1개 넣기 + 커밋(본문 일꾼, 뽑기 포함) | 200ms 이하 | **12 ~ 32ms**(1천 ~ 3만 문서 색인, 15회) | (기능 없음) | `content_bench` `worker_batch_ms`. 12-04 `kc1_bench update` 는 163 ~ 188ms(주제표 커밋마다 저장) |
| 본문 배경 합치기(240,000문장 전체) | 앱 멈춤 없음 | 2.3 ~ 3.1s(배경 스레드), 적용 188 ~ 214ms | | `kc1_bench`. 본문 일꾼은 쉴 때(마지막 쓰기 5초 뒤) 합친다 |
| 새 파일 반영 시간(만들기 → 파일명 검색에 나옴) | 1초 이하 | 314 ~ 331ms(3회), 크기·이름 바꾸기·지우기 310 ~ 342ms | | `crates/kfind/tests/names_live.rs`, 사용자 모드 폴더 감시(§2) |
| 새 파일 반영 시간 — 본문(저장 → 본문 검색에 나옴) | 1초 이하 | **p50 405 / 414 / 402ms**(합성 HWPX 1천 / 1만 / 3만 색인 위, 5회씩, 최대 471ms) | (기능 없음) | `content_bench`. 모으기 창(감시 100ms + 같은 파일 250ms)이 대부분 |
| 새 파일 반영 시간 — 본문, 쉰 뒤 첫 저장 | 1초 이하 | 3만: **400ms**(MONGSPLIT3, 같은 날 바꾸기 전 1,534ms; MONGSPLIT2 1,456ms) | (기능 없음) | 주제표 늦게 읽기·문서 표 위치 곁 파일. **목표 달성** |
| 본문 처음 색인 시간(합성 HWPX 1천 / 1만 / 3만, 문서당 약 30문단) | | 1.23 / 10.67 / 37.60초(816 / 937 / 798 문서/초), CPU 1.0 / 10.1 / 36.3초 | (기능 없음) | `content_bench`, 등록 → 상태 idle, 배경 모드 스레드 하나 |
| 메모리 MB — 파일명 색인 3,343,334개 | Everything 이하 | 작업 집합 271MB, 힙 264.5MB(항목당 83.0바이트) | | `mem_probe` |
| 메모리 MB — 색인 서비스 쉴 때(빈 색인) | 10MB 이하 | 작업 집합 7.9MB, 전용 1.3MB | | §3.4 |
| 메모리 MB — 본문 일꾼 색인 중 최대(1천 / 1만 / 3만) | | 전용 18.0 / 114.1 / 289.9MB, 작업 집합 28.3 / 127.4 / 297.9MB | | `content_bench`(문서 수에 거의 비례, 3만에서 문서당 약 9.7KB) |
| 메모리 MB — 본문 일꾼 쉴 때(색인 뒤, 3만) | 10MB 이하 | **작업 집합 1.3MB, 전용 11.3MB**(MONGSPLIT3; 같은 날 바꾸기 전 80.3MB, MONGSPLIT2 105.8MB) | | 쉴 때 문서 표도 놓음, 위치는 곁 파일. 전용은 목표(10MB)보다 1.3MB 많다 |
| 메모리 MB — 본문 색인 만들기 최대(30,000문서, 엔진 직접) | | 최대 작업 집합 198.6MB | | `kc1_bench build` |
| 디스크 — 본문 색인(30,000문서·240,000문장, 엔진 직접) | | 42.8MB(합친 뒤) | | `kc1_bench` |
| 디스크 — 본문 일꾼 색인 폴더(합성 HWPX 1천 / 1만 / 3만) | | 3.5 / 28.9 / 85.3MB | | 조각 + 주제표 + 문서 표(`doctable.jsonl`) |
| 유휴 CPU — 색인 서비스(빈 색인) | 0% | **0.0%** (60초 동안 CPU 0.0ms) | | §3.4 |
| 유휴 CPU — 본문 일꾼 색인 뒤(1천 / 1만 / 3만, 등록 폴더 감시 중) | 0% | **0.0%** (각 60초 동안 CPU 0.0ms) | | `content_bench`, 마지막 저장 10초 뒤부터. 앱 창(ktm) 유휴는 못 잼 |
| 파일명 색인 — 합성 폴더 101,000개(사용자 모드 폴더 훑기) | | 시작 → 준비 386ms(만들기 352ms), 질의 p50 0.47 ~ 4.13ms(7종, 파이프 왕복, 상위 100개), 새 파일 반영 308 ~ 317ms, 작업 집합 29.9MB·전용 26.0MB | | `bench/` `everything-compare`(MONGSPLIT3). Everything 칸은 못 잼(아래 §4) |
| 결과 일치도(같은 질의의 파일 목록) | Everything 과 같음 | | | 실제 드라이브·Everything 필요, 이번에도 하지 않음(지시) |
| 한국어 질의 적중률(top1/top5/재현율) | | | (기능 없음) | 합성 말뭉치 생성기가 원본 저장소에만 있어 못 잼 |
| 실행 파일 크기 | | mongdang-index.exe **3.29MB**(3,454,464바이트, HWP·PDF 추출 포함; MONGSPLIT2 3.16MB), mongdang.exe **3.04MB**(3,186,176바이트) | | release, strip(MONGSPLIT3) |
| 앱 시작 시간 | | 프로세스 시작 → 끝 `--status` 126 ~ 132ms(5회), 캡처 모드 시작 → 첫 화면 PNG 저장 → 자체 검사 → 끝 708 ~ 1,073ms(5회, 상한 값) | | 단축키·트레이를 등록하는 실제 시작은 사용자 환경을 건드려 재지 않음 |

## 2. 새 파일 반영 시간

파일명: `crates/kfind/tests/names_live.rs`(임시 폴더의 합성 파일, 사용자 모드 폴더 감시)가 반영 시간을 표준 오류로 적는다.
3회 실행: 만들기 314·331·315ms, 크기 310·324·315ms, 이름 바꾸기 326·328·331ms, 폴더 이름 바꾸기 329·323·311ms,
지우기 329·327·342ms. 시험 빌드(opt-level 2)이며 감시 묶음 시간이 대부분이다. 서비스 모드(USN 변경 기록)의 반영 시간은
실제 볼륨이 필요해 재지 않았다.

본문: `content_bench` 가 합성 HWPX 를 등록 폴더에 저장하고 파이프 `query` 로 10ms 마다 물어 처음 나올 때까지 잰다.
구성(1만 문서): 감시기 모으기 100ms + 같은 파일 모으기 250ms + 일꾼 뽑기·커밋 15 ~ 32ms + 첫 질의(읽는 쪽 reload) 6 ~ 29ms.
시험 빌드의 `content_live` 시험(문서 몇 개)은 407 ~ 480ms 를 적었다.

## 3. 재현 방법

공통: 시험 격리 환경(README "시험")과 `CARGO_TARGET_DIR` 을 정하고 `cargo build --release` 뒤 실행한다. 측정 장비는 개발용
노트북 한 대(Windows 11)이며 다른 장비에서는 값이 달라진다. 같은 장비에서 다른 프로그램이 함께 돌고 있었다.

1. 파일명·본문 질의 시간:
   `cargo run --release -p kfind-names --example searchq1_bench -- <빈 임시 폴더> [항목 수] [반복] [본문 문서 수]`
   (합성 파일명 3,343,333개 + 합성 본문, 질의마다 15회 p50·최대. 12-05 초성 전후 비교는 `3343333 15 1000`)
2. 파일명 색인 메모리·변경 반영: `cargo run --release -p kfind-names --example mem_probe`
3. 본문 색인 만들기·갱신(엔진 직접):
   `python kfind/core/tools/gen_synth_corpus.py corpus.tsv 30000` →
   `cargo run --release -p kfind-core --example kc1_bench -- build corpus.tsv <빈 폴더> 0` →
   `… kc1_bench -- update <그 폴더> corpus.tsv 1`
4. 유휴 CPU·메모리(빈 색인): `mongdang-index.exe --user --index-root <빈 임시 폴더> --pipe-name \\.\pipe\<시험 이름> --no-auto-names`
   를 띄우고 2초 뒤부터 60초 동안 그 프로세스의 `GetProcessTimes`(커널+사용자 시간) 차이와 `GetProcessMemoryInfo` 를 읽는다.
5. 본문 일꾼(MONGSPLIT2): `cargo build --release -p kfind --bins --example content_bench` 뒤
   `content_bench.exe <빈 작업 폴더> <문서 수> [쉼 측정 초]`. 합성 HWPX 를 만들고 `mongdang-index.exe --user --no-auto-names
   --index-root … --pipe-name … --content-root …`(+ `DOCFIT_FORBID_REAL_DATA=1`)을 띄워 처음 색인·질의·저장 반영·쉼을 잰다.
6. 읽는 쪽 reload·커밋 비용: `cargo run --release -p kfind-core --example reload_probe -- <색인 폴더 사본>`.
7. MONGSPLIT3 파일명 비교: `cargo build --release -p kfind --bins -p mongdang-bench` 뒤
   `everything-compare.exe <빈 작업 폴더> --everything <Everything.exe> --index-exe <mongdang-index.exe> [--files N] [--reps R]`.
   합성 폴더(파일 N + 폴더 N/100)를 만들고 몽땅검색을 잰다. `--with-everything` 을 주면 Everything 실행 파일을 작업 폴더에
   복사해 다른 인스턴스 이름·설정·DB 로 띄우되, 합성 폴더 밖 항목이 보이면 바로 끝낸다(이 환경에서는 그래서 못 잼).
8. MONGSPLIT3 쉴 때 메모리·쉰 뒤 첫 저장: 5번과 같은 `content_bench <폴더> 30000 60`(같은 날 바꾸기 전 실행 파일과 비교).

## 4. 판단(현재)

- 본문 검색(서비스 안 0.3 ~ 2.2ms)과 쉴 때 CPU(0%)·작업 집합(1 ~ 2MB)은 목표를 만족한다.
- 저장 → 본문 검색 0.40초(3만 문서까지)로 1초 목표를 만족한다. 5초 넘게 쉰 뒤 첫 저장도 MONGSPLIT3 에서 0.40초로 목표를 만족한다(예전 1.46 ~ 1.53초).
- 초성 질의는 100ms 목표를 만족했다(29 ~ 46ms).
- 파일명 질의는 330만 항목에서 p50 12 ~ 59ms. Everything 과의 직접 비교 값은 아직 없다. MONGSPLIT3 에서 비교 도구
  (`bench/` `everything-compare`)를 새로 만들었지만, 따로 띄운 Everything 인스턴스에 '합성 폴더만 색인' 설정이 이 환경에서
  지켜지지 않고 실제 드라이브 이름까지 색인하려 해서 곧바로 멈췄다(사용자 Everything 은 건드리지 않음, DB 저장 없음).
  Everything 칸은 비워 둔다. 지금 도구는 `--with-everything` 을 줄 때만 Everything 을 띄우고, 합성 폴더 밖 항목이 하나라도
  보이면 바로 끝낸다.
- 와일드카드(44 ~ 55ms)는 다음 개선 대상이다.
