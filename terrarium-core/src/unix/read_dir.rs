//! Reading directories of a filesystem that behaves like one on Unix.

crate::read_dir::read_dir!(unix, u8, "", r#"b"/dir""#, r#"b"/dir/file""#, r#"b"file""#);
