use crate::documents::files::{Warning, project};

#[test]
fn json_lines_keep_real_byte_positions_across_escapes_and_identical_windows() {
    let start = concat!(
        "\u{feff}\r\n",
        r#"{"sku":"\uD83D\uDCE6\/A","tax":12.3000}"#,
        "\r\n\r\n  ",
        r#"{"name":"#
    );
    let word = r"Caf\u00e9 ";
    let data = format!("{start}\"{}\",\"tax\":12.3000}}\r\n", word.repeat(1320));
    let result = project("jsonl", data.as_bytes()).unwrap();
    assert_eq!(result.records.len(), 4);
    assert_eq!(result.records[0].text, "\"\u{1f4e6}/A\"");
    let name = &result.records[2];
    assert_eq!(name.locator, "Line 4 / $/name");
    let origin = name.json.as_ref().unwrap();
    assert_eq!(origin.line, 4);
    assert_eq!(origin.ranges.len(), 4);
    for (i, first) in [(1, 400), (2, 800)] {
        let [begin, end] = origin.ranges[i];
        assert_eq!(begin, start.len() + 1 + first * word.len());
        assert_eq!(end, begin + 448 * word.len() - 1);
        assert_eq!(&data[begin..end], word.repeat(448).trim());
    }
    for (i, line) in [(1, 2), (3, 4)] {
        let origin = result.records[i].json.as_ref().unwrap();
        let [begin, end] = origin.ranges[0];
        assert_eq!(origin.line, line);
        assert_eq!(&data[begin..end], "12.3000");
    }
}

#[test]
fn ambiguous_paths_invalid_strings_and_malformed_tail_fail_closed() {
    for body in [
        r#"{"price":1,"pr\u0069ce":2}"#,
        r#"{"same":{},"same":[]}"#,
        r#"{"has space ":42}"#,
        r#"{"bad\nkey":1}"#,
        r#"{"ok":1,"value":"\ud800"}"#,
        r#"{"first":0,"next":01}"#,
        r#"{"price":2} null"#,
    ] {
        assert!(project("json", body.as_bytes()).is_err(), "{body}");
    }
    assert!(project("jsonl", b"42\n\n{\"missing\":").is_err());
    let data = format!("[{}9]", "1,".repeat(2048));
    let result = project("json", data.as_bytes()).unwrap();
    assert_eq!(result.records.len(), 2048);
    assert_eq!(result.warnings, [Warning::RecordLimit]);
    let truncated = format!("[3,{}]", "9".repeat(1024 * 1024));
    let result = project("json", truncated.as_bytes()).unwrap();
    assert_eq!(result.records.len(), 1);
    assert_eq!(result.records[0].text, "3");
    assert_eq!(result.warnings, [Warning::TextLimit]);
}

#[test]
fn original_fields_remain_distinct_and_numbers_are_not_rounded() {
    let data = concat!(
        "\u{feff}{\r\n",
        r#""price": 1234567890.123456789, "quantity":12.3000,"#,
        "\n\n",
        r#""order/id~": [123456789012345678901234567890,-0,1.20E-13],"#,
        r#""first  name":5,"first name":9}"#
    );
    let file = project("json", data.as_bytes()).unwrap();
    assert!(file.warnings.is_empty());
    let expected = [
        ("$/price", 2, "1234567890.123456789"),
        ("$/quantity", 2, "12.3000"),
        ("$/order~1id~0/0", 4, "123456789012345678901234567890"),
        ("$/order~1id~0/1", 4, "-0"),
        ("$/order~1id~0/2", 4, "1.20E-13"),
        ("$/first  name", 4, "5"),
        ("$/first name", 4, "9"),
    ];
    assert_eq!(file.records.len(), expected.len());
    for (r, (label, line, text)) in file.records.iter().zip(expected) {
        let origin = r.json.as_ref().unwrap();
        assert_eq!(
            (r.locator.as_str(), origin.line, r.text.as_str()),
            (label, line, text)
        );
        let [[start, end]] = origin.ranges.as_slice() else {
            panic!()
        };
        assert_eq!(&data[*start..*end], text);
    }
}
