use pdf::file::FileOptions;

#[test]
fn infinite_loop_invalid_file() {
    assert!(FileOptions::uncached().load(b"startxref%PDF-".as_ref()).is_err());
}

#[test]
fn ending_angle_bracket() {
    assert!(FileOptions::uncached().load(b"%PDF-startxref>".as_ref()).is_err());
    assert!(FileOptions::uncached().load(b"%PDF-startxref<".as_ref()).is_err());
}

#[test]
fn xref_stream_zero_width_rejected() {
    let prefix = "%PDF-1.5\n";
    let obj = "1 0 obj\n<< /Type /XRef /Size 10 /W [0 0 0] /Index [0 2100000000] /Length 0 >>\nstream\n\nendstream\nendobj\n";
    let doc = format!(
        "{prefix}{obj}startxref\n{}\n%%EOF",
        prefix.len()
    );
    assert!(FileOptions::uncached().load(doc.as_bytes()).is_err());
}

#[test]
fn xref_stream_zero_width_default_index_rejected() {
    let prefix = "%PDF-1.5\n";
    let obj = "1 0 obj\n<< /Type /XRef /Size 10 /W [0 0 0] /Length 0 >>\nstream\n\nendstream\nendobj\n";
    let doc = format!(
        "{prefix}{obj}startxref\n{}\n%%EOF",
        prefix.len()
    );
    assert!(FileOptions::uncached().load(doc.as_bytes()).is_err());
}
