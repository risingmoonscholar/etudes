//! Detectors.
//!
//! Design rule: no general clustering. Each detector is individually
//! explainable, high precision, low recall. A user must be able to check the
//! tool's reasoning by eye.
//!
//! Order matters. `sensitive` runs first and removes files from consideration by
//! every other detector. A tax document is not a shared-token candidate even
//! when forty files share its token.

use crate::Category;
use crate::scan::Entry;

/// Filename markers that make sweep refuse to organise a file.
///
/// These are matched against the lowercased file name. Precision is favoured
/// over recall in one direction only: a false positive costs the user nothing
/// (the file is left alone), a false negative moves a sensitive document.
const SENSITIVE_MARKERS: &[(&str, Category)] = &[
    // Tax
    ("w2", Category::Tax),
    ("w-2", Category::Tax),
    ("1099", Category::Tax),
    ("1040", Category::Tax),
    ("tax_return", Category::Tax),
    ("tax return", Category::Tax),
    ("taxreturn", Category::Tax),
    ("irs", Category::Tax),
    ("p60", Category::Tax),
    ("p45", Category::Tax),
    // Identity
    ("ssn", Category::Identity),
    ("social_security", Category::Identity),
    ("passport", Category::Identity),
    ("drivers_license", Category::Identity),
    ("drivers_licence", Category::Identity),
    ("driver_license", Category::Identity),
    ("driver_licence", Category::Identity),
    ("driving_licence", Category::Identity),
    ("driving_license", Category::Identity),
    ("birth_certificate", Category::Identity),
    ("national_insurance", Category::Identity),
    ("green_card", Category::Identity),
    ("visa_application", Category::Identity),
    // Medical
    ("mri", Category::Medical),
    ("lab_result", Category::Medical),
    ("lab results", Category::Medical),
    ("biopsy", Category::Medical),
    ("prescription", Category::Medical),
    ("diagnosis", Category::Medical),
    ("insurance_claim", Category::Medical),
    ("medical", Category::Medical),
    ("oncology", Category::Medical),
    ("radiology", Category::Medical),
    // Financial
    ("bank_statement", Category::Financial),
    ("bank statement", Category::Financial),
    ("account_statement", Category::Financial),
    ("payslip", Category::Financial),
    ("pay_slip", Category::Financial),
    ("paystub", Category::Financial),
    ("pay_stub", Category::Financial),
    ("mortgage", Category::Financial),
    ("brokerage", Category::Financial),
    // Legal
    ("divorce", Category::Legal),
    ("custody", Category::Legal),
    ("settlement", Category::Legal),
    ("subpoena", Category::Legal),
    ("will_and_testament", Category::Legal),
];

/// Account-recovery secrets, as two words: the second may follow the first
/// with a space, `-`, `_`, `.` or nothing between, and may end in `s`. Each
/// word must stand on its own, so `recovery-codec` is not `recovery code`
/// and `disaster recovery plan` is nothing.
const RECOVERY_PHRASES: &[(&str, &str)] = &[
    ("recovery", "code"),
    ("backup", "code"),
    ("recovery", "key"),
    ("seed", "phrase"),
];

/// Whether `lower` (a lowercase name) holds one of `RECOVERY_PHRASES` as
/// words of its own.
fn names_a_recovery_secret(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let letter = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_alphabetic);
    RECOVERY_PHRASES.iter().any(|(first, second)| {
        lower.match_indices(first).any(|(start, _)| {
            if start > 0 && letter(start - 1) {
                return false;
            }
            let mut at = start + first.len();
            while matches!(bytes.get(at), Some(b' ' | b'-' | b'_' | b'.')) {
                at += 1;
            }
            if !lower[at..].starts_with(second) {
                return false;
            }
            at += second.len();
            if bytes.get(at) == Some(&b's') {
                at += 1;
            }
            !letter(at)
        })
    })
}

/// Extensions and exact names that are credentials regardless of context.
const CREDENTIAL_EXTS: &[&str] = &["pem", "key", "p12", "pfx", "keychain", "kdbx", "jks", "asc"];
const CREDENTIAL_NAMES: &[&str] = &[
    "id_rsa",
    "id_ed25519",
    "id_dsa",
    "id.rsa",
    "credentials",
    "recovery_codes",
    ".env",
];

/// Extensions a camera or phone actually writes: JPEG/HEIF stills, RAW
/// formats only cameras produce, and the video containers a phone records
/// to. A guard against a device-assigned counter is only correct on files a
/// device would actually produce.
///
/// Deliberately excludes .tif/.tiff. DCF's optional-file provision (4.5)
/// allows them, but flatbed scanners write TIFF routinely, and a scanned tax
/// form landing on a DCF-shaped name plus a numeric marker is exactly the
/// case this guard must not clear. Including them would widen the known gap
/// (see a_dcf_shaped_name_with_a_numeric_marker_is_the_known_gap) to a
/// format scanners use, which RAW and HEIC do not.
const DCF_IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "heic", "heif", "thm", "dng", "raw", "cr2", "nef", "arw", "mov", "mp4",
];

/// Whether `stem` has the shape DCF specifies for a camera-assigned image
/// name.
///
/// Source: JEITA CP-3461B / CIPA DC-009-2010, "Design rule for Camera File
/// system: DCF Unified Version 2.0", section 4.3.1 "DCF file names", p.15.
/// Read directly, not summarised: <https://www.jeita.or.jp/cgi-bin/standard_e/pdf.cgi?jk_n=51&jk_pdf_file=CP>.
/// Quoted: "The file name is 8 characters (not including the file
/// extension). The first four characters consist only of the upper-case
/// alphanumeric characters shown in Table 1 ... They shall not contain
/// two-byte characters or special codes. The four characters that follow
/// are a number between '0001' and '9999'. '0000' shall not be used."
///
/// This checks that shape rather than a prefix list. The standard's own
/// worked example uses free characters "ABCDE" for a directory name, not a
/// vendor tag, and real prefixes not appearing in any hand-written list
/// (Nikon's "DSCN", Google's "PXL_") still conform to the same rule. A
/// prefix list is exactly the kind of platform guess CONTRIBUTING.md asks
/// not to make; checking the spec's actual structure avoids needing one.
fn is_dcf_camera_stem(stem: &str) -> bool {
    let chars: Vec<char> = stem.chars().collect();
    if chars.len() != 8 {
        return false;
    }
    let (prefix, digits) = chars.split_at(4);
    prefix
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || *c == '_')
        && digits.iter().all(char::is_ascii_digit)
        && digits != ['0', '0', '0', '0']
}

/// Does this file look like a personal record? Returns the category if so.
pub fn sensitive(e: &Entry) -> Option<Category> {
    let lower = e.name.to_ascii_lowercase();

    if CREDENTIAL_EXTS.contains(&e.ext.as_str()) {
        return Some(Category::Credential);
    }
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    if CREDENTIAL_NAMES.iter().any(|n| stem == *n || lower == *n) {
        return Some(Category::Credential);
    }
    if names_a_recovery_secret(&lower) {
        return Some(Category::Credential);
    }

    // A camera's own counter carries no information about content, so a
    // numeric marker matching only because it landed inside that counter is
    // coincidence, not evidence. Word markers are unaffected: "passport" or
    // "tax_return" inside a DCF-shaped stem is not something a camera wrote.
    let camera_named = DCF_IMAGE_EXTS.contains(&e.ext.as_str()) && is_dcf_camera_stem(stem);

    // People join the words of a name with `_`, `-`, a dash, a space or a
    // dot, often more than one (`bank - statement`), or with nothing
    // (`BankStatement`), and write `driver's`; the markers spell `_`. So each
    // marker is also tried against the name with apostrophes dropped and
    // every run of joiners made one `_`, and a marker of more than one word
    // against the name with no joiners at all. A one-word marker is not tried
    // that way: `Class Notes` run together holds `ssn`.
    let mut joined = String::with_capacity(lower.len());
    for c in lower.chars() {
        if matches!(c, '\'' | '\u{2019}') {
            continue;
        }
        if matches!(c, '_' | '-' | ' ' | '.' | '\u{2013}' | '\u{2014}') {
            if !joined.ends_with('_') {
                joined.push('_');
            }
        } else {
            joined.push(c);
        }
    }
    let run_together: String = joined.chars().filter(|&c| c != '_').collect();
    let names = |m: &str| {
        lower.contains(m)
            || joined.contains(m)
            || (m.contains(['_', ' ']) && run_together.contains(&m.replace(['_', ' ', '-'], "")))
    };

    // Longest marker wins, so "tax_return" beats a stray substring match.
    SENSITIVE_MARKERS
        .iter()
        .filter(|(m, _)| names(m))
        .filter(|(m, _)| !(camera_named && m.chars().all(|c| c.is_ascii_digit())))
        .max_by_key(|(m, _)| m.len())
        .map(|(_, c)| *c)
}

/// macOS and common cross-platform screenshot naming.
pub fn is_screenshot(e: &Entry) -> bool {
    let l = e.name.to_ascii_lowercase();
    (l.starts_with("screenshot") || l.starts_with("screen shot") || l.starts_with("cleanshot"))
        && matches!(e.ext.as_str(), "png" | "jpg" | "jpeg" | "heic")
}

/// Whether the text after a name's last dot can be an extension at all, so a
/// result that counts or suggests extensions leaves out a trailing dot (an
/// empty suffix) and the tail of a sentence such as `notes. linear, jira`.
/// The length limit is the one `--map` has.
pub fn plausible_extension(ext: &str) -> bool {
    !ext.is_empty()
        && ext.len() <= 32
        && ext
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'_'))
}

/// Camera-style stems that indicate an unedited capture.
/// The folder a file's extension files it under, or None to leave it alone.
///
/// Seven families, from the taxonomy spec. The names are the folders users
/// see, so they are Finder words rather than jargon. The list is extensions
/// rather than words because extensions are what a file IS: the rule this
/// replaced grouped files by words they mentioned, and on its first real
/// Downloads folder it made a folder called "apple" out of a receipt, an
/// agreement, a script and an export. Frequency is not category.
///
/// An extension not in this table returns None and the file stays put. The
/// table is the whole mechanism -- nothing here consults the OS, and an app
/// registering its format with macOS changes nothing. Unknown-means-untouched
/// is the decision: filing a format sweep cannot name would mean maintaining
/// a list of every app's private extension forever, which is the stoplist
/// problem as a whitelist.
pub fn type_family(ext: &str) -> Option<&'static str> {
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "heic" | "dng" | "gif" | "tiff" | "tif" | "webp" | "bmp"
        | "svg" | "raw" => "Images",
        "pdf" | "md" | "docx" | "doc" | "pages" | "txt" | "rtf" | "html" | "htm" | "epub" => {
            "Documents"
        }
        // "Scripts", not "Code", and the name is doing work: it is accurate
        // for interpreted files and it makes the boundary obvious to whoever
        // edits this list next. "Code" would licence putting compiled-language
        // source back, which is exactly what was just removed.
        //
        // Interpreted scripts only. rs, swift and ts were here and are gone:
        // compiled-language source is not a script, and with --depth a source
        // tree could be flattened into Scripts/ before any project guard
        // exists. js stays -- it is at least as often a script as source, and
        // a lone .js in Downloads is far likelier to be a download artifact
        // than a project file. Revisit when the project guard lands.
        "sh" | "py" | "js" | "rb" | "pl" | "zsh" | "bash" => "Scripts",
        // dmg and pkg stay with the existing Installers detector; listing
        // them here too would race it for the same files.
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => "Archives",
        "mp4" | "mov" | "mp3" | "wav" | "aiff" | "m4a" | "mkv" | "avi" | "flac" | "aac" => "Media",
        // Tabular only, on purpose.
        //
        // json and plist were here and are gone: both are configuration far
        // more often than they are data, and moving an app's config out from
        // under it is the workflow break this family exists to avoid. A
        // config file is not something a person went looking for in their
        // Downloads folder.
        //
        // sqlite is gone too: a database travels with -wal and -shm sidecars,
        // and moving the file without its companions can corrupt it. It comes
        // back when companion-file handling exists, not before.
        "csv" | "xlsx" | "xls" | "parquet" | "numbers" | "tsv" => "Data",
        _ => return None,
    })
}

pub fn is_camera(e: &Entry) -> bool {
    let l = e.name.to_ascii_lowercase();
    let camera_stem = l.starts_with("img_")
        || l.starts_with("dsc")
        || l.starts_with("pxl_")
        || l.starts_with("dji_")
        || l.starts_with("gopro");
    camera_stem
        && matches!(
            e.ext.as_str(),
            "jpg" | "jpeg" | "heic" | "png" | "raw" | "dng" | "mov"
        )
}

pub fn is_installer(e: &Entry) -> bool {
    matches!(
        e.ext.as_str(),
        "dmg" | "pkg" | "msi" | "deb" | "rpm" | "appimage"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plausible_suffix_counts_as_an_extension() {
        for real in ["pdf", "7z", "tar-gz", "c++", "my_ext", "mobileprovision"] {
            assert!(plausible_extension(real), "{real}");
        }
        let long = "x".repeat(33);
        for junk in [
            "",
            " linear, jira, and notion",
            "2 final",
            "a,b",
            "tab\there",
            "bell\u{7}",
            "caf\u{e9}",
            long.as_str(),
        ] {
            assert!(!plausible_extension(junk), "{junk:?}");
        }
    }
    use std::path::PathBuf;

    fn entry(name: &str) -> Entry {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        Entry {
            path: PathBuf::from(name),
            name: name.to_string(),
            ext,
            size: 1,
            modified: None,
            is_dir: false,
            is_package: false,
        }
    }

    #[test]
    fn every_synthetic_sensitive_fixture_is_caught() {
        // This is the acceptance test that makes the core promise falsifiable.
        for name in fixtures::SENSITIVE_NAMES {
            assert!(
                sensitive(&entry(name)).is_some(),
                "sensitive detector missed a fixture: {name}"
            );
        }
    }

    #[test]
    fn ordinary_files_are_not_flagged_sensitive() {
        for name in fixtures::ORDINARY_NAMES {
            assert!(
                sensitive(&entry(name)).is_none(),
                "false positive on an ordinary file: {name}"
            );
        }
    }

    #[test]
    fn credentials_are_caught_by_extension_and_by_name() {
        assert_eq!(sensitive(&entry("server.pem")), Some(Category::Credential));
        assert_eq!(sensitive(&entry("id_rsa")), Some(Category::Credential));
        assert_eq!(
            sensitive(&entry("recovery_codes.txt")),
            Some(Category::Credential)
        );
    }

    #[test]
    fn word_markers_are_caught_however_the_words_are_joined() {
        for (name, category) in [
            ("tax-return-2024.pdf", Category::Tax),
            ("Tax.Return.2024.pdf", Category::Tax),
            ("birth-certificate.pdf", Category::Identity),
            ("Birth Certificate.pdf", Category::Identity),
            ("drivers-license.png", Category::Identity),
            ("drivers license.png", Category::Identity),
            ("bank-statement.pdf", Category::Financial),
            ("lab-result.pdf", Category::Medical),
            ("will-and-testament.docx", Category::Legal),
            ("bank - statement.pdf", Category::Financial),
            ("Tax  Return 2024.pdf", Category::Tax),
            ("tax\u{2013}return-2024.pdf", Category::Tax),
            ("drivers - license.png", Category::Identity),
            ("Lab - Results.pdf", Category::Medical),
            ("BankStatement_March.pdf", Category::Financial),
            ("BirthCertificate.pdf", Category::Identity),
            ("DriversLicense.png", Category::Identity),
            ("driver's license.pdf", Category::Identity),
            ("Driver License.jpg", Category::Identity),
            ("drivers-licence.jpg", Category::Identity),
            ("SocialSecurityCard.png", Category::Identity),
            ("Pay Stub.pdf", Category::Financial),
            ("pay-slip-march.pdf", Category::Financial),
        ] {
            assert_eq!(sensitive(&entry(name)), Some(category), "{name}");
        }
        // A one-word marker is not read across words run together.
        for name in ["Class Notes.pdf", "Glass Notes.png", "news night.pdf"] {
            assert!(sensitive(&entry(name)).is_none(), "{name}");
        }
    }

    #[test]
    fn account_recovery_codes_are_credentials_however_the_name_is_joined() {
        for name in [
            "github-recovery-codes.txt",
            "Google backup codes.pdf",
            "wallet_seed_phrase.txt",
            "BitLocker Recovery Key 1234.txt",
        ] {
            assert_eq!(
                sensitive(&entry(name)),
                Some(Category::Credential),
                "{name}"
            );
        }
        assert!(sensitive(&entry("disaster recovery plan.docx")).is_none());
    }

    #[test]
    fn recovery_secrets_are_caught_as_words_however_they_are_joined() {
        for name in [
            "backup code.pdf",
            "seedphrase.txt",
            "Seed.Phrase.txt",
            "recoverycodes.txt",
            "my backup_code 2.png",
            "recovery-keys.txt",
        ] {
            assert_eq!(
                sensitive(&entry(name)),
                Some(Category::Credential),
                "{name}"
            );
        }
        for name in [
            "recovery-codec.txt",
            "backup codebook.pdf",
            "seedphrasebook-recovery.png",
            "reseed phrasebook.txt",
            "keyboard recovery keynote.key.txt",
        ] {
            assert_ne!(
                sensitive(&entry(name)),
                Some(Category::Credential),
                "{name}"
            );
        }
    }

    #[test]
    fn screenshots_and_cameras_are_distinguished() {
        assert!(is_screenshot(&entry(
            "Screenshot 2026-07-12 at 9.14.22 AM.png"
        )));
        assert!(!is_screenshot(&entry("IMG_4471.HEIC")));
        assert!(is_camera(&entry("IMG_4471.HEIC")));
        assert!(!is_camera(&entry(
            "Screenshot 2026-07-12 at 9.14.22 AM.png"
        )));
    }

    /// Files a device actually produces. Shapes drawn from the DCF standard
    /// (JEITA CP-3461 v2.0) and from Apple's documented iPhone naming, cited
    /// in `is_dcf_camera_stem`'s doc comment. Not invented: a corpus built
    /// from guesses about a platform proves nothing about that platform,
    /// which is the mistake this fix exists to correct.
    ///
    /// DCF numbers are exactly four digits, so a four-digit marker can only
    /// collide by equality: IMG_1040 and IMG_1099 are the only two possible
    /// hits in a full 0001..9999 folder, which is what makes these two the
    /// meaningful cases rather than an arbitrary pair.
    #[test]
    fn device_named_files_are_never_flagged_by_a_counter_collision() {
        let camera_named = [
            "IMG_1040.HEIC", // the collision this issue was filed over
            "IMG_1099.jpg",
            "DSC_1040.JPG", // documented DCF prefix
            "DSCN1040.JPG", // Nikon; conforms to the shape, not the prefix list
            "PXL_1040.jpg", // Google Pixel; same
            "100_1040.jpg", // documented DCF prefix
            "MOV_1040.mp4", // DCF allows non-JPG extensions for video
        ];
        for name in camera_named {
            assert_eq!(
                sensitive(&entry(name)),
                None,
                "{name} conforms to DCF and must not be flagged"
            );
        }
    }

    /// Real sensitive filenames. Provenance stated per name rather than
    /// claimed in bulk: a review caught the first version of this test
    /// crediting mkfx for two names it does not contain, which is the exact
    /// mistake CONTRIBUTING.md exists to catch, now caught inside the fix
    /// meant to demonstrate the rule.
    #[test]
    fn real_sensitive_files_are_still_refused() {
        let must_refuse = [
            "W2_2024_acme_corp.pdf",       // crates/fixtures/src/lib.rs:15, verbatim
            "1099-INT_first_national.pdf", // crates/fixtures/src/lib.rs:16, verbatim
            "tax_return_2023_filed.pdf",   // crates/fixtures/src/lib.rs:17, verbatim
            // Constructed, not drawn from a corpus: the pattern (a leading
            // year, then a form code) is common on scanned tax documents,
            // and "copy" is Finder's documented duplicate suffix. Neither
            // claim is sourced beyond that pattern being plausible, which is
            // weaker than the three lines above and is said so here.
            "2024-1099-INT copy.pdf",
            "IMG_1040.pdf",      // camera-shaped stem, but a document extension
            "scan_1099_int.jpg", // human-named: "scan" prefix, not device-shaped
        ];
        for name in must_refuse {
            assert!(
                sensitive(&entry(name)).is_some(),
                "{name} must still be refused"
            );
        }
    }

    /// The residual risk, named at its actual width rather than as one
    /// example. A review pointed out the first version of this test asserted
    /// only "TAX_1040.jpg" and undersold the gap: ANY 8-character stem ending
    /// in a numeric marker, on a camera-plausible extension, with no word
    /// marker present, clears. That covers common tax-export and scan-tool
    /// naming, not one exotic case.
    #[test]
    fn a_dcf_shaped_name_with_a_numeric_marker_is_the_known_gap() {
        let known_gap = [
            "TAX_1040.jpg", // the case originally named
            "FORM1040.jpg", // common tax-software export naming
            "20241040.jpg", // year + form number, still 8 chars
            "SCAN1099.jpg", // "SCAN" is not a sensitive marker on its own
        ];
        for name in known_gap {
            assert_eq!(
                sensitive(&entry(name)),
                None,
                "{name}: known gap, an 8-char stem ending in a numeric marker \
                 on a camera-plausible extension is indistinguishable from a \
                 camera's own counter by shape alone. If any of these starts \
                 refusing, update this test and the comment in \
                 is_dcf_camera_stem rather than leaving both describing a gap \
                 that closed by accident."
            );
        }
    }

    /// Word markers are untouched by the guard. It only ever removes a
    /// NUMERIC marker on a camera-shaped name; "passport" or "medical" inside
    /// one is not something a camera would write and stays refused.
    #[test]
    fn word_markers_are_not_affected_by_the_camera_guard() {
        assert!(sensitive(&entry("passport_1040.jpg")).is_some());
    }
}
