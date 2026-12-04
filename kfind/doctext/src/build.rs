//! 문단 모으기: 공백 정리, 위계 정하기(제목 규칙 포함), 문단 수·글 양 상한.
use crate::{BODY_LEVEL, Error, Limits, MAX_TITLE_CHARS, Para, Result, level_of};

/// 문단 위계를 정하는 근거.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hint {
    /// 글 첫머리 규칙. 표 밖 첫 문단이 일반 본문이고 짧으면 문서 제목(0).
    Auto,
    /// 글 첫머리 규칙만(제목 규칙 없음: 슬라이드 본문).
    Rule,
    /// 문서 구조가 정한 위계(스타일·개요 수준·자리 표시자).
    Fixed(u8),
    /// 표 칸(늘 일반 본문).
    Table,
}

pub(crate) struct Paras<'a> {
    pub paras: Vec<Para>,
    limits: &'a Limits,
    /// 표 밖 문단을 하나라도 냈는지(제목 판정용).
    seen_outside_table: bool,
    bytes: u64,
}

impl<'a> Paras<'a> {
    pub fn new(limits: &'a Limits) -> Self {
        Paras { paras: Vec::new(), limits, seen_outside_table: false, bytes: 0 }
    }

    /// 표 밖 문단을 아직 내지 않았는가.
    pub fn at_start(&self) -> bool {
        !self.seen_outside_table
    }

    /// 문단 하나. 공백을 하나로 줄이고, 비면 버린다(번호를 매기지 않음).
    pub fn push(&mut self, raw: &str, hint: Hint, loc: Option<String>) -> Result<()> {
        let mut text = String::with_capacity(raw.len());
        for w in raw.split_whitespace() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(w);
        }
        if text.is_empty() {
            return Ok(());
        }
        if self.paras.len() >= self.limits.max_paras {
            return Err(Error::TooLarge("문단 수"));
        }
        self.bytes += text.len() as u64;
        if self.bytes > self.limits.max_total_bytes {
            return Err(Error::TooLarge("글 양"));
        }
        let first = !self.seen_outside_table && hint != Hint::Table;
        if hint != Hint::Table {
            self.seen_outside_table = true;
        }
        let lv = match hint {
            Hint::Table => BODY_LEVEL,
            Hint::Fixed(lv) => lv.min(BODY_LEVEL),
            Hint::Rule => level_of(&text),
            Hint::Auto => match level_of(&text) {
                BODY_LEVEL if first && text.chars().count() <= MAX_TITLE_CHARS => 0,
                lv => lv,
            },
        };
        self.paras.push(Para { p: self.paras.len() as u32, lv, t: text, loc });
        Ok(())
    }
}
