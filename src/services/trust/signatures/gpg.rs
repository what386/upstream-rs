use std::{
    fs,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

use crate::utils::subprocess::run_command_output;

use super::{SignatureScheme, SignatureVerificationStatus};

const SIGNATURE_HEADER: &[u8] = b"-----BEGIN PGP SIGNATURE-----";

pub(super) fn is_gpg_candidate(name: &str) -> bool {
    name.ends_with(".asc") || (name.ends_with(".sig") && !name.ends_with(".cosign.sig"))
}

pub(super) fn is_gpg_signature(path: &Path, name: &str) -> Result<bool> {
    if name.ends_with(".asc") {
        return Ok(true);
    }

    if !is_gpg_candidate(name) {
        return Ok(false);
    }

    let mut prefix = [0; 64];
    let size = fs::File::open(path)?.read(&mut prefix)?;
    let prefix = prefix[..size].trim_ascii_start();
    // Old and new OpenPGP packet headers for a signature packet (tag 2).
    Ok(prefix.starts_with(SIGNATURE_HEADER) || matches!(prefix.first(), Some(0x88..=0x8a | 0xc2)))
}

pub(super) fn verify_gpg_signature(
    payload: &Path,
    signature: &Path,
) -> Result<SignatureVerificationStatus> {
    verify_with_gpg(&mut Command::new("gpg"), payload, signature)
}

fn verify_with_gpg(
    command: &mut Command,
    payload: &Path,
    signature: &Path,
) -> Result<SignatureVerificationStatus> {
    command
        .args([
            "--batch",
            "--no-tty",
            "--no-auto-key-import",
            "--no-auto-key-retrieve",
            "--no-auto-key-locate",
            "--status-fd",
            "1",
            "--verify",
            "--",
        ])
        .arg(signature)
        .arg(payload)
        .stdin(Stdio::null());

    let output = match run_command_output(command) {
        Ok(output) => output,
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
        {
            tracing::debug!("OpenPGP verification requires gpg on PATH");
            return Ok(SignatureVerificationStatus::NoTrustedKeyMatched);
        }
        Err(error) => return Err(error).context("Failed to run gpg"),
    };

    Ok(verification_status(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
    ))
}

fn verification_status(success: bool, report: &str) -> SignatureVerificationStatus {
    let statuses: Vec<_> = report
        .lines()
        .filter_map(|line| line.strip_prefix("[GNUPG:] "))
        .collect();

    if statuses.iter().any(|status| {
        matches!(
            keyword(status),
            "BADSIG" | "EXPSIG" | "EXPKEYSIG" | "REVKEYSIG" | "NODATA"
        )
    }) {
        return SignatureVerificationStatus::InvalidSignature;
    }

    let mut saw_valid = false;
    if success {
        for signature in statuses.split(|line| keyword(line) == "NEWSIG") {
            let Some(fingerprint) = signature.iter().find_map(|status| {
                let mut fields = status.strip_prefix("VALIDSIG ")?.split_whitespace();
                let fingerprint = fields.next()?;
                // Class 00 signs exact bytes. Class 01 canonicalizes text.
                (fields.nth(7) == Some("00")).then_some(fingerprint)
            }) else {
                continue;
            };

            saw_valid = true;
            // Trust belongs to this signature, not another signature in the file.
            if signature
                .iter()
                .any(|status| matches!(keyword(status), "TRUST_FULLY" | "TRUST_ULTIMATE"))
            {
                return SignatureVerificationStatus::Verified {
                    scheme: SignatureScheme::Gpg,
                    key_id: Some(fingerprint.to_owned()),
                    signature_asset: String::new(),
                };
            }
        }
    }

    if saw_valid || statuses.iter().any(|status| keyword(status) == "NO_PUBKEY") {
        SignatureVerificationStatus::NoTrustedKeyMatched
    } else {
        SignatureVerificationStatus::InvalidSignature
    }
}

fn keyword(status: &str) -> &str {
    status.split_once(' ').map_or(status, |(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_valid_bytes_and_trust_on_the_same_signature() {
        let report = "[GNUPG:] NEWSIG
[GNUPG:] VALIDSIG binary 2026-01-01 1 0 4 0 1 10 00
[GNUPG:] TRUST_UNDEFINED 0 pgp
[GNUPG:] NEWSIG
[GNUPG:] VALIDSIG text 2026-01-01 1 0 4 0 1 10 01
[GNUPG:] TRUST_FULLY 0 pgp";

        assert!(matches!(
            verification_status(true, report),
            SignatureVerificationStatus::NoTrustedKeyMatched
        ));

        let trusted = report.replace("TRUST_UNDEFINED", "TRUST_FULLY");
        assert!(matches!(
            verification_status(true, &trusted),
            SignatureVerificationStatus::Verified { key_id: Some(id), .. } if id == "binary"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn verifies_detached_signatures_against_the_selected_keyring() {
        use crate::utils::filesystem::create_temp_dir;

        struct Keyring(tempfile::TempDir);

        impl Keyring {
            fn new() -> Self {
                // GnuPG appends its socket names to the home path on some systems.
                Self(create_temp_dir(Path::new("/tmp"), "up-gpg-").unwrap())
            }

            fn command(&self) -> Command {
                let mut command = Command::new("gpg");
                command.env("GNUPGHOME", self.0.path()).args([
                    "--no-options",
                    "--batch",
                    "--no-tty",
                ]);
                command
            }
        }

        impl Drop for Keyring {
            fn drop(&mut self) {
                let _ = Command::new("gpgconf")
                    .arg("--homedir")
                    .arg(self.0.path())
                    .args(["--kill", "all"])
                    .output();
            }
        }

        fn run(command: &mut Command) -> Vec<u8> {
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{command:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );

            output.stdout
        }

        match Command::new("gpg").arg("--version").output() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            result => assert!(result.unwrap().status.success()),
        }

        let signer = Keyring::new();
        let verifier = Keyring::new();
        run(signer.command().args([
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-generate-key",
            "Release Fixture <fixture@example.invalid>",
            "ed25519",
            "sign",
            "0",
        ]));

        let publisher = signer.0.path().join("publisher.asc");
        fs::write(
            &publisher,
            run(signer.command().args(["--armor", "--export"])),
        )
        .unwrap();
        run(verifier.command().arg("--import").arg(&publisher));
        let listing = run(signer.command().args(["--with-colons", "--list-keys"]));
        let fingerprint = std::str::from_utf8(&listing)
            .unwrap()
            .lines()
            .find(|line| line.starts_with("fpr:"))
            .and_then(|line| line.split(':').nth(9))
            .unwrap();

        let payload = signer.0.path().join("tool.bin");
        let binary = signer.0.path().join("tool.bin.sig");
        let armored = signer.0.path().join("tool.bin.asc");
        fs::write(&payload, b"original release").unwrap();
        for (signature, armor) in [(&binary, false), (&armored, true)] {
            let mut command = signer.command();
            if armor {
                command.arg("--armor");
            }

            run(command
                .args(["--pinentry-mode", "loopback", "--detach-sign", "--output"])
                .arg(signature)
                .arg(&payload));
            assert!(
                is_gpg_signature(signature, signature.file_name().unwrap().to_str().unwrap())
                    .unwrap()
            );
        }

        assert!(matches!(
            verify_with_gpg(&mut verifier.command(), &payload, &binary).unwrap(),
            SignatureVerificationStatus::NoTrustedKeyMatched
        ));

        let ownertrust = verifier.0.path().join("ownertrust.txt");
        fs::write(&ownertrust, format!("{fingerprint}:6:\n")).unwrap();
        run(verifier
            .command()
            .arg("--import-ownertrust")
            .arg(ownertrust));

        for signature in [&binary, &armored] {
            assert!(matches!(
                verify_with_gpg(&mut verifier.command(), &payload, signature).unwrap(),
                SignatureVerificationStatus::Verified { scheme: SignatureScheme::Gpg, key_id: Some(id), .. }
                    if id == fingerprint
            ));
        }

        fs::write(&payload, b"tampered release").unwrap();
        assert!(matches!(
            verify_with_gpg(&mut verifier.command(), &payload, &armored).unwrap(),
            SignatureVerificationStatus::InvalidSignature
        ));
    }
}
