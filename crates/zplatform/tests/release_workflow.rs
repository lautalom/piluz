//! Checks on `.github/workflows/release.yml` that only show up on a real macOS release run.

use std::path::Path;

/// The steps of the `build` job as `(name or uses line, whole step text)`, in order.
fn build_steps(workflow: &str) -> Vec<(String, String)> {
    let build = workflow.split("\n  publish:\n").next().unwrap_or_default();
    build
        .split("\n      - ")
        .skip(1)
        .map(|step| {
            let title = step.lines().next().unwrap_or_default().to_owned();
            (title, step.to_owned())
        })
        .collect()
}

#[test]
fn the_signing_keychain_is_deleted_right_after_packaging() -> Result<(), Box<dyn std::error::Error>>
{
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let workflow = std::fs::read_to_string(path)?;
    let steps = build_steps(&workflow);
    let position = |title: &str| steps.iter().position(|(t, _)| t == title);

    let import = position("name: Import the Developer ID certificate").ok_or("no import step")?;
    let package = position("name: Package (macOS)").ok_or("no macOS package step")?;
    assert!(import < package);
    let (title, cleanup) = steps.get(package + 1).ok_or("no step after packaging")?;
    assert_eq!(title, "name: Delete the signing keychain");
    // `always()` runs it after a failed import, notarization, or package step too.
    assert!(
        cleanup.contains("if: always() && runner.os == 'macOS' && env.HAS_MAC_CERT == 'true'"),
        "{cleanup}"
    );
    let keychain = "\"$RUNNER_TEMP/release.keychain-db\"";
    // The file goes too when `security` cannot delete a half-created keychain.
    assert!(
        cleanup.contains(&format!(
            "security delete-keychain {keychain} || true\n          rm -f {keychain}\n"
        )),
        "{cleanup}"
    );
    assert!(
        cleanup.contains("security list-keychains -d user -s login.keychain-db"),
        "{cleanup}"
    );
    // The step deletes the file the import step created.
    assert!(steps[import].1.contains(&format!("keychain={keychain}")));
    Ok(())
}

#[test]
fn the_build_and_the_signed_manifest_name_the_same_channel()
-> Result<(), Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let workflow = std::fs::read_to_string(path)?;
    let steps = build_steps(&workflow);
    let position = |title: &str| steps.iter().position(|(t, _)| t == title);
    let check =
        position("name: Check the tag against the workspace version").ok_or("no tag check step")?;
    let build = position("name: Release build").ok_or("no build step")?;
    assert!(check < build);
    // `--version` prints this channel, and an installed Piluz compares it with the manifest's.
    let rule = "channel=stable\n          if [[ \"$version\" == *-* ]]; then channel=beta; fi\n";
    assert_eq!(workflow.matches(rule).count(), 2, "one rule for both");
    let tag = &steps[check].1;
    assert!(tag.contains(rule), "{tag}");
    assert!(
        tag.contains("echo \"PILUZ_UPDATE_CHANNEL=$channel\" >>\"$GITHUB_ENV\""),
        "{tag}"
    );
    // rune-update's Linux installer looks up the last two.
    for target in ["linux-x86_64", "linux-x86_64-zst", "linux-x64-zst"] {
        let signed = format!("--target \"{target}=dist/$linux@$url/$linux\"");
        assert!(workflow.contains(&signed), "{target}");
    }
    Ok(())
}

/// Piluz links the release notes only when they are on the manifest's origin, and a copy that
/// cannot update itself has nothing else to offer.
#[test]
fn the_signed_manifest_links_the_release_notes() -> Result<(), Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let workflow = std::fs::read_to_string(path)?;
    let (_, sign) = workflow
        .split_once("rune-update-sign manifest \\\n")
        .ok_or("no signing command")?;
    let (command, _) = sign
        .split_once("--out dist/latest.json\n")
        .ok_or("the signing command writes no manifest")?;
    let notes = command
        .split_once("--notes \"")
        .and_then(|(_, rest)| rest.split_once("\" \\\n"))
        .map(|(notes, _)| notes)
        .ok_or("the signing command has no --notes")?;
    assert_eq!(
        notes,
        "https://github.com/$GITHUB_REPOSITORY/releases/tag/$GITHUB_REF_NAME"
    );
    // `latest.json` is an asset of the release that `$url` names.
    let (_, base) = workflow
        .split_once("\n          url=\"")
        .ok_or("no asset URL")?;
    let (base, _) = base.split_once("\"\n").ok_or("no asset URL")?;
    let origin = |url: &str| url::Url::parse(url).map(|url| url.origin());
    assert_eq!(origin(notes)?, origin(base)?);
    Ok(())
}

/// The `Draft the GitHub release` step of the `publish` job, and the text of the job before its
/// steps.
fn draft_step(workflow: &str) -> Option<(&str, &str)> {
    let (_, publish) = workflow.split_once("\n  publish:\n")?;
    let (head, _) = publish.split_once("\n    steps:\n")?;
    let (_, draft) = publish.split_once("\n      - name: Draft the GitHub release\n")?;
    let draft = draft.split("\n      - ").next()?;
    Some((head, draft))
}

/// An ad-hoc signed app fails `spctl --assess`, so the notes only suggest it for a build that the
/// `build` job signed with the certificate.
#[test]
fn the_release_notes_match_how_the_macos_app_was_signed() -> Result<(), Box<dyn std::error::Error>>
{
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let workflow = std::fs::read_to_string(path)?;
    let (head, draft) = draft_step(&workflow).ok_or("no draft step")?;
    let has_cert = "      HAS_MAC_CERT: ${{ secrets.MACOS_CERTIFICATE_P12 != '' }}\n";
    let has_notary = "      HAS_NOTARY: ${{ secrets.APPLE_ID != '' }}\n";
    assert_eq!(workflow.matches(has_cert).count(), 2, "one rule for both");
    assert_eq!(workflow.matches(has_notary).count(), 2, "one rule for both");
    let (_, job_env) = head.split_once("\n    env:\n").ok_or("no job env")?;
    let job_env = format!("{job_env}\n");
    assert!(job_env.contains(has_cert), "{head}");
    assert!(job_env.contains(has_notary), "{head}");

    let (common, rest) = draft
        .split_once(
            "\n          if [[ \"$HAS_MAC_CERT\" == true && \"$HAS_NOTARY\" == true ]]; then\n",
        )
        .ok_or("the notes do not depend on HAS_MAC_CERT and HAS_NOTARY")?;
    let (signed, rest) = rest
        .split_once("\n          else\n")
        .ok_or("no else branch")?;
    let (unnotarized, rest) = rest.split_once("\n          fi\n").ok_or("no fi")?;
    let assess = "spctl --assess --type execute --verbose=2 /Applications/Piluz.app\n";
    let unblock = "xattr -dr com.apple.quarantine /Applications/Piluz.app\n";
    assert!(
        signed.contains(assess) && !signed.contains("xattr"),
        "{signed}"
    );
    assert!(
        unnotarized.contains(unblock) && !unnotarized.contains("spctl"),
        "{unnotarized}"
    );
    for both in [common, rest] {
        assert!(!both.contains("spctl") && !both.contains("xattr"), "{both}");
    }
    Ok(())
}

/// Runs the part of the draft step that writes the notes, for every combination of certificate
/// and notarization credentials.
#[cfg(unix)]
#[test]
fn the_release_notes_are_written_for_both_kinds_of_build() -> Result<(), Box<dyn std::error::Error>>
{
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/release.yml");
    let workflow = std::fs::read_to_string(path)?;
    let (_, draft) = draft_step(&workflow).ok_or("no draft step")?;
    let (_, script) = draft.split_once("        run: |\n").ok_or("no script")?;
    // What follows calls `gh`.
    let (script, _) = script
        .split_once("          tag=\"$GITHUB_REF_NAME\"\n")
        .ok_or("the notes are not written before the tag is read")?;
    assert!(!script.contains("gh "), "{script}");
    let script: String = script
        .lines()
        .map(|line| format!("{}\n", line.strip_prefix("          ").unwrap_or(line)))
        .collect();

    let notes = |has_cert: &str, has_notary: &str| -> Result<String, Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        // GitHub runs a step that names no shell with `bash -e`. `-u` catches a misspelled name.
        let status = std::process::Command::new("bash")
            .args(["-euc", &script])
            .env("RUNNER_TEMP", temp.path())
            .env("HAS_MAC_CERT", has_cert)
            .env("HAS_NOTARY", has_notary)
            .status()?;
        assert!(status.success(), "{status}");
        Ok(std::fs::read_to_string(temp.path().join("notes.md"))?)
    };
    let signed = notes("true", "true")?;
    let cert_only = notes("true", "false")?;
    let adhoc_runs = [notes("false", "true")?, notes("false", "false")?];
    for text in std::iter::once(&signed)
        .chain(std::iter::once(&cert_only))
        .chain(adhoc_runs.iter())
    {
        for part in [
            "\nsha256sum -c SHA256SUMS.txt\n",
            "\nshasum -a 256 -c SHA256SUMS.txt\n",
            "\nGet-FileHash -Algorithm SHA256 piluz-*.zip\n",
            "\nThe Windows executable has no Authenticode signature",
        ] {
            assert!(text.contains(part), "no {part:?} in {text}");
        }
        assert_eq!(text.matches("```").count() % 2, 0, "{text}");
        assert!(!text.contains("NOTES"), "{text}");
    }
    let assess =
        "\n```sh\nspctl --assess --type execute --verbose=2 /Applications/Piluz.app\n```\n";
    let unblock = "\n```sh\nxattr -dr com.apple.quarantine /Applications/Piluz.app\n```\n";
    assert!(signed.ends_with(assess), "{signed}");
    assert!(
        !signed.contains("xattr")
            && !signed.contains("not notarized")
            && !signed.contains("Keychain")
    );
    assert!(cert_only.ends_with(unblock), "{cert_only}");
    assert!(
        !cert_only.contains("spctl")
            && !cert_only.contains("Keychain")
            && !cert_only.contains("ad-hoc signed")
    );
    for part in [
        "not notarized with an Apple Developer ID",
        "System Settings -> Privacy & Security",
        "Open Anyway",
    ] {
        assert!(cert_only.contains(part), "no {part:?} in {cert_only}");
    }
    for unnotarized in &adhoc_runs {
        assert!(unnotarized.contains(unblock), "{unnotarized}");
        assert!(!unnotarized.contains("spctl"), "{unnotarized}");
        for part in [
            "not notarized with an Apple Developer ID",
            "System Settings -> Privacy & Security",
            "Open Anyway",
            "ad-hoc signed",
            "Keychain",
            "Always Allow",
        ] {
            assert!(unnotarized.contains(part), "no {part:?} in {unnotarized}");
        }
    }
    Ok(())
}
