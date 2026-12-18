//! Options for creating directories in a filesystem that behaves like one on
//! Windows.

crate::dir_builder::dir_builder!(
    windows {},
    "\n# fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }",
    r#"&w(r"C:\dir")"#,
    r#"&w(r"C:\a\b")"#
);
