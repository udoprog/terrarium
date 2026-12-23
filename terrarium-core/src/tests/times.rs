use std::io::ErrorKind;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::FileTimes;
use crate::time::{nanos, system_time};

const MAX: Duration = Duration::from_nanos(i64::MAX as u64);

/// What is as far from the epoch as it can be is kept as it is, and what is
/// further is refused rather than changed.
#[test]
fn limits() {
    // The clock of Windows does not tell any less than this apart.
    let step = Duration::from_nanos(if cfg!(windows) { 100 } else { 1 });

    for time in [MAX, Duration::from_secs(1), Duration::ZERO] {
        for time in [UNIX_EPOCH + time, UNIX_EPOCH - time] {
            assert_eq!(system_time(nanos(time).unwrap()), time);
        }
    }

    #[cfg(unix)]
    assert_eq!(nanos(UNIX_EPOCH - MAX - step).unwrap(), i64::MIN);

    let refused = |time: SystemTime| {
        assert_eq!(nanos(time).unwrap_err().kind(), ErrorKind::InvalidInput);
        let times = FileTimes::new().set_modified(time);
        assert_eq!(times.native().unwrap_err().kind(), ErrorKind::InvalidInput);
    };

    refused(UNIX_EPOCH + MAX + step);
    refused(UNIX_EPOCH - MAX - step - step);
}
