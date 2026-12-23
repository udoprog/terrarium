//! Reading directories of a filesystem that behaves like one on Windows.

crate::read_dir::read_dir!(
    windows,
    u16,
    "\n# fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }",
    r#"&w(r"C:\dir")"#,
    r#"&w(r"C:\dir\file")"#,
    r#"w("file")"#
);
