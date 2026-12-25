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
