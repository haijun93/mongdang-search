//! MONGSPLIT5: 쉴 때 힙 돌려주기. 파일명 질의·변경 반영이 쓰고 놓은 중간 크기 덩어리(질의 임시 배열, 늘리며 옮긴 색인 배열의
//! 옛 자리)는 프로세스 힙에 커밋된 채 남아 전용 메모리로 보인다(합성 10만 항목: 질의 뒤 +1MB, 새 파일 3개 뒤 +0.8MB).
//! 질의·변경마다 `touch` 만 하고, 마지막 `touch` 뒤 `QUIET` 동안 조용하면 한 번 `release_heap` 한다.
//! 스레드는 처음 `touch` 때 띄우고, 할 일이 없으면 조건 변수에서 잔다(쉴 때 CPU 0%).
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(2);

struct State {
    last: Mutex<Option<Instant>>,
    wake: Condvar,
}

static STATE: OnceLock<&'static State> = OnceLock::new();

fn state() -> &'static State {
    STATE.get_or_init(|| {
        let s: &'static State = Box::leak(Box::new(State { last: Mutex::new(None), wake: Condvar::new() }));
        let _ = std::thread::Builder::new().name("heap-trim".into()).spawn(move || run(s));
        s
    })
}

fn run(s: &'static State) {
    let mut g = s.last.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match *g {
            None => g = s.wake.wait(g).unwrap_or_else(|e| e.into_inner()),
            Some(t) => {
                let due = t + QUIET;
                let now = Instant::now();
                if now < due {
                    g = s.wake.wait_timeout(g, due - now).unwrap_or_else(|e| e.into_inner()).0;
                    continue;
                }
                *g = None;
                drop(g);
                release_heap();
                g = s.last.lock().unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

/// 힙을 썼다고 알린다(조용해지면 한 번 돌려준다).
pub fn touch() {
    let s = state();
    *s.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    s.wake.notify_one();
}

/// 힙의 빈 덩어리와 빈 페이지 커밋을 돌려준다(작업 집합은 건드리지 않음).
pub fn release_heap() {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation};
    #[repr(C)]
    struct OptimizeInfo {
        version: u32,
        flags: u32,
    }
    unsafe {
        let heap = GetProcessHeap();
        HeapCompact(heap, 0);
        let mut info = OptimizeInfo { version: 1, flags: 0 };
        HeapSetInformation(heap, HeapOptimizeResources, &mut info as *mut _ as *mut _, std::mem::size_of::<OptimizeInfo>());
    }
}
