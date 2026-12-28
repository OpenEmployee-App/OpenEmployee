use super::*;
mod provenance;

fn extract(mail: &str) -> anyhow::Result<Extraction> {
    let mut frame = b"OEF1\x03eml".to_vec();
    frame.extend_from_slice(mail.as_bytes());
    Ok(serde_json::from_slice(&read_frame(&frame)?)?)
}

fn envelope(parts: &[&str]) -> String {
    let mut mail = String::from(
        "Subject: Receiving\r\nContent-Type: multipart/mixed; boundary=wharf\r\n\r\nIgnore preamble\r\n",
    );
    for part in parts {
        mail.push_str("--wharf\r\n");
        mail.push_str(part);
        mail.push_str("\r\n");
    }
    mail.push_str("--wharf--\r\nIgnore epilogue");
    mail
}

#[test]
fn delimiter_like_prose_and_longer_nested_boundaries_keep_their_part_numbers() {
    let note = concat!(
        "Content-Type: text/plain; charset=utf-8\r\n\r\n",
        "Seal --wharf before loading.\r\n--wharf-extra is a label.\r\nOpen after signoff."
    );
    let alternative = concat!(
        "Content-Type: multipart/alternative;\r\n boundary=\"wharf-alt\"\r\n\r\n",
        "--wharf-alt\r\nContent-Type: text/plain\r\n\r\nDock 14\r\n",
        "--wharf-alt\r\nContent-Type: text/html\r\n\r\n<p>Dock 14</p><p>Dock 14</p>\r\n",
        "--wharf-alt--"
    );
    let extraction = extract(&envelope(&[note, alternative])).unwrap();
    let rows = extraction
        .records
        .iter()
        .map(|r| (r.locator.as_str(), r.text.trim()))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("Message / Subject", "Receiving"),
            (
                "Message / part 1 / body",
                "Seal --wharf before loading.\n--wharf-extra is a label.\nOpen after signoff."
            ),
            ("Message / part 2 / part 1 / body", "Dock 14"),
            ("Message / part 2 / part 2 / text 1", "Dock 14"),
            ("Message / part 2 / part 2 / text 2", "Dock 14"),
        ]
    );
}

#[test]
fn inline_files_and_encapsulated_messages_never_enter_the_review() {
    let mail = envelope(&[
        "Content-Type: text/plain\r\nContent-Disposition: inline; filename=\"rates.txt\"\r\n\r\nPRIVATE rates",
        "Content-Type: text/plain;\r\n name*=utf-8''rate.txt\r\n\r\nPRIVATE named file",
        "Content-Type: text/html\r\nContent-Disposition: INLINE;\r\n FILENAME*0*=utf-8''archive;\r\n filename*1*=.html\r\n\r\n<p>PRIVATE archived page</p>",
        "Content-Type: message/rfc822\r\nContent-Disposition: inline\r\n\r\nSubject: PRIVATE inside\r\n\r\nPRIVATE enclosed body",
        "Content-Type: multipart/digest; boundary=d\r\n\r\n--d\r\n\r\nSubject: PRIVATE inside digest\r\n\r\nPRIVATE digest body\r\n--d--",
        "Content-Type: text/plain\r\n\r\nDispatch confirmed",
    ]);
    let extraction = extract(&mail).unwrap();
    assert!(
        !serde_json::to_string(&extraction)
            .unwrap()
            .contains("PRIVATE")
    );
    assert_eq!(extraction.records.len(), 2);
    assert_eq!(extraction.records[1].locator, "Message / part 6 / body");
    assert_eq!(extraction.warnings, [Warning::ExcludedAttachment]);
}

#[test]
fn ambiguous_headers_and_false_closing_delimiters_cannot_certify_a_body() {
    for part in [
        "Content-Type: text/plain\r\nContent-Disposition: inline\r\nContent-Disposition: attachment\r\n\r\nPRIVATE",
        "Content-Type: text/plain\r\nContent-Type: message/rfc822\r\n\r\nPRIVATE",
    ] {
        assert!(extract(&envelope(&[part])).is_err());
    }
    let unfinished = envelope(&["Content-Type: text/plain\r\n\r\nDelivery note"])
        .replace("--wharf--", "--wharf--not-the-end");
    assert!(extract(&unfinished).is_err());
}

#[test]
fn part_limits_include_skipped_files_and_nested_multiparts() {
    let skipped = "Content-Disposition: inline; filename=\"foo; \\\"bar\\\".txt\"\r\nContent-Transfer-Encoding: base64\r\n\r\n???";
    let mut parts = vec![skipped; 62];
    parts
        .push("Content-Type: multipart/mixed; boundary=box\r\n\r\n--box\r\n\r\nReceipt\r\n--box--");
    let accepted = extract(&envelope(&parts)).unwrap();
    assert_eq!(accepted.records.len(), 2);
    assert_eq!(
        accepted.records[1].locator,
        "Message / part 63 / part 1 / body"
    );
    assert_eq!(accepted.warnings, [Warning::ExcludedAttachment]);
    parts.push(skipped);
    assert!(extract(&envelope(&parts)).is_err());

    let mut nested = String::from("Content-Type: text/plain\r\n\r\nReceipt");
    for depth in 1..=5 {
        nested = format!(
            "Content-Type: multipart/mixed; boundary=m{depth}\r\n\r\n--m{depth}\r\n{nested}\r\n--m{depth}--"
        );
        assert_eq!(extract(&nested).is_ok(), depth <= 4);
    }
}

#[test]
fn decode_only_declared_utf8_and_ascii_body_text() {
    let accepted = extract(&envelope(&[
        "Content-Type: text/plain; charset=\"UTF-8\"\r\nContent-Transfer-Encoding: base64\r\n\r\nQ2Fm\r\nw6kgNDI=",
        "Content-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nCaf=C3=A9 43",
        "Content-Type: text/plain; charset=us-ascii\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nDock=20=\r\n14",
    ])).unwrap();
    assert_eq!(accepted.warnings, [Warning::UnsupportedPart]);
    assert_eq!(accepted.records.len(), 3);
    assert_eq!(accepted.records[1].text, "Caf\u{e9} 42");
    assert_eq!(accepted.records[2].text, "Dock 14");
    for malformed in [
        "Content-Transfer-Encoding: quoted-printable\r\n\r\nTotal =+3",
        "Content-Transfer-Encoding: base64\r\n\r\n????",
        "Content-Transfer-Encoding: 7bit\r\n\r\nCaf\u{e9}",
        "Content-Type: text/plain; charset=us-ascii\r\n\r\nCaf\u{e9}",
        "Content-Type: text/plain; charset=utf-8; charset=latin1\r\n\r\nAmbiguous",
    ] {
        assert!(extract(&envelope(&[malformed])).is_err());
    }
}
