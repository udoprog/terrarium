use std::time::{Duration, SystemTime as StdSystemTime, UNIX_EPOCH};

use crate::{FileTimes, SystemTime, unix, windows};

const NANO: Duration = Duration::from_nanos(1);
const STEP: Duration = Duration::from_nanos(100);

/// What std can keep on this platform is kept as it is, and back.
#[test]
fn std_times() {
    let year = Duration::from_secs(366 * 24 * 60 * 60);

    for time in [
        UNIX_EPOCH,
        UNIX_EPOCH + STEP,
        UNIX_EPOCH - STEP,
        UNIX_EPOCH + year * 5_000,
        UNIX_EPOCH - year * 350,
        StdSystemTime::now(),
    ] {
        let ours = SystemTime::from(time);
        assert_eq!(StdSystemTime::from(ours), time);
        assert!(ours == time && time == ours && ours <= time && time >= ours);
        assert!(ours < time + STEP && time - STEP < ours);
        assert_eq!(ours.duration_since(time), Ok(Duration::ZERO));
        assert_eq!(
            FileTimes::new().set_modified(time),
            FileTimes::new().set_modified(ours)
        );
    }

    // The last that std has on either platform is no later than ours.
    #[cfg(unix)]
    let last = UNIX_EPOCH + Duration::new(i64::MAX.unsigned_abs(), 999_999_999);
    #[cfg(windows)]
    let last = StdSystemTime::from(SystemTime::from_native(windows::SystemTime::from_filetime(
        u64::MAX,
    )));
    assert_eq!(last.checked_add(STEP), None);
    assert_eq!(StdSystemTime::from(SystemTime::from(last)), last);
    assert_eq!(SystemTime::from(last).checked_add(STEP), None);
}

/// Seconds and nanoseconds carry over into each other, also before the epoch,
/// and what can't be kept is not.
#[test]
fn unix_times() {
    let epoch = unix::SystemTime::UNIX_EPOCH;
    let before = epoch - NANO;
    assert_eq!((before.secs(), before.subsec_nanos()), (-1, 999_999_999));
    assert_eq!(before + NANO, epoch);
    assert_eq!(epoch.duration_since(before), Ok(NANO));
    assert_eq!(before.duration_since(epoch).unwrap_err().duration(), NANO);
    assert!(before < epoch && before > unix::SystemTime::from_secs(-1));

    let first = unix::SystemTime::from_secs(i64::MIN);
    let last = unix::SystemTime::from_secs(i64::MAX) + Duration::from_nanos(999_999_999);
    assert_eq!(
        (first.checked_sub(NANO), last.checked_add(NANO)),
        (None, None)
    );
    assert_eq!((first - NANO, last + NANO), (first, last));
    assert_eq!(
        (epoch - Duration::MAX, epoch + Duration::MAX),
        (first, last)
    );
    let all = Duration::new(u64::MAX, 999_999_999);
    assert_eq!(last.duration_since(first), Ok(all));
    assert_eq!(first + all, last);
    assert_eq!(last - all, first);
}

/// It is counted from 1601 in steps of 100 nanoseconds, and what is less is
/// left out so that the time is never later than what it is from.
#[test]
fn windows_times() {
    let epoch = windows::SystemTime::UNIX_EPOCH;
    assert_eq!(epoch.filetime(), 116_444_736_000_000_000);
    assert_eq!(epoch + NANO, epoch);
    assert_eq!((epoch + STEP).duration_since(epoch), Ok(STEP));
    assert_eq!(epoch.to_unix(), unix::SystemTime::UNIX_EPOCH);

    let first = windows::SystemTime::from_filetime(0);
    let last = windows::SystemTime::from_filetime(u64::MAX);
    assert_eq!(last.filetime(), i64::MAX.unsigned_abs());
    assert_eq!(
        (first.checked_sub(STEP), last.checked_add(STEP)),
        (None, None)
    );
    assert_eq!(
        (epoch - Duration::MAX, epoch + Duration::MAX),
        (first, last)
    );

    for time in [first, epoch - STEP, epoch, epoch + STEP, last] {
        let unix = time.to_unix();
        assert_eq!(windows::SystemTime::from_unix(unix), time);
        assert_eq!(
            windows::SystemTime::from_unix(unix + Duration::from_nanos(99)),
            time
        );
        assert_eq!(
            time.to_std().and_then(windows::SystemTime::from_std),
            Some(time)
        );
    }

    assert_eq!(
        windows::SystemTime::from_unix(first.to_unix() - NANO),
        first
    );
}
