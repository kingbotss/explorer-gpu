//! Local file timestamps use macOS's time-zone rules, including historical DST.
use std::{
    ffi::{c_char, c_int, c_long},
    mem::MaybeUninit,
    time::{SystemTime, UNIX_EPOCH},
};

// Darwin's struct tm from <time.h>. Every conversion has its own output buffer.
#[repr(C)]
struct CalendarTime {
    second: c_int,
    minute: c_int,
    hour: c_int,
    day: c_int,
    month: c_int,
    year: c_int,
    weekday: c_int,
    yearday: c_int,
    daylight_saving: c_int,
    utc_offset: c_long,
    zone: *const c_char,
}
unsafe extern "C" {
    fn tzset();
    fn localtime_r(time: *const c_long, result: *mut CalendarTime) -> *mut CalendarTime;
    fn strftime(
        output: *mut c_char,
        capacity: usize,
        format: *const c_char,
        time: *const CalendarTime,
    ) -> usize;
}

pub(crate) fn format(time: SystemTime) -> String {
    format_pattern(time, c"%Y-%m-%d %H:%M")
}
pub(crate) fn filename_timestamp(time: SystemTime) -> String {
    format_pattern(time, c"%Y%m%d_%H%M%S")
}
fn format_pattern(time: SystemTime, pattern: &std::ffi::CStr) -> String {
    // Floor fractional negative timestamps instead of clamping old files to 1970.
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::from(duration.as_secs()),
        Err(error) => {
            let duration = error.duration();
            -i128::from(duration.as_secs()) - i128::from(duration.subsec_nanos() != 0)
        }
    };
    let Ok(seconds) = c_long::try_from(seconds) else {
        return "Unavailable".into();
    };
    let mut calendar = MaybeUninit::<CalendarTime>::uninit();
    let mut output = [0u8; 64];
    // SAFETY: Darwin time_t is a long. The C-layout output matches struct tm,
    // localtime_r initializes it on success, and strftime respects the buffer size.
    let length = unsafe {
        tzset();
        if localtime_r(&seconds, calendar.as_mut_ptr()).is_null() {
            return "Unavailable".into();
        }
        strftime(
            output.as_mut_ptr().cast(),
            output.len(),
            pattern.as_ptr(),
            calendar.as_ptr(),
        )
    };
    if length == 0 {
        return "Unavailable".into();
    }
    String::from_utf8(output[..length].to_vec()).unwrap_or_else(|_| "Unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process::Command, time::Duration};

    #[test]
    fn screenshot_timestamps_are_compact_zero_padded_and_use_local_seconds() {
        const CHILD: &str = "EXPLORER_SCREENSHOT_TIME_TEST_ZONE";
        if let Ok(zone) = std::env::var(CHILD) {
            let expected = match zone.as_str() {
                "UTC" => [
                    "20260102_030405",
                    "20240229_235959",
                    "20240310_065959",
                    "20240310_070001",
                    "20241103_055959",
                    "20241103_060001",
                ],
                "Asia/Kolkata" => [
                    "20260102_083405",
                    "20240301_052959",
                    "20240310_122959",
                    "20240310_123001",
                    "20241103_112959",
                    "20241103_113001",
                ],
                "Asia/Kathmandu" => [
                    "20260102_084905",
                    "20240301_054459",
                    "20240310_124459",
                    "20240310_124501",
                    "20241103_114459",
                    "20241103_114501",
                ],
                "America/New_York" => [
                    "20260101_220405",
                    "20240229_185959",
                    "20240310_015959",
                    "20240310_030001",
                    "20241103_015959",
                    "20241103_010001",
                ],
                _ => panic!("Unknown test time zone"),
            };
            for (seconds, expected) in [
                1767323045, 1709251199, 1710053999, 1710054001, 1730613599, 1730613601,
            ]
            .into_iter()
            .zip(expected)
            {
                let value = filename_timestamp(UNIX_EPOCH + Duration::from_secs(seconds));
                assert_eq!(value, expected, "{zone} at {seconds}");
                assert_eq!(value.len(), 15);
                assert!(!value.contains(' '));
            }
            return;
        }
        for zone in ["UTC", "Asia/Kolkata", "Asia/Kathmandu", "America/New_York"] {
            let output=Command::new(std::env::current_exe().unwrap()).args(["--exact","local_time::tests::screenshot_timestamps_are_compact_zero_padded_and_use_local_seconds","--nocapture"]).env("TZ",zone).env(CHILD,zone).output().unwrap();
            assert!(
                output.status.success(),
                "{zone}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn uses_system_timezone_and_daylight_saving_rules() {
        const CHILD: &str = "EXPLORER_LOCAL_TIME_TEST_ZONE";
        if let Ok(zone) = std::env::var(CHILD) {
            let expected = match zone.as_str() {
                "UTC" => [
                    "1970-01-01 00:00",
                    "2024-02-29 00:00",
                    "2024-02-29 23:30",
                    "2024-03-10 06:59",
                    "2024-03-10 07:00",
                    "2024-11-03 05:59",
                    "2024-11-03 06:00",
                    "1969-12-31 23:59",
                ],
                "Asia/Kolkata" => [
                    "1970-01-01 05:30",
                    "2024-02-29 05:30",
                    "2024-03-01 05:00",
                    "2024-03-10 12:29",
                    "2024-03-10 12:30",
                    "2024-11-03 11:29",
                    "2024-11-03 11:30",
                    "1970-01-01 05:29",
                ],
                "America/New_York" => [
                    "1969-12-31 19:00",
                    "2024-02-28 19:00",
                    "2024-02-29 18:30",
                    "2024-03-10 01:59",
                    "2024-03-10 03:00",
                    "2024-11-03 01:59",
                    "2024-11-03 01:00",
                    "1969-12-31 18:59",
                ],
                "Asia/Kathmandu" => [
                    "1970-01-01 05:30",
                    "2024-02-29 05:45",
                    "2024-03-01 05:15",
                    "2024-03-10 12:44",
                    "2024-03-10 12:45",
                    "2024-11-03 11:44",
                    "2024-11-03 11:45",
                    "1970-01-01 05:29",
                ],
                _ => panic!("Unknown test time zone"),
            };
            for (seconds, expected) in [
                0, 1709164800, 1709249400, 1710053940, 1710054000, 1730613540, 1730613600,
            ]
            .into_iter()
            .zip(expected)
            {
                assert_eq!(
                    format(UNIX_EPOCH + Duration::from_secs(seconds)),
                    expected,
                    "{zone} at {seconds}"
                );
            }
            assert_eq!(format(UNIX_EPOCH - Duration::from_millis(500)), expected[7]);
            return;
        }
        // Each zone runs in a separate process; never mutate TZ in a threaded UI/test runner.
        for zone in ["UTC", "Asia/Kolkata", "America/New_York", "Asia/Kathmandu"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_time::tests::uses_system_timezone_and_daylight_saving_rules",
                    "--nocapture",
                ])
                .env("TZ", zone)
                .env(CHILD, zone)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{zone}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
