//! MONGSPLIT3: OLE 복합 파일(Compound File Binary, MS-CFB) 읽기 — HWP 5.0 의 그릇.
//!
//! 외부 크레이트(`cfb`) 대신 직접 읽는 까닭: 악성 파일의 모든 길이·사슬을 우리 상한으로 자르기 위해서다.
//! - 섹터 번호는 파일 안 섹터 수보다 작아야 한다(밖이면 '깨짐').
//! - FAT·미니 FAT 사슬은 섹터 수보다 길 수 없다(순환 사슬 → '깨짐').
//! - 디렉터리 항목 수·트리 깊이 상한, 방문한 항목을 다시 만나면 '깨짐'(순환 트리).
//! - 스트림 하나의 크기는 `Limits::max_entry_bytes`, 읽은 합은 `max_total_bytes`.
//! - 파일 전체를 메모리에 올리지 않는다: FAT(섹터당 4바이트)와 필요한 스트림만 읽는다.
use crate::{Error, Limits, Result};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

pub(crate) const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
const MAXREGSECT: u32 = 0xFFFF_FFFA;
/// 디렉터리 항목 수 상한(HWP 는 보통 수십 개).
const MAX_DIR_ENTRIES: usize = 65_536;
/// 저장소(폴더) 중첩 깊이 상한.
const MAX_DEPTH: usize = 32;
const NOSTREAM: u32 = 0xFFFF_FFFF;

fn broken(what: &str) -> Error {
    Error::Broken(format!("OLE: {what}"))
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[derive(Clone, Debug)]
struct Entry {
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    size: u64,
}

/// 열린 복합 파일. 스트림 이름은 `/` 로 이은 경로(`BodyText/Section0`).
pub(crate) struct Cfb<'l, R> {
    reader: R,
    shift: u32,
    sectors: u32,
    fat: Vec<u32>,
    minifat: Vec<u32>,
    mini_cutoff: u64,
    /// 미니 스트림(루트 항목의 스트림). 처음 쓸 때 읽는다.
    mini: Option<Vec<u8>>,
    root: Entry,
    paths: HashMap<String, Entry>,
    limits: &'l Limits,
    deadline: Instant,
    read_total: u64,
}

impl<'l, R: Read + Seek> Cfb<'l, R> {
    pub fn open(mut reader: R, limits: &'l Limits, deadline: Instant) -> Result<Self> {
        let len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;
        let mut h = [0u8; 512];
        let n = reader.read(&mut h[..8])?;
        if n < 8 || h[..8] != SIGNATURE {
            return Err(Error::NotDocument("OLE 복합 파일이 아님"));
        }
        if len < 512 {
            return Err(broken("머리가 짧음"));
        }
        reader.read_exact(&mut h[8..])?;
        if u16_at(&h, 28) != 0xFFFE {
            return Err(broken("바이트 순서 표시"));
        }
        let shift = u32::from(u16_at(&h, 30));
        if shift != 9 && shift != 12 {
            return Err(broken("섹터 크기"));
        }
        if u16_at(&h, 32) != 6 {
            return Err(broken("미니 섹터 크기"));
        }
        let ssz = 1u64 << shift;
        // 섹터 0 은 머리 바로 뒤(머리는 섹터 하나 크기를 차지한다).
        let sectors = (len.saturating_sub(ssz) / ssz).min(u64::from(MAXREGSECT)) as u32;
        let n_fat = u32_at(&h, 44) as usize;
        let first_dir = u32_at(&h, 48);
        let mini_cutoff = u64::from(u32_at(&h, 56));
        let first_minifat = u32_at(&h, 60);
        let n_minifat = u32_at(&h, 64) as usize;
        let mut difat_next = u32_at(&h, 68);
        let n_difat = u32_at(&h, 72) as usize;
        // FAT 섹터 하나가 (섹터 크기 / 4) 개 섹터를 가리킨다. 파일보다 많은 FAT 는 거짓.
        let per = (ssz / 4) as usize;
        if n_fat > (sectors as usize / per) + 1 || n_minifat > sectors as usize || n_difat > sectors as usize {
            return Err(broken("FAT 수"));
        }
        let mut me = Cfb {
            reader,
            shift,
            sectors,
            fat: Vec::new(),
            minifat: Vec::new(),
            mini_cutoff,
            mini: None,
            root: Entry { kind: 5, left: NOSTREAM, right: NOSTREAM, child: NOSTREAM, start: ENDOFCHAIN, size: 0 },
            paths: HashMap::new(),
            limits,
            deadline,
            read_total: 0,
        };
        // DIFAT: 머리의 109개 + DIFAT 섹터 사슬(각 섹터 끝 4바이트가 다음 DIFAT 섹터).
        let mut fat_sectors: Vec<u32> = (0..109).map(|i| u32_at(&h, 76 + i * 4)).filter(|&s| s <= MAXREGSECT).collect();
        let mut seen = 0usize;
        while difat_next != ENDOFCHAIN && difat_next != FREESECT && fat_sectors.len() < n_fat {
            seen += 1;
            if seen > n_difat.max(1) || seen > sectors as usize {
                return Err(broken("DIFAT 사슬"));
            }
            let s = me.sector(difat_next)?;
            for i in 0..per - 1 {
                let v = u32_at(&s, i * 4);
                if v <= MAXREGSECT {
                    fat_sectors.push(v);
                }
            }
            difat_next = u32_at(&s, (per - 1) * 4);
        }
        fat_sectors.truncate(n_fat);
        if fat_sectors.len() < n_fat {
            return Err(broken("FAT 섹터 목록이 모자람"));
        }
        let mut fat = Vec::with_capacity(n_fat * per);
        for &fs in &fat_sectors {
            let s = me.sector(fs)?;
            fat.extend((0..per).map(|i| u32_at(&s, i * 4)));
        }
        me.fat = fat;
        // 미니 FAT.
        if n_minifat > 0 {
            let bytes = me.chain_bytes(first_minifat, u64::MAX, Some(n_minifat as u64 * ssz))?;
            me.minifat = bytes.chunks_exact(4).map(|c| u32_at(c, 0)).collect();
        }
        // 디렉터리: 사슬 전체를 읽는다(항목 수 상한).
        let dir = me.chain_bytes(first_dir, (MAX_DIR_ENTRIES * 128) as u64, None)?;
        let entries: Vec<Entry> = dir
            .chunks_exact(128)
            .map(|e| Entry {
                kind: e[66],
                left: u32_at(e, 68),
                right: u32_at(e, 72),
                child: u32_at(e, 76),
                start: u32_at(e, 116),
                size: if shift == 9 { u64::from(u32_at(e, 120)) } else { u64::from_le_bytes(e[120..128].try_into().unwrap()) },
            })
            .collect();
        let names: Vec<String> = dir
            .chunks_exact(128)
            .map(|e| {
                let n = (usize::from(u16_at(e, 64)) / 2).min(32).saturating_sub(1);
                String::from_utf16_lossy(&(0..n).map(|i| u16_at(e, i * 2)).collect::<Vec<_>>())
            })
            .collect();
        let Some(root) = entries.first().filter(|r| r.kind == 5).cloned() else {
            return Err(broken("뿌리 항목 없음"));
        };
        me.root = root.clone();
        // 트리 훑기(형제는 붉은-검은 트리, 자식은 저장소 안). 순환·깊이 상한.
        let mut visited = vec![false; entries.len()];
        visited[0] = true;
        let mut stack: Vec<(u32, String, usize)> = vec![(root.child, String::new(), 1)];
        while let Some((id, prefix, depth)) = stack.pop() {
            if id == NOSTREAM {
                continue;
            }
            let i = id as usize;
            if i >= entries.len() {
                return Err(broken("디렉터리 번호"));
            }
            if visited[i] {
                return Err(broken("디렉터리 순환"));
            }
            visited[i] = true;
            if depth > MAX_DEPTH {
                return Err(broken("디렉터리 깊이"));
            }
            let e = &entries[i];
            stack.push((e.left, prefix.clone(), depth));
            stack.push((e.right, prefix.clone(), depth));
            let path = if prefix.is_empty() { names[i].clone() } else { format!("{prefix}/{}", names[i]) };
            match e.kind {
                1 => stack.push((e.child, path, depth + 1)),
                2 => {
                    me.paths.insert(path, e.clone());
                }
                _ => {}
            }
        }
        Ok(me)
    }

    /// 스트림이 있는가(이름은 대소문자를 가린다. HWP 는 정해진 이름을 쓴다).
    pub fn has(&self, path: &str) -> bool {
        self.paths.contains_key(path)
    }

    pub fn stream_names(&self) -> impl Iterator<Item = &str> {
        self.paths.keys().map(String::as_str)
    }

    /// 스트림 하나를 읽는다(크기 상한).
    pub fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let e = self.paths.get(path).cloned().ok_or(Error::NotDocument("스트림 없음"))?;
        if e.size > self.limits.max_entry_bytes {
            return Err(Error::TooLarge("스트림 크기"));
        }
        self.read_total += e.size;
        if self.read_total > self.limits.max_total_bytes {
            return Err(Error::TooLarge("문서 합"));
        }
        if e.size < self.mini_cutoff {
            self.read_mini(e.start, e.size)
        } else {
            self.chain_bytes(e.start, e.size, Some(e.size))
        }
    }

    fn sector(&mut self, n: u32) -> Result<Vec<u8>> {
        if n >= self.sectors {
            return Err(broken("섹터 번호가 파일 밖"));
        }
        let ssz = 1u64 << self.shift;
        self.reader.seek(SeekFrom::Start((u64::from(n) + 1) * ssz))?;
        let mut buf = vec![0u8; ssz as usize];
        self.reader.read_exact(&mut buf)?;
        Ok(buf)
    }

    /// FAT 사슬을 따라 읽는다. `want` 가 있으면 그만큼에서 멈추고(모자라면 '깨짐'), 없으면 사슬 끝까지(`cap` 상한).
    fn chain_bytes(&mut self, start: u32, cap: u64, want: Option<u64>) -> Result<Vec<u8>> {
        let ssz = 1u64 << self.shift;
        let target = want.unwrap_or(cap);
        let mut out = Vec::with_capacity(target.min(16 << 20) as usize);
        let mut cur = start;
        let mut steps = 0u64;
        let _ = ssz;
        while cur != ENDOFCHAIN && (out.len() as u64) < target {
            if cur > MAXREGSECT {
                return Err(broken("사슬 값"));
            }
            steps += 1;
            if steps > u64::from(self.sectors) + 1 {
                return Err(broken("FAT 사슬 순환"));
            }
            if steps % 256 == 0 && Instant::now() >= self.deadline {
                return Err(Error::Timeout);
            }
            let s = self.sector(cur)?;
            out.extend_from_slice(&s);
            if want.is_none() && out.len() as u64 > cap {
                return Err(Error::TooLarge("디렉터리 크기"));
            }
            cur = *self.fat.get(cur as usize).ok_or_else(|| broken("FAT 밖 섹터"))?;
        }
        if let Some(w) = want {
            if (out.len() as u64) < w {
                return Err(broken("스트림이 잘림"));
            }
            out.truncate(w as usize);
        }
        Ok(out)
    }

    fn read_mini(&mut self, start: u32, size: u64) -> Result<Vec<u8>> {
        if self.mini.is_none() {
            let root = self.root.clone();
            if root.size > self.limits.max_entry_bytes {
                return Err(Error::TooLarge("미니 스트림 크기"));
            }
            let m = self.chain_bytes(root.start, root.size, Some(root.size))?;
            self.mini = Some(m);
        }
        let mini = self.mini.as_ref().unwrap();
        let mut out = Vec::with_capacity(size as usize);
        let mut cur = start;
        let mut steps = 0usize;
        while cur != ENDOFCHAIN && (out.len() as u64) < size {
            steps += 1;
            if steps > self.minifat.len() + 1 {
                return Err(broken("미니 FAT 사슬 순환"));
            }
            let off = cur as usize * 64;
            let chunk = mini.get(off..off + 64).ok_or_else(|| broken("미니 섹터가 밖"))?;
            out.extend_from_slice(chunk);
            cur = *self.minifat.get(cur as usize).ok_or_else(|| broken("미니 FAT 밖"))?;
        }
        if (out.len() as u64) < size {
            return Err(broken("미니 스트림이 잘림"));
        }
        out.truncate(size as usize);
        Ok(out)
    }
}

/// 시험·측정용 최소 복합 파일 쓰기(버전 3, 512바이트 섹터). 모든 스트림을 일반 섹터에 둔다
/// (미니 스트림 기준 크기를 0 으로 적어 미니 FAT 를 쓰지 않는다 — 규격이 허용하는 값은 아니지만 읽기 쪽은
/// 머리의 기준 크기를 그대로 따른다). `small_mini: true` 이면 4096 바이트 미만 스트림은 미니 스트림에 둔다.
pub mod writer {
    /// `(경로, 내용)` 목록 → 복합 파일 바이트. 경로는 `저장소/스트림` 한 단계까지.
    pub fn build(streams: &[(&str, &[u8])], small_mini: bool) -> Vec<u8> {
        const SS: usize = 512;
        const END: u32 = 0xFFFF_FFFE;
        const FREE: u32 = 0xFFFF_FFFF;
        const FATS: u32 = 0xFFFF_FFFD;
        // 디렉터리 항목: 0 뿌리, 저장소들, 스트림들.
        struct D {
            name: String,
            kind: u8,
            parent: usize,
            start: u32,
            size: u64,
            data: Vec<u8>,
            mini: bool,
        }
        let mut dirs: Vec<D> = vec![D { name: "Root Entry".into(), kind: 5, parent: usize::MAX, start: END, size: 0, data: vec![], mini: false }];
        for (path, data) in streams {
            let (storage, name) = match path.split_once('/') {
                Some((s, n)) => (Some(s), n),
                None => (None, *path),
            };
            let parent = match storage {
                None => 0,
                Some(s) => match dirs.iter().position(|d| d.kind == 1 && d.name == s) {
                    Some(i) => i,
                    None => {
                        dirs.push(D { name: s.into(), kind: 1, parent: 0, start: 0, size: 0, data: vec![], mini: false });
                        dirs.len() - 1
                    }
                },
            };
            let mini = small_mini && data.len() < 4096;
            dirs.push(D { name: name.into(), kind: 2, parent, start: END, size: data.len() as u64, data: data.to_vec(), mini });
        }
        // 미니 스트림 만들기.
        let mut ministream = Vec::new();
        let mut minifat: Vec<u32> = Vec::new();
        for d in dirs.iter_mut().filter(|d| d.kind == 2 && d.mini) {
            if d.data.is_empty() {
                d.start = END;
                continue;
            }
            let first = minifat.len() as u32;
            let n = d.data.len().div_ceil(64);
            for i in 0..n {
                minifat.push(if i + 1 == n { END } else { first + i as u32 + 1 });
            }
            ministream.extend_from_slice(&d.data);
            ministream.resize(minifat.len() * 64, 0);
            d.start = first;
        }
        // 섹터 배치: [디렉터리][미니 FAT][미니 스트림][스트림들][FAT].
        let mut sectors: Vec<Vec<u8>> = Vec::new();
        let mut fat: Vec<u32> = Vec::new();
        let place = |bytes: &[u8], sectors: &mut Vec<Vec<u8>>, fat: &mut Vec<u32>| -> u32 {
            if bytes.is_empty() {
                return END;
            }
            let first = sectors.len() as u32;
            let n = bytes.len().div_ceil(SS);
            for i in 0..n {
                let mut s = bytes[i * SS..((i + 1) * SS).min(bytes.len())].to_vec();
                s.resize(SS, 0);
                sectors.push(s);
                fat.push(if i + 1 == n { END } else { first + i as u32 + 1 });
            }
            first
        };
        // 디렉터리 크기를 미리 안다(항목 수).
        let n_dir_sectors = (dirs.len() * 128).div_ceil(SS);
        let dir_first = sectors.len() as u32;
        for i in 0..n_dir_sectors {
            sectors.push(vec![0; SS]);
            fat.push(if i + 1 == n_dir_sectors { END } else { dir_first + i as u32 + 1 });
        }
        let minifat_bytes: Vec<u8> = minifat.iter().flat_map(|v| v.to_le_bytes()).collect();
        let minifat_first = place(&minifat_bytes, &mut sectors, &mut fat);
        let mini_first = place(&ministream, &mut sectors, &mut fat);
        dirs[0].start = mini_first;
        dirs[0].size = ministream.len() as u64;
        for i in 0..dirs.len() {
            if dirs[i].kind == 2 && !dirs[i].mini {
                let data = std::mem::take(&mut dirs[i].data);
                dirs[i].start = place(&data, &mut sectors, &mut fat);
            }
        }
        // FAT 섹터 수: FAT 자신도 FAT 에 들어간다.
        let per = SS / 4;
        let mut n_fat = 1;
        while (sectors.len() + n_fat).div_ceil(per) > n_fat {
            n_fat += 1;
        }
        assert!(n_fat <= 109, "시험용 쓰기는 DIFAT 섹터를 만들지 않는다");
        let fat_first = sectors.len() as u32;
        for _ in 0..n_fat {
            fat.push(FATS);
            sectors.push(vec![0; SS]);
        }
        fat.resize(n_fat * per, FREE);
        for (i, chunk) in fat.chunks(per).enumerate() {
            let s = &mut sectors[fat_first as usize + i];
            for (j, v) in chunk.iter().enumerate() {
                s[j * 4..j * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        // 디렉터리 항목 쓰기: 저장소마다 자식들을 오른쪽 형제로 잇는다(모두 검은색, 정렬 규칙은 읽기에 상관없음).
        let mut dir_bytes = vec![0u8; n_dir_sectors * SS];
        let children = |p: usize| -> Vec<usize> { (1..dirs.len()).filter(|&i| dirs[i].parent == p).collect() };
        let mut child_of = vec![FREE; dirs.len()];
        let mut right_of = vec![FREE; dirs.len()];
        for p in 0..dirs.len() {
            if dirs[p].kind == 5 || dirs[p].kind == 1 {
                let c = children(p);
                if let Some(&f) = c.first() {
                    child_of[p] = f as u32;
                }
                for w in c.windows(2) {
                    right_of[w[0]] = w[1] as u32;
                }
            }
        }
        for (i, d) in dirs.iter().enumerate() {
            let e = &mut dir_bytes[i * 128..(i + 1) * 128];
            let name: Vec<u16> = d.name.encode_utf16().collect();
            for (j, c) in name.iter().take(31).enumerate() {
                e[j * 2..j * 2 + 2].copy_from_slice(&c.to_le_bytes());
            }
            e[64..66].copy_from_slice(&(((name.len().min(31) + 1) * 2) as u16).to_le_bytes());
            e[66] = d.kind;
            e[67] = 1;
            e[68..72].copy_from_slice(&FREE.to_le_bytes());
            e[72..76].copy_from_slice(&right_of[i].to_le_bytes());
            e[76..80].copy_from_slice(&child_of[i].to_le_bytes());
            e[116..120].copy_from_slice(&d.start.to_le_bytes());
            e[120..124].copy_from_slice(&(d.size as u32).to_le_bytes());
        }
        for i in 0..n_dir_sectors {
            sectors[dir_first as usize + i].copy_from_slice(&dir_bytes[i * SS..(i + 1) * SS]);
        }
        // 머리.
        let mut h = vec![0u8; SS];
        h[..8].copy_from_slice(&super::SIGNATURE);
        h[24..26].copy_from_slice(&0x3Eu16.to_le_bytes());
        h[26..28].copy_from_slice(&3u16.to_le_bytes());
        h[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        h[30..32].copy_from_slice(&9u16.to_le_bytes());
        h[32..34].copy_from_slice(&6u16.to_le_bytes());
        h[44..48].copy_from_slice(&(n_fat as u32).to_le_bytes());
        h[48..52].copy_from_slice(&dir_first.to_le_bytes());
        h[56..60].copy_from_slice(&(if small_mini { 4096u32 } else { 0 }).to_le_bytes());
        h[60..64].copy_from_slice(&minifat_first.to_le_bytes());
        h[64..68].copy_from_slice(&(minifat_bytes.len().div_ceil(SS) as u32).to_le_bytes());
        h[68..72].copy_from_slice(&END.to_le_bytes());
        for i in 0..109 {
            let v = if i < n_fat { fat_first + i as u32 } else { FREE };
            h[76 + i * 4..80 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        let mut out = h;
        for s in sectors {
            out.extend_from_slice(&s);
        }
        out
    }
}
