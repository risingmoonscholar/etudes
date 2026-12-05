//! What pack refuses to put in an archive: files that look like secrets.
//!
//! Two tests, both cheap and both before any archive exists. A name test on
//! every file that would be packed, and a content test on the first 64 bytes
//! of each regular file, which catches a PEM private key under any name. The
//! name test compares without regard to case, as the default macOS volume
//! does.

/// The most bytes read from any file to look for a private key.
pub const PREFIX_BYTES: usize = 64;

/// `.env` templates that hold no values and are meant to be shared.
const ENV_TEMPLATES: &[&str] = &["example", "sample", "template", "dist"];

/// Suffixes of private key and key store files.
const KEY_SUFFIXES: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".jks", ".ppk"];

/// SSH private keys by their default names.
const SSH_KEYS: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

/// Files that hold credentials by name.
const CREDENTIAL_FILES: &[&str] = &[
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".htpasswd",
    "credentials.json",
    "secrets.yaml",
    "secrets.yml",
    "secrets.json",
    "kubeconfig",
];

/// Why a path looks like a secret, by its name alone. `path` is relative and
/// `/`-separated.
pub fn by_name(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if name.ends_with(".pub") {
        return None;
    }
    if name == ".env" {
        return Some("environment file");
    }
    if let Some(variant) = name.strip_prefix(".env.") {
        if ENV_TEMPLATES.contains(&variant) {
            return None;
        }
        return Some("environment file");
    }
    if SSH_KEYS.contains(&name) {
        return Some("private key");
    }
    if KEY_SUFFIXES
        .iter()
        .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
    {
        return Some("private key");
    }
    if CREDENTIAL_FILES.contains(&name) {
        return Some("credentials");
    }
    if name.starts_with("service-account") && name.ends_with(".json") {
        return Some("credentials");
    }
    if name == "credentials"
        && (lower == ".aws/credentials" || lower.ends_with("/.aws/credentials"))
    {
        return Some("credentials");
    }
    // A cluster's address, user and token or client key, under kubectl's
    // default name (~/.kube/config) or as a named *.kubeconfig file.
    if name.ends_with(".kubeconfig")
        || (name == "config" && (lower == ".kube/config" || lower.ends_with("/.kube/config")))
    {
        return Some("credentials");
    }
    None
}

/// Whether the first bytes of a file begin a PEM private key.
pub fn by_prefix(prefix: &[u8]) -> bool {
    let prefix = &prefix[..prefix.len().min(PREFIX_BYTES)];
    prefix.starts_with(b"-----BEGIN ")
        && prefix
            .windows(b"PRIVATE KEY-----".len())
            .any(|window| window == b"PRIVATE KEY-----")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_files_but_not_their_templates() {
        for path in [".env", "app/.env", ".env.local", ".env.production", ".ENV"] {
            assert_eq!(by_name(path), Some("environment file"), "{path}");
        }
        for path in [
            ".env.example",
            "x/.env.sample",
            ".env.template",
            ".env.dist",
            "env",
            "my.env",
        ] {
            assert_eq!(by_name(path), None, "{path}");
        }
    }

    #[test]
    fn private_keys_but_not_public_ones() {
        for path in [
            "id_rsa",
            "home/.ssh/id_ed25519",
            "server.pem",
            "tls.KEY",
            "a.p12",
            "b.pfx",
            "c.jks",
            "d.ppk",
            "id_ecdsa",
            "id_dsa",
        ] {
            assert_eq!(by_name(path), Some("private key"), "{path}");
        }
        for path in [
            "id_rsa.pub",
            "server.pem.pub",
            "keys",
            "keynote",
            ".pem",
            "monkey",
        ] {
            assert_eq!(by_name(path), None, "{path}");
        }
    }

    #[test]
    fn credential_files_by_name() {
        for path in [
            ".npmrc",
            ".pypirc",
            ".netrc",
            ".htpasswd",
            "credentials.json",
            "service-account.json",
            "gcp/service-account-prod.json",
            ".aws/credentials",
            "home/.aws/credentials",
            "secrets.yaml",
            "secrets.yml",
            "config/secrets.json",
            "kubeconfig",
            "ops/KubeConfig",
            "staging.kubeconfig",
            ".kubeconfig",
            ".kube/config",
            "home/.kube/config",
        ] {
            assert_eq!(by_name(path), Some("credentials"), "{path}");
        }
        for path in [
            "credentials",
            "aws/credentials",
            "service-account.yaml",
            "secrets.toml",
            "my-secrets.json",
            "config",
            "kube/config",
            ".kube/config.bak",
            ".git/config",
            "kubeconfig.md",
        ] {
            assert_eq!(by_name(path), None, "{path}");
        }
    }

    #[test]
    fn a_pem_private_key_is_found_by_its_first_bytes() {
        assert!(by_prefix(b"-----BEGIN RSA PRIVATE KEY-----\nMIIE"));
        assert!(by_prefix(b"-----BEGIN OPENSSH PRIVATE KEY-----\n"));
        assert!(by_prefix(b"-----BEGIN ENCRYPTED PRIVATE KEY-----"));
        assert!(by_prefix(b"-----BEGIN PRIVATE KEY-----"));
        assert!(!by_prefix(b"-----BEGIN PUBLIC KEY-----\n"));
        assert!(!by_prefix(b"-----BEGIN CERTIFICATE-----\n"));
        assert!(!by_prefix(b"text -----BEGIN RSA PRIVATE KEY-----"));
        assert!(!by_prefix(b""));
        // Past the first 64 bytes, nothing is looked at.
        let mut late = b"-----BEGIN ".to_vec();
        late.extend(std::iter::repeat_n(b'X', 60));
        late.extend_from_slice(b"PRIVATE KEY-----");
        assert!(!by_prefix(&late));
    }
}
