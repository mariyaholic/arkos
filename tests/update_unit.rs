mod support;

use arkos::exit::Error;
use arkos::update::{
    available_update, checksums_download_url, installer_asset_name, installer_download_url,
    is_allowed_download_host, latest_release_url, parse_releases_atom, parse_sha256sums,
    portable_asset_name, resolve_redirect_location, should_auto_check, verify_sha256,
    AvailableUpdate, SemVer, Sha256, UpdateCheckMode, UpdateState,
};
use std::fs;
use support::temp_dir;

const HOUR: u64 = 3600;
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn version(input: &str) -> SemVer {
    SemVer::parse(input).unwrap()
}

fn release(input: &str) -> AvailableUpdate {
    let version = version(input);
    AvailableUpdate {
        release_url: format!("https://github.com/mariyaholic/arkos/releases/tag/v{version}"),
        version,
    }
}

#[test]
fn semver_parses_release_tags_and_ignores_valid_build_metadata() {
    let parsed = version("v42.5.0-rc.10+build.001");
    assert_eq!((parsed.major, parsed.minor, parsed.patch), (42, 5, 0));
    assert_eq!(parsed.prerelease.as_deref(), Some("rc.10"));
    assert_eq!(parsed.to_string(), "42.5.0-rc.10");
    assert_eq!(parsed, version("42.5.0-rc.10+other"));
    assert_eq!(
        serde_json::from_str::<SemVer>(&serde_json::to_string(&parsed).unwrap()).unwrap(),
        parsed
    );
    assert_eq!(version("18446744073709551615.0.0").major, u64::MAX);
}

#[test]
fn semver_rejects_malformed_versions() {
    let malformed = "1 1.2 1.2.3.4 01.2.3 1.02.3 1.2.03 1.-2.3 1.2.3-
        1.2.3-rc.01 1.2.3-rc..1 1.2.3-rc. 1.2.3-rc_1 1.2.3+ 1.2.3+build.
        1.2.3+a+b 1.2.3-α 1.2.3-rc/1 vv1.2.3 18446744073709551616.0.0";
    for invalid in malformed
        .split_whitespace()
        .chain(["", "v 1.2.3", "1.2.3\n"])
    {
        assert!(SemVer::parse(invalid).is_err(), "accepted {invalid:?}");
    }
}

#[test]
fn semver_follows_numeric_and_prerelease_precedence() {
    let versions: Vec<_> = "0.99.99 1.0.0-1 1.0.0-10 1.0.0-18446744073709551616
        1.0.0-alpha 1.0.0-alpha.1 1.0.0-alpha.beta 1.0.0-beta 1.0.0-beta.2
        1.0.0-beta.11 1.0.0-rc.1 1.0.0 1.0.2 1.0.10 1.1.0 2.0.0-rc.1"
        .split_whitespace()
        .map(version)
        .collect();
    for pair in versions.windows(2) {
        assert!(pair[0] < pair[1], "{} < {}", pair[0], pair[1]);
    }
}

#[test]
fn prerelease_offers_require_explicit_opt_in_and_newer_version() {
    for (latest, opt_in, installed, eligible) in [
        (None, false, "1.0.0", false),
        (Some("1.1.0-beta.2"), false, "1.0.0", false),
        (Some("1.1.0-beta.2"), false, "1.1.0-beta.1", false),
        (Some("1.1.0-beta.2"), true, "1.1.0-beta.1", true),
        (Some("1.1.0-beta.2"), true, "1.1.0", false),
        (Some("1.1.0"), false, "1.1.0-beta.2", true),
        (Some("1.1.0"), false, "1.1.0", false),
        (Some("1.1.0"), false, "2.0.0", false),
    ] {
        let state = UpdateState {
            latest_release: latest.map(release),
            allow_prerelease: opt_in,
            ..UpdateState::default()
        };
        let expected = if eligible {
            state.latest_release.clone()
        } else {
            None
        };
        assert_eq!(
            available_update(&version(installed), &state),
            expected,
            "{installed}"
        );
    }
}

#[test]
fn releases_atom_picks_the_highest_version_even_when_it_is_a_prerelease() {
    let feed = r#"
        <feed xmlns="http://www.w3.org/2005/Atom">
            <link rel="self" href="https://github.com/mariyaholic/arkos/releases.atom"/>
            <entry>
                <link rel="alternate" type="text/html" href="https://github.com/mariyaholic/arkos/releases/tag/v2.4.0-rc.2"/>
            </entry>
            <entry>
                <link href='https://github.com/mariyaholic/arkos/releases/tag/v2.4.0-rc.10'
                      type='text/html' rel='alternate' />
            </entry>
            <entry>
                <link rel="alternate" href="https://github.com/mariyaholic/arkos/releases/tag/v2.3.9"/>
            </entry>
        </feed>"#;
    let (latest, url) = parse_releases_atom(feed).unwrap();
    assert_eq!(
        (latest, url),
        (version("2.4.0-rc.10"), release("2.4.0-rc.10").release_url)
    );
}

#[test]
fn releases_atom_prefers_a_stable_release_over_its_prerelease() {
    let feed = r#"<feed>
        <entry><link href="https://github.com/mariyaholic/arkos/releases/tag/v2.4.0"/></entry>
        <entry><link href="https://github.com/mariyaholic/arkos/releases/tag/v2.4.0-rc.10"/></entry>
    </feed>"#;
    assert_eq!(
        parse_releases_atom(feed).unwrap(),
        (version("2.4.0"), release("2.4.0").release_url)
    );
}

#[test]
fn releases_atom_skips_malformed_links_and_other_repositories() {
    let malformed = r#"
        <!-- <link href="https://github.com/mariyaholic/arkos/releases/tag/v99.0.0"/> -->
        <![CDATA[<link href="https://github.com/mariyaholic/arkos/releases/tag/v99.0.0"/>]]>
        <entry><link href=https://github.com/mariyaholic/arkos/releases/tag/v99.0.0 /></entry>
        <entry><link href="https://github.com/mariyaholic/arkos/releases/tag/v99.0.0 /></entry>
        <entry><link href="https://github.com/mariyaholic/arkos/releases/tag/v99.0.0-rc.01"/></entry>
        <entry><link href="https://github.com/mariyaholic/other/releases/tag/v99.0.0"/></entry>
        <entry><link href="https://example.com/mariyaholic/arkos/releases/tag/v99.0.0"/></entry>
        <entry><link data-href="https://github.com/mariyaholic/arkos/releases/tag/v99.0.0"/></entry>
    "#;
    assert!(matches!(
        parse_releases_atom(&format!("<feed>{malformed}</feed>")),
        Err(Error::Input(_))
    ));
    let feed = format!(
        r#"<feed>{malformed}<entry><link href = "{}"/></entry></feed>"#,
        release("2.4.0").release_url
    );
    assert_eq!(parse_releases_atom(&feed).unwrap().0, version("2.4.0"));
}

#[test]
fn update_modes_round_trip_through_strings_and_json() {
    use UpdateCheckMode::{Daily, Manual, Off, Weekly};
    assert_eq!(UpdateCheckMode::default(), Manual);
    for (mode, label) in [
        (Off, "off"),
        (Manual, "manual"),
        (Daily, "daily"),
        (Weekly, "weekly"),
    ] {
        assert_eq!(UpdateCheckMode::parse(label).unwrap(), mode);
        assert_eq!(mode.to_string(), label);
        let json = serde_json::to_string(&mode).unwrap();
        assert_eq!(json, format!("\"{label}\""));
        assert_eq!(
            serde_json::from_str::<UpdateCheckMode>(&json).unwrap(),
            mode
        );
    }
    assert!(UpdateCheckMode::parse("hourly").is_err());
    assert!(serde_json::from_str::<UpdateCheckMode>("\"hourly\"").is_err());
}

#[test]
fn automatic_checks_follow_intervals_and_error_deadlines() {
    use UpdateCheckMode::{Daily, Manual, Off, Weekly};
    let empty = UpdateState::default();
    for (mode, due) in [(Daily, true), (Weekly, true), (Off, false), (Manual, false)] {
        assert_eq!(should_auto_check(mode, &empty, 0), due, "{mode}");
    }
    for (mode, interval, backoff) in [
        (Daily, 24 * HOUR, 6 * HOUR),
        (Weekly, 168 * HOUR, 24 * HOUR),
    ] {
        let (last, now) = (100, 100 * HOUR);
        let retry = last + interval + backoff;
        let check = |state: UpdateState, cases: &[(u64, bool)]| {
            for &(time, due) in cases {
                assert_eq!(
                    should_auto_check(mode, &state, time),
                    due,
                    "{mode} {time} {state:?}"
                );
            }
        };
        check(
            UpdateState {
                last_checked_epoch: Some(last),
                ..UpdateState::default()
            },
            &[
                (last - 1, false),
                (last + interval - 1, false),
                (last + interval, true),
            ],
        );
        let mut error = UpdateState {
            last_checked_epoch: Some(last),
            retry_after_epoch: Some(retry),
            last_error: Some("network unavailable".into()),
            ..UpdateState::default()
        };
        let boundary = &[(retry - 1, false), (retry, true)];
        check(error.clone(), boundary);
        for disabled in [Off, Manual] {
            assert!(!should_auto_check(disabled, &error, u64::MAX));
        }
        error.last_checked_epoch = None;
        check(error, boundary);

        let retry_only = UpdateState {
            retry_after_epoch: Some(now + backoff),
            ..UpdateState::default()
        };
        check(retry_only.clone(), &[(now, false), (now - 1, true)]);
        check(
            UpdateState {
                last_checked_epoch: Some(now - HOUR),
                ..retry_only
            },
            &[(now - 1, false)],
        );
        check(
            UpdateState {
                last_checked_epoch: Some(HOUR),
                retry_after_epoch: Some(u64::MAX),
                ..UpdateState::default()
            },
            &[(HOUR - 300, false), (HOUR - 301, true)],
        );
    }
}

#[test]
fn update_state_replaces_existing_state_and_preserves_snapshot_database() {
    let root = temp_dir("update");
    let home = root.join("home");
    let path = UpdateState::path(&home);
    assert_eq!(path, home.join("update-state.json"));
    assert_eq!(UpdateState::load(&path).unwrap(), UpdateState::default());

    let mut state = UpdateState {
        last_checked_epoch: Some(42),
        retry_after_epoch: Some(60),
        last_error: Some("transient error".into()),
        latest_release: Some(release("1.2.3")),
        allow_prerelease: true,
    };
    state.save(&path).unwrap();
    assert_eq!(UpdateState::load(&path).unwrap(), state);

    let db = home.join("shimatsu.sqlite");
    fs::write(&db, b"snapshot database fixture").unwrap();
    state.retry_after_epoch = None;
    state.last_error = None;
    state.save(&path).unwrap();
    assert_eq!(UpdateState::load(&path).unwrap(), state);
    assert_eq!(fs::read(&db).unwrap(), b"snapshot database fixture");
    assert_eq!(fs::read_dir(home).unwrap().count(), 2);
}

#[test]
fn update_state_reports_corruption_and_cleans_up_failed_writes() {
    let root = temp_dir("update");
    let path = UpdateState::path(&root);
    for invalid in [
        "{",
        "[]",
        r#"{"last_checked_epoch":"yesterday"}"#,
        r#"{"latest_release":{"version":"invalid","release_url":"https://github.com"}}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(matches!(UpdateState::load(&path), Err(Error::Input(_))));
        assert_eq!(support::read_text(&path), invalid);
    }
    fs::write(&path, r#"{"allow_prerelease":true,"unknown_field":42}"#).unwrap();
    assert_eq!(
        UpdateState::load(&path).unwrap(),
        UpdateState {
            allow_prerelease: true,
            ..UpdateState::default()
        }
    );

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(matches!(
        UpdateState::default().save(&path),
        Err(Error::Io { .. })
    ));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

#[cfg(not(windows))]
#[test]
fn non_windows_check_install_and_manual_retry_state() {
    use arkos::update::{check_latest_release, install_update, run_manual_check};
    use std::time::UNIX_EPOCH;

    let unsupported = "update check/install is only available on Windows";
    assert!(
        matches!(check_latest_release(), Err(Error::Unsupported(error)) if error == unsupported)
    );
    assert!(matches!(
        install_update(&version("1.1.0"), |_| {}),
        Err(Error::Unsupported(error)) if error == unsupported
    ));

    let root = temp_dir("update");
    let path = UpdateState::path(&root);
    let cached = Some(release("1.2.3"));
    UpdateState {
        latest_release: cached.clone(),
        ..UpdateState::default()
    }
    .save(&path)
    .unwrap();
    let now = || UNIX_EPOCH.elapsed().unwrap().as_secs();
    for (mode, backoff) in [
        (UpdateCheckMode::Daily, 6 * HOUR),
        (UpdateCheckMode::Weekly, 24 * HOUR),
    ] {
        let before = now();
        assert!(matches!(
            run_manual_check(&path, mode),
            Err(Error::Unsupported(_))
        ));
        let state = UpdateState::load(&path).unwrap();
        let retry = state.retry_after_epoch.unwrap();
        assert!((before + backoff..=now() + backoff).contains(&retry));
        assert_eq!(state.latest_release, cached);
        assert_eq!(state.last_error.as_deref(), Some(unsupported));
        assert_eq!(state.last_checked_epoch, None);
    }
}

#[test]
fn asset_helpers_match_release_names_and_urls() {
    let version = version("v1.2.3-rc.1");
    let releases = "https://github.com/mariyaholic/arkos/releases";
    let assets = format!("{releases}/download/v1.2.3-rc.1");
    let installer = "arkos-1.2.3-rc.1-windows-x64-setup.exe";
    assert_eq!(installer_asset_name(&version), installer);
    assert_eq!(
        portable_asset_name(&version),
        "arkos-1.2.3-rc.1-windows-x64.zip"
    );
    assert_eq!(
        installer_download_url(&version),
        format!("{assets}/{installer}")
    );
    assert_eq!(
        checksums_download_url(&version),
        format!("{assets}/SHA256SUMS.txt")
    );
    assert_eq!(latest_release_url(), format!("{releases}/latest"));
}

#[test]
fn download_allowlist_checks_the_entire_authority_and_rejects_ambiguous_urls() {
    for url in [
        "https://github.com",
        "https://GitHub.Com:443/releases",
        "https://objects.githubusercontent.com/path",
        "https://release-assets.githubusercontent.com:443/path?signature=a%2Bb",
        "https://github.com?query=abc",
    ] {
        assert!(is_allowed_download_host(url), "rejected {url:?}");
    }
    for url in [
        "",
        "/mariyaholic/arkos/releases/latest",
        "//github.com/path",
        "https:///github.com/",
        "http://github.com/path",
        "https://github.com.attacker.example/",
        "https://api.github.com/",
        "https://github.com./path",
        "https://github.com.:443/path",
        "https://github.com:444/path",
        "https://github.com:0443/path",
        "https://github.com:/path",
        "https://github.com:443:443",
        "https://github.com:443@attacker.example/",
        "https://user:pass@github.com/",
        "https://@github.com/",
        "https://%67ithub.com/",
        "https://github.com\\@attacker.example/",
        "https://github.com/a\\b",
        "https://github.com /",
        "https://github.com/with space",
        "https://github.com/with\u{2003}space",
        "https://github.com/\r\nheader",
        "https://github.com/\0",
        " https://github.com/",
    ] {
        assert!(!is_allowed_download_host(url), "accepted {url:?}");
    }
}

#[test]
fn redirects_resolve_allowed_locations_against_the_current_origin() {
    let latest = latest_release_url();
    let asset = "https://release-assets.githubusercontent.com/asset";
    for (origin, location, expected) in [
        (
            latest,
            "/mariyaholic/arkos/releases/tag/v2.4.0",
            release("2.4.0").release_url,
        ),
        (
            "https://objects.githubusercontent.com:443/old/path?old=1",
            "/new/path?signature=a%2Bb%2Fc",
            "https://objects.githubusercontent.com:443/new/path?signature=a%2Bb%2Fc".into(),
        ),
        (latest, asset, asset.into()),
        (
            latest,
            "//release-assets.githubusercontent.com/asset",
            asset.into(),
        ),
    ] {
        assert_eq!(
            resolve_redirect_location(origin, location).unwrap(),
            expected
        );
    }
}

#[test]
fn redirects_refuse_untrusted_hosts_downgrades_and_unsafe_paths() {
    for location in [
        "https://example.com/asset",
        "//github.com.example.com/asset",
        "http://github.com/asset",
        "http://release-assets.githubusercontent.com/asset",
        "///github.com/asset",
        "/assets/../secret",
        "/assets/%2e%2E/secret",
        "/assets/..%2fsecret",
        "/assets/%252e%252e/secret",
        "/assets/..%5csecret",
        "/assets/with\nnewline",
        "/assets?value=%0d%0a",
    ] {
        assert!(
            matches!(
                resolve_redirect_location(latest_release_url(), location),
                Err(Error::Refused(_))
            ),
            "accepted {location:?}"
        );
    }
}

#[test]
fn sha256_matches_known_vectors_across_chunk_boundaries() {
    let million = vec![b'a'; 1_000_000];
    for (message, expected) in [
        (&b""[..], "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (&b"abc"[..], ABC_SHA256),
        (&b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"[..],
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
        (&b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"[..],
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"),
        (&million[..], "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"),
    ] {
        for chunk_size in [1, 7, 55, 56, 63, 64, 65, 16 * 1024] {
            let mut hash = Sha256::new();
            for chunk in message.chunks(chunk_size) {
                hash.update(chunk);
                hash.update(&[]);
            }
            assert_eq!(hash.finalize_hex(), expected, "{} bytes in {chunk_size}-byte chunks", message.len());
        }
    }
}

#[test]
fn parses_checksum_modes_bom_crlf_and_skips_bad_lines() {
    let uppercase = ABC_SHA256.to_ascii_uppercase();
    let valid = format!(
        "\u{feff}{uppercase}  arkos.exe\r\n{ABC_SHA256} *portable file.zip\r\n{ABC_SHA256}   leading-space.txt\r\n"
    );
    let malformed = format!(
        "\r\n# comment\r\n123  short.txt\r\n{}  bad-hex\r\n{ABC_SHA256} no-mode\r\n{ABC_SHA256}\t\tbad-separator\r\n{ABC_SHA256} *\r\n{ABC_SHA256}  line\tname\r\n{}é  nonascii",
        "x".repeat(64),
        "a".repeat(63)
    );
    let sums = parse_sha256sums(&(valid + &malformed));
    assert_eq!(sums.len(), 3);
    assert_eq!(sums["arkos.exe"], ABC_SHA256);
    assert_eq!(sums["portable file.zip"], ABC_SHA256);
    assert_eq!(sums[" leading-space.txt"], ABC_SHA256);
    assert!(parse_sha256sums("").is_empty());
}

#[test]
fn verifies_checksum_and_rejects_tampering_or_invalid_hashes() {
    assert!(verify_sha256(&b"abc"[..], ABC_SHA256).unwrap());
    assert!(verify_sha256(&b"abc"[..], &ABC_SHA256.to_ascii_uppercase()).unwrap());
    assert!(!verify_sha256(&b"abd"[..], ABC_SHA256).unwrap());
    assert!(!verify_sha256(&b"abc"[..], "short").unwrap());
    assert!(!verify_sha256(&b"abc"[..], &"g".repeat(64)).unwrap());
}

#[test]
fn installer_winget_and_release_workflow_agree_on_identity_and_assets() {
    let installer = include_str!("../installer/arkos.iss");
    let winget_installer = include_str!("../packaging/winget/Mariyaholic.Arkos.installer.yaml");
    let winget_version = include_str!("../packaging/winget/Mariyaholic.Arkos.yaml");
    let winget_locale = include_str!("../packaging/winget/Mariyaholic.Arkos.locale.en-US.yaml");
    let workflow = include_str!("../.github/workflows/release.yml");
    let smoke = include_str!("../scripts/check-installed-upgrade.ps1");

    let app_id = installer
        .lines()
        .find_map(|line| line.strip_prefix("AppId={{"))
        .unwrap();
    assert_eq!(app_id, "A7E4C91B-3F2D-4B8E-9A61-7C3D5E2F1B84}");
    assert!(winget_installer.contains(&format!("ProductCode: '{{{app_id}_is1'")));
    assert!(smoke.contains(&format!("{{{app_id}_is1")));
    assert!(installer.contains("PrivilegesRequired=lowest"));
    assert!(installer.contains("Flags: unchecked"));
    assert!(winget_installer.contains("Scope: user"));
    assert!(winget_installer.contains("InstallerType: inno"));
    assert!(winget_installer.contains("InstallerUrl: '{{INSTALLER_URL}}'"));
    assert!(winget_installer.contains("InstallerSha256: '{{SHA256}}'"));
    for manifest in [winget_version, winget_installer, winget_locale] {
        assert!(manifest.contains("PackageIdentifier: Mariyaholic.Arkos"));
        assert!(manifest.contains("PackageVersion: '{{VERSION}}'"));
    }
    assert!(winget_version.contains("DefaultLocale: en-US"));
    assert!(winget_locale.contains("PackageLocale: en-US"));
    assert!(winget_locale.contains("ManifestType: defaultLocale"));

    let version = version("1.2.3");
    assert!(installer.contains(&format!(
        "OutputBaseFilename={}",
        installer_asset_name(&version)
            .trim_end_matches(".exe")
            .replace("1.2.3", "{#MyAppVersion}")
    )));
    for asset in [
        installer_asset_name(&version),
        portable_asset_name(&version),
    ] {
        assert!(workflow.contains(&asset.replace("1.2.3", "*")));
    }
    assert!(workflow.contains("target/dist/SHA256SUMS.txt"));
    assert!(workflow.contains("check-installed-upgrade.ps1"));
    assert!(smoke.contains("'update', '--status', '--json'"));
}
