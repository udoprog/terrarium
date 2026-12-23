use crate::capabilities::{ALL, Capabilities};

use core::error::Error;

use alloc::boxed::Box;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

#[test]
fn names() {
    let both = Capabilities::parse(["CAP_NET_RAW", " net_admin"]).unwrap();
    assert_eq!(both.to_string(), "cap_net_admin, cap_net_raw");
    assert_eq!(both.argument(), "cap_net_admin,cap_net_raw");
    assert_eq!(Capabilities::NONE.to_string(), "none");

    let raw = Capabilities::named("cap_net_raw").unwrap();
    assert!(both.has(raw) && !raw.has(both) && raw.has(Capabilities::NONE));

    for names in [&["net"][..], &[""], &[], &["cap_net_raw", "cap_cap_bpf"]] {
        assert!(Capabilities::parse(names.iter().copied()).is_err());
    }
}

#[test]
fn numbers() {
    assert_eq!(ALL.len(), 41);

    for (name, number) in [
        ("cap_chown", 0),
        ("cap_net_admin", 12),
        ("cap_net_raw", 13),
        ("cap_sys_admin", 21),
        ("cap_setfcap", 31),
        ("cap_syslog", 34),
        ("cap_checkpoint_restore", 40),
    ] {
        assert_eq!(
            Capabilities::named(name),
            Some(Capabilities { bits: 1 << number })
        );
    }
}

/// One that was added after these were written is not lost.
#[test]
fn without_a_name() {
    let raw = Capabilities::named("cap_net_raw").unwrap();
    let later = Capabilities { bits: 1 << 41 };
    let both = raw.union(later);
    assert_eq!(later.to_string(), "41");
    assert_eq!(both.argument(), "cap_net_raw,41");
    assert_eq!(both.names().collect::<Vec<_>>(), ["cap_net_raw"]);
    assert_eq!(Capabilities::parse(both.argument().split(',')), Ok(both));
    assert_eq!(Capabilities::named("63").unwrap().to_string(), "63");

    for name in ["64", "4294967296", "+13", "-1"] {
        assert_eq!(Capabilities::named(name), None, "{name}");
    }
}

/// What is wrong with a name is said, and can be used as an error.
#[test]
fn errors() {
    let error = Capabilities::parse(["net_raw", "fly"]).unwrap_err();
    assert!(error.to_string().starts_with("\"fly\" is not a capability"));
    let error: Box<dyn Error + Send + Sync> = Capabilities::parse([]).unwrap_err().into();
    assert_eq!(error.to_string(), "expected the name of a capability");
}

#[test]
fn files() {
    let data = |header: u32, words: [u32; 4]| {
        let words = [header].into_iter().chain(words);
        words.flat_map(u32::to_le_bytes).collect::<Vec<_>>()
    };

    let both = Capabilities::parse(["cap_net_raw", "cap_bpf"]).unwrap();
    let words = [1 << 13, 0xffff, 1 << 7, 0xffff];
    assert_eq!(Capabilities::from_file(&data(0x0200_0001, words)), both);

    for other in [data(0x0200_0000, words), data(0x0300_0001, words), vec![1]] {
        assert_eq!(Capabilities::from_file(&other), Capabilities::NONE);
    }
}
