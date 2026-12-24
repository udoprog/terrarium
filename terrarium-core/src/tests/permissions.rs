use alloc::format;

use crate::permissions::AnyPermissions;
use crate::{unix, windows};

#[test]
fn bits() {
    let permissions = unix::Permissions::from_mode(0o644);
    assert_eq!(permissions.mode(), 0o644);
    assert_eq!(format!("{permissions:?}"), "Permissions { mode: 0o644 }");

    // What kind of thing it is said to be is not among them, and what comes
    // before those of the owner is.
    assert_eq!(unix::Permissions::from_mode(0o100_644), permissions);
    assert_eq!(unix::Permissions::from_mode(0o104_755).mode(), 0o4755);

    let mut other = permissions;
    other.set_mode(0o040_700);
    assert_eq!(other.mode(), 0o700);
    assert_ne!(other, permissions);
}

/// Like std, one is only read if nobody can write to it, and everybody can once
/// it is not.
#[test]
fn readonly_bits() {
    for (mode, readonly, set, cleared) in [
        (0o644, false, 0o444, 0o666),
        (0o755, false, 0o555, 0o777),
        (0o444, true, 0o444, 0o666),
        (0o020, false, 0o000, 0o222),
        (0o000, true, 0o000, 0o222),
        (0o4755, false, 0o4555, 0o4777),
    ] {
        let mut permissions = unix::Permissions::from_mode(mode);
        assert_eq!(permissions.readonly(), readonly, "{mode:o}");
        permissions.set_readonly(true);
        assert_eq!(permissions.mode(), set, "{mode:o}");
        assert!(permissions.readonly());
        let mut permissions = unix::Permissions::from_mode(mode);
        permissions.set_readonly(false);
        assert_eq!(permissions.mode(), cleared, "{mode:o}");
        assert!(!permissions.readonly());
    }
}

#[test]
fn readonly_attribute() {
    let mut permissions = windows::Permissions::from_readonly(false);
    assert!(!permissions.readonly());
    permissions.set_readonly(true);
    assert_eq!(permissions, windows::Permissions::from_readonly(true));
    assert_eq!(format!("{permissions:?}"), "Permissions { readonly: true }");
}

/// An open file gets what it has on its own platform, whichever they are for.
/// One on Unix keeps its bits if they already say what is asked for, rather than
/// let everybody write.
#[test]
fn of_either_platform() {
    let bits = unix::Permissions::from_mode;
    let attribute = windows::Permissions::from_readonly;

    let given = AnyPermissions::from(bits(0o600));
    assert_eq!(given.on_unix(bits(0o444)), bits(0o600));
    assert_eq!(given.on_windows(), attribute(false));
    let given = AnyPermissions::from(bits(0o400));
    assert_eq!(given.on_windows(), attribute(true));

    for (current, readonly, expected) in [
        (0o644, false, 0o644),
        (0o644, true, 0o444),
        (0o400, true, 0o400),
        (0o400, false, 0o622),
    ] {
        let given = AnyPermissions::from(attribute(readonly));
        assert_eq!(given.on_unix(bits(current)), bits(expected), "{current:o}");
        assert_eq!(given.on_windows(), attribute(readonly));
    }
}

/// The ones for this platform are what it has, whichever way they are given.
#[cfg(any(unix, windows))]
#[test]
fn native() {
    use crate::Permissions;

    #[cfg(unix)]
    let native = unix::Permissions::from_mode(0o640);
    #[cfg(windows)]
    let native = windows::Permissions::from_readonly(false);

    let mut permissions = Permissions::from_native(native);
    assert_eq!(permissions.into_native(), native);
    assert_eq!(format!("{permissions:?}"), format!("{native:?}"));
    assert!(!permissions.readonly());
    permissions.set_readonly(true);
    assert!(permissions.readonly());
    assert!(permissions.into_native().readonly());
}

#[cfg(unix)]
#[test]
fn native_bits() {
    use crate::Permissions;
    use crate::unix::PermissionsExt;

    let mut permissions = Permissions::from_mode(0o100_640);
    assert_eq!(permissions.mode(), 0o640);
    permissions.set_mode(0o600);
    assert_eq!(
        permissions.into_native(),
        unix::Permissions::from_mode(0o600)
    );
}
