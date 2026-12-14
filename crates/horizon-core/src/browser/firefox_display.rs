use std::ffi::OsString;
use std::path::Path;

use super::{BackendKind, BrowserConfig};

const DISPLAY_SETTING: &str = "HORIZON_FIREFOX_X11_DISPLAY";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum DisplayError {
    #[error("HORIZON_FIREFOX_X11_DISPLAY requires a local display number such as :99")]
    InvalidDisplay,
    #[error("The Firefox X11 display requires an absolute XAUTHORITY path on the host")]
    MissingAuthority,
    #[error("The Firefox X11 display conflicts with a headless or Wayland environment on the host")]
    ConflictingEnvironment,
    #[error("Remove display, headless and screenshot options from browser.extra_args for the Firefox X11 display")]
    ConflictingArguments,
}

pub(super) fn launch_config(
    mut browser: BrowserConfig,
    remote: bool,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<BrowserConfig, DisplayError> {
    if remote || browser.backend != BackendKind::FirefoxBidi {
        return Ok(browser);
    }
    let Some(display) = environment(DISPLAY_SETTING) else {
        return Ok(browser);
    };
    let number = display
        .to_str()
        .and_then(|value| value.strip_prefix(':'))
        .filter(|value| value.len() <= 5 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(DisplayError::InvalidDisplay)?;
    if !environment("XAUTHORITY").is_some_and(|path| Path::new(&path).is_absolute()) {
        return Err(DisplayError::MissingAuthority);
    }
    if ["MOZ_HEADLESS", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| environment(key).is_some_and(|value| !value.is_empty()))
        || environment("GDK_BACKEND").is_some_and(|value| !value.is_empty() && value != "x11")
    {
        return Err(DisplayError::ConflictingEnvironment);
    }
    if browser.extra_args.iter().any(|arg| conflicts_with_display(arg)) {
        return Err(DisplayError::ConflictingArguments);
    }
    browser.headless = false;
    browser.extra_args.insert(0, format!("--display=:{number}"));
    Ok(browser)
}

fn conflicts_with_display(argument: &str) -> bool {
    let Some(option) = argument.strip_prefix('-') else {
        return false;
    };
    let option = option.trim_start_matches('-');
    let name = option.split_once('=').map_or(option, |(name, _)| name);
    ["display", "headless", "screenshot"]
        .iter()
        .any(|conflict| name.eq_ignore_ascii_case(conflict))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn firefox() -> BrowserConfig {
        BrowserConfig {
            backend: BackendKind::FirefoxBidi,
            firefox_system_access: true,
            extra_args: vec!["-no-default-browser-check".into()],
            ..BrowserConfig::default()
        }
    }

    fn host(key: &str) -> Option<OsString> {
        match key {
            DISPLAY_SETTING => Some(":97".into()),
            "XAUTHORITY" => Some("/run/example/Xauthority".into()),
            _ => None,
        }
    }

    #[test]
    fn only_a_local_firefox_launch_uses_the_host_display() -> Result<(), DisplayError> {
        let saved = firefox();
        let launch = launch_config(saved.clone(), false, host)?;
        assert!(!launch.headless);
        assert_eq!(launch.extra_args, ["--display=:97", "-no-default-browser-check"]);
        assert_eq!(launch.automation_disclosure, saved.automation_disclosure);
        assert_eq!(launch.firefox_system_access, saved.firefox_system_access);
        assert_eq!(launch_config(saved.clone(), false, host)?, launch);
        assert_eq!(launch_config(saved.clone(), false, |_| None)?, saved);
        assert_eq!(launch_config(saved.clone(), true, |_| panic!())?, saved);
        for backend in [BackendKind::ChromiumCdp, BackendKind::SafariWebDriver] {
            let other = BrowserConfig {
                backend,
                ..saved.clone()
            };
            assert_eq!(launch_config(other.clone(), false, |_| panic!())?, other);
        }
        Ok(())
    }

    #[test]
    fn invalid_or_remote_display_names_are_refused() {
        use std::os::unix::ffi::OsStringExt;

        for display in [
            "",
            ":",
            "99",
            "remote:1",
            ":1.0",
            ":+9",
            ":-1",
            ":65536",
            ":3 --other",
            ":3\n",
        ] {
            assert_eq!(
                launch_config(firefox(), false, |_| Some(display.into())),
                Err(DisplayError::InvalidDisplay)
            );
        }
        let invalid = OsString::from_vec(vec![b':', 0xff]);
        assert_eq!(
            launch_config(firefox(), false, |_| Some(invalid.clone())),
            Err(DisplayError::InvalidDisplay)
        );
    }

    #[test]
    fn an_explicit_display_needs_an_authority_path_and_compatible_environment() {
        for authority in [None, Some("relative".into())] {
            let result = launch_config(firefox(), false, |key| {
                if key == "XAUTHORITY" {
                    authority.clone()
                } else {
                    host(key)
                }
            });
            assert_eq!(result, Err(DisplayError::MissingAuthority));
        }
        for conflict in ["MOZ_HEADLESS", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "GDK_BACKEND"] {
            let result = launch_config(firefox(), false, |key| {
                if key == conflict { Some("1".into()) } else { host(key) }
            });
            assert_eq!(result, Err(DisplayError::ConflictingEnvironment));
        }
    }

    #[test]
    fn an_extra_argument_cannot_select_another_display_or_launch_mode() {
        for option in [
            "--display",
            "--display=:1",
            "-DISPLAY",
            "-headless",
            "--Headless=true",
            "--screenshot",
        ] {
            let mut config = firefox();
            config.extra_args.push(option.to_string());
            assert_eq!(
                launch_config(config, false, host),
                Err(DisplayError::ConflictingArguments)
            );
        }
    }
}
