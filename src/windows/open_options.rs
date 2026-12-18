//! Options for opening files in a filesystem that behaves like one on
//! Windows.

crate::open_options::options!(
    windows {},
    "\n# fn w(path: &str) -> Vec<u16> { path.encode_utf16().collect() }",
    r#"&w(r"C:\file")"#
);
