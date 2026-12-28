/// Recover only an intact row emitted by the delimiter reader. A fragment,
/// embedded tab or reordered label must not be treated as a new cell.
pub fn table_cells<'a>(locator: &str, text: &'a str) -> Option<Vec<Cell<'a>>> {
    let (row, end) = locator.strip_prefix("Row ")?.split_once(" / A:")?;
    let n = row.parse::<u32>().ok()?;
    if n == 0 || n.to_string() != row {
        return None;
    }
    let mut cells = vec![];
    let mut offset = 0;
    for (i, field) in text.split('\t').enumerate() {
        if i >= 256 {
            return None;
        }
        let col = column(i);
        let raw = field.strip_prefix(&col)?.strip_prefix(':')?;
        // Storage trims a trailing blank on an empty last cell.
        let value = if raw.is_empty() {
            raw
        } else {
            raw.strip_prefix(' ')?
        };
        cells.push(Cell {
            address: format!("{col}{row}"),
            value,
            offset: offset + field.len() - value.len(),
        });
        offset += field.len() + 1;
    }
    (column(cells.len() - 1) == end).then_some(cells)
}

pub struct Cell<'a> {
    pub address: String,
    pub value: &'a str,
    pub offset: usize,
}

impl Cell<'_> {
    pub fn contains(&self, number: &super::Number) -> bool {
        number
            .offset
            .checked_sub(self.offset)
            .and_then(|start| self.value.get(start..))
            .is_some_and(|tail| tail.starts_with(&number.raw))
    }
}

/// Canonical A1 cell, returned as a one-based (column, row) pair.
pub fn worksheet_address(raw: &str) -> Option<(usize, usize)> {
    let letters = raw.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&letters) || raw.len() > 10 {
        return None;
    }
    let digits = &raw[letters..];
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = digits.parse::<usize>().ok()?;
    let col = raw.as_bytes()[..letters]
        .iter()
        .fold(0, |n, c| n * 26 + usize::from(*c - b'A' + 1));
    (col <= 16_384 && (1..=1_048_576).contains(&row)).then_some((col, row))
}

pub fn column(mut n: usize) -> String {
    let mut chars = vec![];
    loop {
        chars.push((b'A' + (n % 26) as u8) as char);
        if n < 26 {
            break;
        }
        n = n / 26 - 1;
    }
    chars.into_iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calculation::numbers;

    #[test]
    fn distinct_occurrences_survive_wide_rows_and_utf8() {
        let mut fields: Vec<_> = (0..28).map(|i| format!("{}: ", column(i))).collect();
        fields[0].push_str("Montr\u{e9}al");
        fields[25].push_str("13.25");
        fields[26].push_str("13.25 and 3.50");
        let line = fields.join("\t");
        let cells = table_cells("Row 215 / A:AB", line.trim_end()).unwrap();
        let values = numbers(&line);
        let locations: Vec<_> = values
            .iter()
            .map(|number| {
                let mut matches = cells.iter().filter(|c| c.contains(number));
                let addr = matches.next().unwrap().address.as_str();
                assert!(matches.next().is_none());
                addr
            })
            .collect();
        assert_eq!(locations, ["Z215", "AA215", "AA215"]);
        assert_eq!(cells[27].value, "");
        let mut misplaced = values[0].clone();
        misplaced.offset = line.find('\u{e9}').unwrap() + 1;
        assert!(!cells.iter().any(|c| c.contains(&misplaced)));
    }

    #[test]
    fn fragments_do_not_claim_a_spreadsheet_location() {
        for (locator, text) in [
            ("Row 0 / A:A", "A: 1"),
            ("Row 01 / A:A", "A: 1"),
            ("Row 1 / A:B", "A: 1"),
            ("Row 1 / A:A", "A:1"),
            ("Row 1 / A:B", "A: 9\tC: 1"),
            ("Row 1 / A:B", "A: 1\t2\tB: 3"),
            ("Source", "A: 1\tB: 2"),
        ] {
            assert!(table_cells(locator, text).is_none());
        }
    }
}
