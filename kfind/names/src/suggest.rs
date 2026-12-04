//! 오타 제안(SEARCHQ3, '이것을 찾으셨나요?'). 질의 결과가 0건일 때 **부르는 쪽이** 부른다. 결과를 몰래 바꾸지 않고,
//! 이름 색인에 실제로 있는 가장 가까운 낱말로 바꾼 질의 글을 1~3개 돌려준다.
//!
//! - 고칠 낱말: 질의의 이름 낱말(비교형) 가운데 **살아 있는 어떤 이름에도 없는** 것. 숫자가 든 낱말은 오타로 보지
//!   않고, 앞에서부터 3개까지 후보를 찾아 후보가 있는 낱말만(최대 2개) 바꾼다(본문 문장처럼 이름에 없는 낱말이 많은
//!   질의도 오타 낱말만 고친다). 모두 있는데 0건이면(조합 문제) 제안하지 않는다.
//! - 후보 찾기: 낱말을 앞·뒤 반으로 나눈다. 글자 하나만 틀렸다면 둘 중 하나는 이름에 그대로 있으므로, 각 반쪽을
//!   이름 비교형 덩어리에서 SIMD로 찾고(`memmem`), 그 자리에서 길이 k−1·k·k+1 글자 창을 떼어 `typo_cost`로 잰다.
//!   그 이름에 다른(멀쩡한) 낱말도 모두 있어야 후보로 센다(고른 제안이 0건이 되지 않게).
//! - 순위: 거리(자모 하나·이웃 글쇠가 가깝다) → 그 꼴을 가진 이름 수(많을수록) → 글자 순.
//! - 상한: 시간(`time_limit`, 기본 30ms)·확인할 이름 수(`max_checks`)·취소. 넘으면 그때까지 센 것으로 답하고
//!   `partial`을 켠다. 제외 폴더(`deny`, 다른 사용자 폴더 등) 안 이름은 보지 않는다.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use kfind_core::expand::{replace_word, typo_cost};
use memchr::memmem::Finder;
use rayon::prelude::*;

use crate::index::{View, flag};
use crate::query::{chunk_ranges, parse_groups};

#[derive(Debug, Clone)]
pub struct SuggestOptions {
    /// 돌려줄 제안 수(1~3).
    pub max: usize,
    pub time_limit: Duration,
    /// 후보 창을 떼어 볼 이름 수 상한.
    pub max_checks: usize,
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for SuggestOptions {
    fn default() -> Self {
        SuggestOptions { max: 3, time_limit: Duration::from_millis(30), max_checks: 200_000, cancel: None }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// 고친 질의 글(고르면 이 글로 다시 찾는다).
    pub text: String,
    /// 고친 낱말(비교형)과 바꾼 꼴(첫 번째 고칠 낱말 기준).
    pub from: String,
    pub to: String,
    pub cost: f32,
    /// 그 꼴을 가진 이름 수(상한 안에서 센 값).
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Suggestions {
    pub items: Vec<Suggestion>,
    /// 시간·확인 상한이나 취소로 일부만 보았다.
    pub partial: bool,
    /// 후보 창을 떼어 본 이름 수.
    pub checked: usize,
}

struct Ctx<'a, 'v> {
    v: &'a View<'v>,
    deny: &'a [u32],
    deadline: Instant,
    max_checks: usize,
    checks: AtomicUsize,
    cancel: Option<&'a AtomicBool>,
    stopped: AtomicBool,
}

impl Ctx<'_, '_> {
    fn over(&self) -> bool {
        if self.stopped.load(Ordering::Relaxed) {
            return true;
        }
        let stop = Instant::now() >= self.deadline || self.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        if stop {
            self.stopped.store(true, Ordering::Relaxed);
        }
        stop
    }

    /// 확인 한 번을 센다. 상한을 넘으면 멈춤.
    fn count_check(&self) -> bool {
        if self.checks.fetch_add(1, Ordering::Relaxed) >= self.max_checks {
            self.stopped.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn allowed(&self, i: u32) -> bool {
        let v = self.v;
        if v.flags[i as usize] & flag::DELETED != 0 {
            return false;
        }
        self.deny.is_empty() || !(self.deny.contains(&i) || v.ancestors(i).any(|a| self.deny.contains(&a)))
    }

    fn chunks(&self) -> Vec<(u32, u32)> {
        let n = self.v.len() as u32;
        if n == 0 {
            return Vec::new();
        }
        chunk_ranges(self.v, &[(0, n)], rayon::current_num_threads().max(1) * 4, 64 * 1024)
    }

    /// 구간 [a, b) 이름 비교형에서 `fin`이 든 항목마다 `f(항목)`을 한 번 부른다. `f`가 false면 멈춘다.
    fn each_hit(&self, fin: &Finder, a: u32, b: u32, mut f: impl FnMut(u32) -> bool) {
        let v = self.v;
        let off = v.fold_off;
        let base = off[a as usize] as usize;
        let hay = &v.fold[base..off[b as usize] as usize];
        let mut pos = 0;
        let mut cur = a as usize;
        while pos < hay.len() {
            let Some(x) = fin.find(&hay[pos..]) else { break };
            let p = (base + pos + x) as u32;
            cur += off[cur..b as usize].partition_point(|&o| o <= p) - 1;
            if !f(cur as u32) {
                return;
            }
            cur += 1;
            if cur >= b as usize {
                break;
            }
            pos = off[cur] as usize - base;
        }
    }
}

/// 질의 글 → 제안. 0건 질의에만 부르는 것을 전제로 한다(결과가 있는 질의는 고칠 낱말이 없어 빈 답).
pub fn suggest(v: &View, text: &str, deny: &[u32], opts: &SuggestOptions) -> Suggestions {
    let mut out = Suggestions::default();
    let groups = parse_groups(text);
    let [q] = groups.as_slice() else { return out };
    if q.error.is_some() || q.words.is_empty() || opts.max == 0 {
        return out;
    }
    let ctx = Ctx {
        v,
        deny,
        deadline: Instant::now() + opts.time_limit,
        max_checks: opts.max_checks,
        checks: AtomicUsize::new(0),
        cancel: opts.cancel.as_deref(),
        stopped: AtomicBool::new(false),
    };
    let chunks = ctx.chunks();
    let mut broken: Vec<&str> = Vec::new();
    let mut fine: Vec<&[u8]> = Vec::new();
    for w in &q.words {
        if ctx.over() {
            out.partial = true;
            return out;
        }
        let fin = Finder::new(w.as_slice());
        let found = chunks.par_iter().any(|&(a, b)| {
            let mut hit = false;
            ctx.each_hit(&fin, a, b, |i| {
                hit = ctx.allowed(i);
                !hit && !ctx.over()
            });
            hit
        });
        if found {
            fine.push(w);
        } else if let Ok(s) = std::str::from_utf8(w) {
            broken.push(s);
        }
    }
    if ctx.over() {
        out.partial = true;
        return out;
    }
    let mut fixes: Vec<(&str, Vec<(String, f32, usize)>)> = Vec::new();
    // 숫자 낱말과 조사로 끝나는 낱말(`시설은`·`원을`: 조사 대체 검색이 따로 다룸)은 오타로 보지 않는다.
    let typo_like = |w: &&&str| !w.bytes().any(|b| b.is_ascii_digit()) && kfind_core::strip_particle(w).is_none();
    for w in broken.iter().filter(typo_like).take(3) {
        if ctx.over() {
            break;
        }
        // 두 번째로 고칠 낱말은 3글자 이상만(짧은 낱말은 이름 비교형의 낱말 경계를 넘는 우연한 꼴이 많다: 현재 → 년재).
        if !fixes.is_empty() && w.chars().count() < 3 {
            continue;
        }
        let list = candidates(&ctx, &chunks, w, &fine);
        if !list.is_empty() {
            fixes.push((w, list));
            if fixes.len() == 2 {
                break;
            }
        }
    }
    out.partial = ctx.stopped.load(Ordering::Relaxed);
    out.checked = ctx.checks.load(Ordering::Relaxed).min(opts.max_checks);
    let Some((from, first_list)) = fixes.first() else { return out };
    for k in 0..opts.max.min(3) {
        let Some(first) = first_list.get(k) else { break };
        let mut t = text.to_string();
        let mut ok = true;
        for (j, (w, list)) in fixes.iter().enumerate() {
            let to = if j == 0 { &first.0 } else { &list[0].0 };
            match replace_word(&t, w, to) {
                Some(r) => t = r,
                None => ok = false,
            }
        }
        if ok && !out.items.iter().any(|s| s.text == t) {
            out.items.push(Suggestion { text: t, from: from.to_string(), to: first.0.clone(), cost: first.1, count: first.2 });
        }
    }
    out
}

/// 낱말 하나의 후보(꼴, 거리, 이름 수). 질의의 다른(멀쩡한) 낱말과 **한 이름에 함께 든** 후보를 먼저(고르면 파일명
/// 결과가 나옴), 그다음 가까운 순·흔한 순. 본문 문장 질의는 다른 낱말이 이름에 없어 함께 든 후보가 없을 수 있다.
/// 2글자 이하 낱말은 함께 든 후보만 받는다(짧은 낱말은 우연히 비슷한 꼴이 많다).
fn candidates(ctx: &Ctx, chunks: &[(u32, u32)], w: &str, fine: &[&[u8]]) -> Vec<(String, f32, usize)> {
    let chars: Vec<char> = w.chars().collect();
    let k = chars.len();
    if k < 2 {
        return Vec::new();
    }
    let h = k / 2;
    let left: String = chars[..h].iter().collect();
    let right: String = chars[h..].iter().collect();
    let (lf, rf) = (Finder::new(left.as_bytes()), Finder::new(right.as_bytes()));
    let maps: Vec<HashMap<String, (f32, usize, usize)>> = chunks
        .par_iter()
        .map(|&(a, b)| {
            let mut map: HashMap<String, (f32, usize, usize)> = HashMap::new();
            for (pass, fin) in [&lf, &rf].into_iter().enumerate() {
                ctx.each_hit(fin, a, b, |i| {
                    if ctx.over() || !ctx.count_check() {
                        return false;
                    }
                    let f = ctx.v.fold_of(i);
                    // 뒤 반쪽 차례: 앞 반쪽도 든 이름은 이미 보았다.
                    if (pass == 1 && lf.find(f).is_some()) || !ctx.allowed(i) {
                        return true;
                    }
                    let with = fine.iter().all(|o| memchr::memmem::find(f, o).is_some());
                    let Ok(f) = std::str::from_utf8(f) else { return true };
                    let mut here: Vec<(String, f32)> = Vec::new();
                    let anchor = if pass == 0 { &left } else { &right };
                    for (p, _) in f.match_indices(anchor.as_str()) {
                        for len in k - 1..=k + 1 {
                            let cand = if pass == 0 { take_forward(f, p, len) } else { take_back(f, p + anchor.len(), len) };
                            let Some(cand) = cand else { continue };
                            // 입력의 앞뒤 글자를 뗀 꼴(`가로둥` → `가로`)은 제안할 가치가 없다.
                            if w.contains(cand) || here.iter().any(|(c, _)| c == cand) {
                                continue;
                            }
                            if let Some(c) = typo_cost(w, cand) {
                                here.push((cand.to_string(), c));
                            }
                        }
                    }
                    for (c, cost) in here {
                        let e = map.entry(c).or_insert((cost, 0, 0));
                        e.1 += 1;
                        e.2 += with as usize;
                    }
                    true
                });
            }
            map
        })
        .collect();
    let mut all: HashMap<String, (f32, usize, usize)> = HashMap::new();
    for m in maps {
        for (c, (cost, n, with)) in m {
            let e = all.entry(c).or_insert((cost, 0, 0));
            e.1 += n;
            e.2 += with;
        }
    }
    let mut list: Vec<(String, f32, usize, usize)> =
        all.into_iter().filter(|(_, v)| k > 2 || v.2 > 0).map(|(c, (cost, n, with))| (c, cost, n, with)).collect();
    list.sort_by(|a, b| {
        (b.3 > 0).cmp(&(a.3 > 0)).then(a.1.total_cmp(&b.1)).then(b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0))
    });
    list.truncate(3);
    list.into_iter().map(|(c, cost, n, _)| (c, cost, n)).collect()
}

/// `s[p..]`에서 `len`글자. 모자라면 None.
fn take_forward(s: &str, p: usize, len: usize) -> Option<&str> {
    let rest = &s[p..];
    match rest.char_indices().nth(len) {
        Some((e, _)) => Some(&rest[..e]),
        None => (rest.chars().count() == len).then_some(rest),
    }
}

/// `s[..e]`의 끝 `len`글자. 모자라면 None.
fn take_back(s: &str, e: usize, len: usize) -> Option<&str> {
    let head = &s[..e];
    if len == 0 {
        return Some("");
    }
    head.char_indices().rev().nth(len - 1).map(|(b, _)| &head[b..])
}
