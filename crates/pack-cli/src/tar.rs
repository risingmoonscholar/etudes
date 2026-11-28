//! A POSIX ustar writer with PAX extended headers, and nothing else.
//!
//! Every header is normalized: mtime 0, uid and gid 0, empty user and group
//! names, no device numbers, no link names, no extended attributes. Only a
//! path, a size, a type (file or directory) and one of two modes reach the
//! archive, so two trees with the same names, bytes and executable bits give
//! the same bytes.
//!
//! A path longer than the 100-byte name field, or a size at or past 8 GiB
//! (the most 11 octal digits hold), gets a PAX `x` header before its own
//! header. The ustar `prefix` field is never used: one rule, not two, decides
//! how a long path is written.

/// The size of every tar block.
pub const BLOCK: usize = 512;

/// The largest size the 11-digit octal size field holds.
const MAX_OCTAL_SIZE: u64 = 0o77_777_777_777;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

/// The mode written for an entry: 0755 for directories and executable files,
/// 0644 for every other file.
pub const fn normalized_mode(kind: Kind, executable: bool) -> u32 {
    match kind {
        Kind::Directory => 0o755,
        Kind::File if executable => 0o755,
        Kind::File => 0o644,
    }
}

/// The header blocks for one entry: an optional PAX header with its records,
/// then the ustar header. `path` is relative, `/`-separated and never ends in
/// `/`; a directory's name gets its trailing `/` here.
pub fn entry_header(path: &str, kind: Kind, mode: u32, size: u64) -> Vec<u8> {
    let name = match kind {
        Kind::Directory => format!("{path}/"),
        Kind::File => path.to_owned(),
    };
    let size = if kind == Kind::Directory { 0 } else { size };
    let mut records = Vec::new();
    let long_name = name.len() > 100;
    if long_name {
        records.extend(pax_record("path", name.as_bytes()));
    }
    let large = size > MAX_OCTAL_SIZE;
    if large {
        records.extend(pax_record("size", size.to_string().as_bytes()));
    }
    let mut out = Vec::new();
    if !records.is_empty() {
        let pax_name = format!("PaxHeaders/{}", truncate(&name, 100 - "PaxHeaders/".len()));
        out.extend(ustar_block(
            pax_name.as_bytes(),
            b'x',
            0o644,
            records.len() as u64,
        ));
        out.extend_from_slice(&records);
        out.resize(out.len().next_multiple_of(BLOCK), 0);
    }
    let field_name = if long_name {
        truncate(&name, 100).as_bytes().to_vec()
    } else {
        name.as_bytes().to_vec()
    };
    let typeflag = match kind {
        Kind::File => b'0',
        Kind::Directory => b'5',
    };
    out.extend(ustar_block(
        &field_name,
        typeflag,
        mode,
        if large { 0 } else { size },
    ));
    out
}

/// Zero bytes that bring a file body of `size` bytes to a whole block.
pub fn padding(size: u64) -> usize {
    let rest = (size % BLOCK as u64) as usize;
    if rest == 0 { 0 } else { BLOCK - rest }
}

/// The end of an archive: two zero blocks.
pub const TRAILER: [u8; 2 * BLOCK] = [0; 2 * BLOCK];

/// One `LEN key=value\n` record, where LEN counts the whole record, itself
/// included.
pub fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    let body = key.len() + 1 + value.len() + 1;
    let mut length = body + 1;
    loop {
        let total = body + 1 + length.to_string().len();
        if total == length {
            break;
        }
        length = total;
    }
    let mut record = format!("{length} {key}=").into_bytes();
    record.extend_from_slice(value);
    record.push(b'\n');
    debug_assert_eq!(record.len(), length);
    record
}

/// The longest prefix of `text` that fits `max` bytes on a character boundary.
fn truncate(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `value` as `width - 1` zero-padded octal digits and a NUL.
fn octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    let digits = format!("{value:0width$o}");
    debug_assert_eq!(digits.len(), width, "value does not fit its field");
    field[..width].copy_from_slice(digits.as_bytes());
    field[width] = 0;
}

fn ustar_block(name: &[u8], typeflag: u8, mode: u32, size: u64) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..name.len()].copy_from_slice(name);
    octal(&mut block[100..108], u64::from(mode)); // mode
    octal(&mut block[108..116], 0); // uid
    octal(&mut block[116..124], 0); // gid
    octal(&mut block[124..136], size);
    octal(&mut block[136..148], 0); // mtime
    block[156] = typeflag;
    block[257..263].copy_from_slice(b"ustar\0");
    block[263..265].copy_from_slice(b"00");
    // uname and gname stay empty; devmajor and devminor are zero.
    octal(&mut block[329..337], 0);
    octal(&mut block[337..345], 0);
    block[148..156].copy_from_slice(b"        ");
    let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
    let digits = format!("{sum:06o}");
    block[148..154].copy_from_slice(digits.as_bytes());
    block[154] = 0;
    block[155] = b' ';
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(block: &[u8], from: usize, to: usize) -> &str {
        let bytes = &block[from..to];
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        std::str::from_utf8(&bytes[..end]).unwrap()
    }

    fn checksum_ok(block: &[u8]) -> bool {
        let mut copy = block.to_vec();
        copy[148..156].copy_from_slice(b"        ");
        let sum: u32 = copy.iter().map(|&b| u32::from(b)).sum();
        u32::from_str_radix(field(block, 148, 154), 8).unwrap() == sum
    }

    #[test]
    fn a_short_file_is_one_normalized_ustar_block() {
        let header = entry_header("docs/a.txt", Kind::File, 0o644, 5);
        assert_eq!(header.len(), BLOCK);
        assert_eq!(field(&header, 0, 100), "docs/a.txt");
        assert_eq!(field(&header, 100, 108), "0000644");
        assert_eq!(field(&header, 108, 116), "0000000");
        assert_eq!(field(&header, 116, 124), "0000000");
        assert_eq!(field(&header, 124, 136), "00000000005");
        assert_eq!(field(&header, 136, 148), "00000000000");
        assert_eq!(header[156], b'0');
        assert_eq!(&header[257..265], b"ustar\x0000");
        assert_eq!(field(&header, 265, 297), "");
        assert_eq!(field(&header, 297, 329), "");
        assert_eq!(
            field(&header, 345, 500),
            "",
            "the prefix field is never used"
        );
        assert!(checksum_ok(&header));
    }

    #[test]
    fn a_directory_ends_in_a_slash_and_has_no_size() {
        let header = entry_header("docs", Kind::Directory, 0o755, 999);
        assert_eq!(field(&header, 0, 100), "docs/");
        assert_eq!(header[156], b'5');
        assert_eq!(field(&header, 124, 136), "00000000000");
        assert_eq!(field(&header, 100, 108), "0000755");
    }

    #[test]
    fn modes_are_normalized_to_two_values() {
        assert_eq!(normalized_mode(Kind::Directory, false), 0o755);
        assert_eq!(normalized_mode(Kind::File, true), 0o755);
        assert_eq!(normalized_mode(Kind::File, false), 0o644);
    }

    #[test]
    fn pax_record_lengths_count_themselves() {
        assert_eq!(pax_record("path", b"a"), b"9 path=a\n");
        // "path=" + 92 bytes + "\n" is 98; with " " and two digits it would
        // be 101, which needs three digits: 102.
        let record = pax_record("path", &[b'x'; 92]);
        assert_eq!(record.len(), 102);
        assert!(record.starts_with(b"102 path="));
        // 97 + " " + two digits is 100, which has three digits: 101. At 96
        // the record is 99, and two digits are enough.
        let record = pax_record("path", &[b'x'; 91]);
        assert_eq!(record.len(), 101);
        let record = pax_record("path", &[b'x'; 90]);
        assert_eq!(record.len(), 99);
        for size in 0..2000 {
            let record = pax_record("k", &vec![b'v'; size]);
            assert!(
                record.starts_with(format!("{} k=", record.len()).as_bytes()),
                "{size}"
            );
        }
    }

    #[test]
    fn a_long_path_gets_a_pax_header_first() {
        let path = format!("{}/{}", "d".repeat(80), "f".repeat(40));
        let header = entry_header(&path, Kind::File, 0o644, 3);
        assert_eq!(header.len(), 3 * BLOCK);
        assert_eq!(header[156], b'x');
        assert!(field(&header, 0, 100).starts_with("PaxHeaders/"));
        let records_len = u64::from_str_radix(field(&header, 124, 136), 8).unwrap();
        let records = &header[BLOCK..BLOCK + records_len as usize];
        assert_eq!(records, pax_record("path", path.as_bytes()).as_slice());
        assert!(
            header[BLOCK + records_len as usize..2 * BLOCK]
                .iter()
                .all(|&b| b == 0)
        );
        let own = &header[2 * BLOCK..];
        assert_eq!(own[156], b'0');
        assert_eq!(field(own, 0, 100), &path[..100]);
        assert!(checksum_ok(&header[..BLOCK]));
        assert!(checksum_ok(own));
    }

    #[test]
    fn a_name_of_exactly_100_bytes_needs_no_pax() {
        let path = "n".repeat(100);
        assert_eq!(entry_header(&path, Kind::File, 0o644, 0).len(), BLOCK);
        // As a directory it gains a slash and no longer fits.
        assert_eq!(
            entry_header(&path, Kind::Directory, 0o755, 0).len(),
            3 * BLOCK
        );
    }

    #[test]
    fn a_size_past_the_octal_field_gets_a_pax_size() {
        let size = 9 * 1024 * 1024 * 1024u64;
        let header = entry_header("big.bin", Kind::File, 0o644, size);
        assert_eq!(header[156], b'x');
        let records_len = u64::from_str_radix(field(&header, 124, 136), 8).unwrap();
        let records = &header[BLOCK..BLOCK + records_len as usize];
        assert_eq!(
            records,
            pax_record("size", size.to_string().as_bytes()).as_slice()
        );
        assert_eq!(field(&header[2 * BLOCK..], 124, 136), "00000000000");
        // The largest octal size still fits without PAX.
        assert_eq!(
            entry_header("edge.bin", Kind::File, 0o644, MAX_OCTAL_SIZE).len(),
            BLOCK
        );
    }

    #[test]
    fn a_multibyte_name_is_cut_on_a_character_boundary() {
        let path = "é".repeat(60); // 120 bytes
        let header = entry_header(&path, Kind::File, 0o644, 0);
        let own = &header[header.len() - BLOCK..];
        assert!(std::str::from_utf8(&own[..100]).is_ok() || own[99] == 0);
        assert!(field(own, 0, 100).chars().all(|c| c == 'é'));
    }

    #[test]
    fn padding_reaches_the_next_block() {
        assert_eq!(padding(0), 0);
        assert_eq!(padding(1), 511);
        assert_eq!(padding(512), 0);
        assert_eq!(padding(513), 511);
    }
}
