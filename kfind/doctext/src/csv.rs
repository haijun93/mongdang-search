//! CSV·TSV(MONGSPLIT4): 인코딩 판정은 글 파일과 같음(UTF-8·UTF-16 BOM·CP949). 구분자는 첫 줄(따옴표 밖)에서 가장 많은
//! `,`·`\t`·`;` 로 고른다(`.tsv` 는 늘 탭). 따옴표 칸(`""` 은 따옴표 하나, 칸 안 줄바꿈 허용)을 풀고, 한 행 = 한 문단
//! (칸은 빈칸으로 잇고 빈 칸은 뺀다), 위계는 일반 본문(XLSX 행과 같음), 위치 꼬리표 `N행`(파일의 행 번호, 1부터).
use crate::build::{Hint, Paras};
use crate::{BODY_LEVEL, Error, Limits, Para, Result};
use std::io::Read;

/// 한 행의 칸 수 상한(악성 입력: 구분자만 가득한 줄).
pub const MAX_CELLS: usize = 16_384;

pub(crate) fn extract<R: Read>(reader: R, limits: &Limits) -> Result<Vec<Para>> {
    let mut bytes = Vec::new();
    reader.take(limits.max_total_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits.max_total_bytes {
        return Err(Error::TooLarge("CSV 파일 크기"));
    }
    let text = crate::text::decode(&bytes)?;
    drop(bytes);
    let sep = delimiter(&text);
    let mut out = Paras::new(limits);
    let mut cells: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut row_no = 1usize;
    let mut row_start = 1usize;
    let mut chars = text.chars().peekable();
    let end_row = |cells: &mut Vec<String>, cell: &mut String, out: &mut Paras, start: usize| -> Result<()> {
        push_cell(cells, cell)?;
        out.push(&cells.join(" "), Hint::Fixed(BODY_LEVEL), Some(format!("{start}행")))?;
        cells.clear();
        Ok(())
    };
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    cell.push('"');
                }
                '"' => quoted = false,
                '\n' => {
                    row_no += 1;
                    cell.push(' ');
                }
                '\r' => {}
                _ => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            '\r' => {}
            '\n' => {
                end_row(&mut cells, &mut cell, &mut out, row_start)?;
                row_no += 1;
                row_start = row_no;
            }
            c if c == sep => push_cell(&mut cells, &mut cell)?,
            _ => cell.push(c),
        }
    }
    if !cell.is_empty() || !cells.is_empty() {
        end_row(&mut cells, &mut cell, &mut out, row_start)?;
    }
    Ok(out.paras)
}

fn push_cell(cells: &mut Vec<String>, cell: &mut String) -> Result<()> {
    let t = cell.trim();
    if !t.is_empty() {
        if cells.len() >= MAX_CELLS {
            return Err(Error::TooLarge("CSV 칸 수"));
        }
        cells.push(t.to_owned());
    }
    cell.clear();
    Ok(())
}

/// 첫 줄(따옴표 밖)에서 가장 많이 나온 구분자. 하나도 없으면 쉼표.
fn delimiter(text: &str) -> char {
    let mut n = [0usize; 3];
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '\n' if !quoted => break,
            ',' if !quoted => n[0] += 1,
            '\t' if !quoted => n[1] += 1,
            ';' if !quoted => n[2] += 1,
            _ => {}
        }
    }
    // 같은 수면 탭 > 세미콜론 > 쉼표(본문 글에 덜 나오는 것).
    let best = (0..3).max_by_key(|&i| (n[i], [0, 2, 1][i])).unwrap();
    if n[best] == 0 { ',' } else { [',', '\t', ';'][best] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_delimiter() {
        assert_eq!(delimiter("a,b,c\n1;2"), ',');
        assert_eq!(delimiter("a;b;c\n"), ';');
        assert_eq!(delimiter("a\tb\n"), '\t');
        assert_eq!(delimiter("\"a,b,c\";d;e\n"), ';');
        assert_eq!(delimiter("하나\n"), ',');
    }
}
