use std::ffi::OsString;
use std::path::Path;

use super::{BackendKind, BrowserConfig};

const FIREFOX_DISPLAY_SETTING: &str = "HORIZON_FIREFOX_X11_DISPLAY";
const CHROMIUM_DISPLAY_SETTING: &str = "HORIZON_CHROMIUM_X11_DISPLAY";
/// Chrome blocks Mesa software GL by default and then selects `SwiftShader`.
const USE_DISPLAY_GL_DRIVER: &str = "--ignore-gpu-blocklist";
const ALLOW_SWIFTSHADER: &str = "--enable-unsafe-swiftshader";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum DisplayError {
    #[error("{0} requires a local display number such as :99")]
    InvalidDisplay(&'static str),
    #[error("The browser X11 display requires an absolute XAUTHORITY path on the host")]
    MissingAuthority,
    #[error("The browser X11 display conflicts with a headless or Wayland environment on the host")]
    ConflictingEnvironment,
    #[error(
        "Remove conflicting display, headless, screenshot, GPU, or Ozone options from browser.extra_args for the X11 display"
    )]
    ConflictingArguments,
}

pub(super) fn launch_config(
    mut browser: BrowserConfig,
    remote: bool,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<BrowserConfig, DisplayError> {
    if remote {
        return Ok(browser);
    }
    match browser.backend {
        BackendKind::FirefoxBidi => {
            let Some(display) = environment(FIREFOX_DISPLAY_SETTING) else {
                if !browser.extra_args.iter().any(|arg| conflicts_with_firefox_display(arg)) {
                    browser.private_x11_display = true;
                }
                return Ok(browser);
            };
            browser.private_x11_display = false;
            let number = parse_local_display(&display, FIREFOX_DISPLAY_SETTING)?;
            require_xauthority(&environment)?;
            if ["MOZ_HEADLESS", "WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
                .iter()
                .any(|key| environment(key).is_some_and(|value| !value.is_empty()))
                || environment("GDK_BACKEND").is_some_and(|value| !value.is_empty() && value != "x11")
            {
                return Err(DisplayError::ConflictingEnvironment);
            }
            if browser.extra_args.iter().any(|arg| conflicts_with_firefox_display(arg)) {
                return Err(DisplayError::ConflictingArguments);
            }
            browser.headless = false;
            browser.extra_args.insert(0, format!("--display=:{number}"));
            Ok(browser)
        }
        BackendKind::ChromiumCdp => {
            let Some(display) = environment(CHROMIUM_DISPLAY_SETTING) else {
                let index = browser.extra_args.len();
                ensure_argument(&mut browser, index, ALLOW_SWIFTSHADER);
                return Ok(browser);
            };
            let number = parse_local_display(&display, CHROMIUM_DISPLAY_SETTING)?;
            require_xauthority(&environment)?;
            if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
                .iter()
                .any(|key| environment(key).is_some_and(|value| !value.is_empty()))
            {
                return Err(DisplayError::ConflictingEnvironment);
            }
            if browser
                .extra_args
                .iter()
                .any(|arg| conflicts_with_chromium_display(arg))
            {
                return Err(DisplayError::ConflictingArguments);
            }
            browser.headless = false;
            browser.x11_display = Some(format!(":{number}"));
            browser.extra_args.insert(0, "--ozone-platform=x11".to_string());
            ensure_argument(&mut browser, 1, ALLOW_SWIFTSHADER);
            ensure_argument(&mut browser, 1, USE_DISPLAY_GL_DRIVER);
            Ok(browser)
        }
        BackendKind::SafariWebDriver => Ok(browser),
    }
}

fn ensure_argument(browser: &mut BrowserConfig, index: usize, argument: &str) {
    if !browser.extra_args.iter().any(|existing| existing == argument) {
        let index = index.min(browser.extra_args.len());
        browser.extra_args.insert(index, argument.to_string());
    }
}

fn parse_local_display(display: &OsString, setting: &'static str) -> Result<u16, DisplayError> {
    display
        .to_str()
        .and_then(|value| value.strip_prefix(':'))
        .filter(|value| value.len() <= 5 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(DisplayError::InvalidDisplay(setting))
}

fn require_xauthority(environment: &impl Fn(&str) -> Option<OsString>) -> Result<(), DisplayError> {
    if environment("XAUTHORITY").is_some_and(|path| Path::new(&path).is_absolute()) {
        Ok(())
    } else {
        Err(DisplayError::MissingAuthority)
    }
}

fn option_name(argument: &str) -> Option<&str> {
    let option = argument
        .strip_prefix("--")
        .or_else(|| argument.strip_prefix('-'))
        .or_else(|| argument.strip_prefix('/'))?;
    Some(option.split(['=', ':']).next().unwrap_or(option))
}

fn conflicts_with_firefox_display(argument: &str) -> bool {
    let Some(name) = option_name(argument) else {
        return false;
    };
    ["display", "headless", "screenshot"]
        .iter()
        .any(|conflict| name.eq_ignore_ascii_case(conflict))
}

fn conflicts_with_chromium_display(argument: &str) -> bool {
    let Some(name) = option_name(argument) else {
        return false;
    };
    ["display", "headless", "screenshot", "disable-gpu", "ozone-platform"]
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

    fn chromium() -> BrowserConfig {
        BrowserConfig {
            backend: BackendKind::ChromiumCdp,
            extra_args: vec!["--lang=en-US".into()],
            ..BrowserConfig::default()
        }
    }

    fn firefox_host(key: &str) -> Option<OsString> {
        match key {
            FIREFOX_DISPLAY_SETTING => Some(":97".into()),
            "XAUTHORITY" => Some("/run/example/Xauthority".into()),
            _ => None,
        }
    }

    fn chromium_host(key: &str) -> Option<OsString> {
        match key {
            CHROMIUM_DISPLAY_SETTING => Some(":98".into()),
            "XAUTHORITY" => Some("/run/example/Xauthority".into()),
            _ => None,
        }
    }

    #[test]
    fn only_a_local_firefox_launch_uses_the_firefox_display() -> Result<(), DisplayError> {
        let saved = firefox();
        let launch = launch_config(saved.clone(), false, firefox_host)?;
        assert!(!launch.headless);
        assert_eq!(launch.extra_args, ["--display=:97", "-no-default-browser-check"]);
        assert_eq!(launch.automation_disclosure, saved.automation_disclosure);
        assert_eq!(launch.firefox_system_access, saved.firefox_system_access);
        assert_eq!(launch.x11_display, None);
        assert_eq!(launch_config(saved.clone(), false, firefox_host)?, launch);
        let automatic = BrowserConfig {
            private_x11_display: true,
            ..saved.clone()
        };
        assert_eq!(launch_config(saved.clone(), false, |_| None)?, automatic);
        assert_eq!(launch_config(saved.clone(), true, |_| panic!())?, saved);
        for backend in [BackendKind::ChromiumCdp, BackendKind::SafariWebDriver] {
            let mut other = BrowserConfig {
                backend,
                ..saved.clone()
            };
            let expected = if backend == BackendKind::ChromiumCdp {
                other.extra_args.push("--enable-unsafe-swiftshader".to_string());
                other.clone()
            } else {
                other.clone()
            };
            assert_eq!(launch_config(other.clone(), false, firefox_host)?, expected);
        }
        Ok(())
    }

    #[test]
    fn only_a_local_chromium_launch_uses_the_chromium_display() -> Result<(), DisplayError> {
        let saved = chromium();
        let launch = launch_config(saved.clone(), false, chromium_host)?;
        assert!(!launch.headless);
        assert_eq!(launch.x11_display.as_deref(), Some(":98"));
        assert_eq!(
            launch.extra_args,
            [
                "--ozone-platform=x11",
                "--ignore-gpu-blocklist",
                "--enable-unsafe-swiftshader",
                "--lang=en-US"
            ]
        );
        assert_eq!(launch.automation_disclosure, saved.automation_disclosure);
        assert_eq!(launch_config(saved.clone(), false, chromium_host)?, launch);
        let headless = BrowserConfig {
            extra_args: vec!["--lang=en-US".into(), "--enable-unsafe-swiftshader".into()],
            ..saved.clone()
        };
        assert_eq!(launch_config(saved.clone(), false, |_| None)?, headless);
        assert_eq!(launch_config(saved.clone(), true, |_| panic!())?, saved);
        for backend in [BackendKind::FirefoxBidi, BackendKind::SafariWebDriver] {
            let mut other = BrowserConfig {
                backend,
                ..saved.clone()
            };
            let expected = if backend == BackendKind::FirefoxBidi {
                other.private_x11_display = true;
                other.clone()
            } else {
                other.clone()
            };
            assert_eq!(launch_config(other.clone(), false, chromium_host)?, expected);
        }
        Ok(())
    }

    #[test]
    fn a_local_chromium_launch_keeps_one_swiftshader_fallback_argument() -> Result<(), DisplayError> {
        let mut config = chromium();
        config.extra_args.push("--enable-unsafe-swiftshader".to_string());
        let launch = launch_config(config, false, chromium_host)?;
        assert_eq!(
            launch.extra_args,
            [
                "--ozone-platform=x11",
                "--ignore-gpu-blocklist",
                "--lang=en-US",
                "--enable-unsafe-swiftshader"
            ]
        );
        assert_eq!(
            launch
                .extra_args
                .iter()
                .filter(|argument| *argument == "--enable-unsafe-swiftshader")
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn a_chromium_display_launch_keeps_one_gl_driver_argument() -> Result<(), DisplayError> {
        let mut config = chromium();
        config.extra_args.push("--ignore-gpu-blocklist".to_string());
        let launch = launch_config(config, false, chromium_host)?;
        assert_eq!(
            launch.extra_args,
            [
                "--ozone-platform=x11",
                "--enable-unsafe-swiftshader",
                "--lang=en-US",
                "--ignore-gpu-blocklist"
            ]
        );
        Ok(())
    }

    #[test]
    fn a_local_chromium_launch_gets_the_swiftshader_fallback_without_an_x11_display() -> Result<(), DisplayError> {
        let mut config = chromium();
        config.extra_args.push("--enable-unsafe-swiftshader".to_string());
        let launch = launch_config(config, false, |_| None)?;
        assert_eq!(
            launch
                .extra_args
                .iter()
                .filter(|argument| *argument == "--enable-unsafe-swiftshader")
                .count(),
            1
        );
        assert!(launch.headless);
        assert_eq!(launch.x11_display, None);
        Ok(())
    }

    #[test]
    fn an_extra_argument_stops_the_automatic_firefox_private_display() -> Result<(), DisplayError> {
        let mut config = firefox();
        config.extra_args.push("--display=:1".to_string());
        let launch = launch_config(config.clone(), false, |_| None)?;
        assert!(!launch.private_x11_display);
        assert_eq!(launch, config);
        Ok(())
    }

    #[test]
    fn invalid_or_remote_display_names_are_refused() {
        use std::os::unix::ffi::OsStringExt;

        for (config, setting) in [
            (firefox(), FIREFOX_DISPLAY_SETTING),
            (chromium(), CHROMIUM_DISPLAY_SETTING),
        ] {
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
                    launch_config(config.clone(), false, |_| Some(display.into())),
                    Err(DisplayError::InvalidDisplay(setting))
                );
            }
            let invalid = OsString::from_vec(vec![b':', 0xff]);
            assert_eq!(
                launch_config(config, false, |_| Some(invalid.clone())),
                Err(DisplayError::InvalidDisplay(setting))
            );
        }
    }

    #[test]
    fn an_explicit_display_needs_an_authority_path_and_compatible_environment() {
        for (config, host) in [
            (firefox(), firefox_host as fn(&str) -> Option<OsString>),
            (chromium(), chromium_host as fn(&str) -> Option<OsString>),
        ] {
            for authority in [None, Some("relative".into())] {
                let result = launch_config(config.clone(), false, |key| {
                    if key == "XAUTHORITY" {
                        authority.clone()
                    } else {
                        host(key)
                    }
                });
                assert_eq!(result, Err(DisplayError::MissingAuthority));
            }
        }
        for conflict in ["MOZ_HEADLESS", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "GDK_BACKEND"] {
            let result = launch_config(firefox(), false, |key| {
                if key == conflict {
                    Some("1".into())
                } else {
                    firefox_host(key)
                }
            });
            assert_eq!(result, Err(DisplayError::ConflictingEnvironment));
        }
        for conflict in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
            let result = launch_config(chromium(), false, |key| {
                if key == conflict {
                    Some("1".into())
                } else {
                    chromium_host(key)
                }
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
                launch_config(config, false, firefox_host),
                Err(DisplayError::ConflictingArguments)
            );
        }
        for option in [
            "--display=:1",
            "--headless=new",
            "--screenshot",
            "--disable-gpu",
            "--ozone-platform=wayland",
            "/headless",
        ] {
            let mut config = chromium();
            config.extra_args.push(option.to_string());
            assert_eq!(
                launch_config(config, false, chromium_host),
                Err(DisplayError::ConflictingArguments)
            );
        }
    }
}
