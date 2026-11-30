use super::{ChecksumEntry, HashAlgo};

/// Parse checksum text in GNU/coreutils, colon, OpenSSL, bare-hash, or
/// Name/Length/Hash table format.
pub(super) fn parse_checksums(contents: &str) -> Vec<ChecksumEntry> {
    let mut lines = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .peekable();

    if lines
        .peek()
        .is_some_and(|line| line.split_whitespace().eq(["Name", "Length", "Hash"]))
    {
        return lines.skip(1).filter_map(parse_file_hash_row).collect();
    }

    let mut entries = Vec::new();

    for line in lines {
        // Try to parse different checksum formats:
        // 1. "digest  filename" (two spaces, standard format)
        // 2. "digest *filename" (asterisk before filename, binary mode)
        // 3. "digest filename" (single space)
        // 4. "filename: digest" (colon-separated)
        // 5. "digest" (bare hash, no filename)
        if let Some(entry) = parse_standard_format(line) {
            entries.push(entry);
        } else if let Some(entry) = parse_colon_format(line) {
            entries.push(entry);
        } else if let Some(entry) = parse_openssl_format(line) {
            entries.push(entry);
        } else if let Some(entry) = parse_bare_hash(line) {
            entries.push(entry);
        }
    }

    entries
}

/// Parse a table row from the right so filenames can contain spaces.
fn parse_file_hash_row(line: &str) -> Option<ChecksumEntry> {
    let (name_and_length, hash) = line.rsplit_once(char::is_whitespace)?;
    let (filename, length) = name_and_length
        .trim_end()
        .rsplit_once(char::is_whitespace)?;

    length.parse::<u64>().ok()?;
    let (algo, digest) = parse_digest(hash)?;

    Some(ChecksumEntry {
        algo,
        filename: filename.trim_end().to_string(),
        digest,
    })
}

/// Parse and normalize a digest token, inferring algorithm from hash length.
pub(super) fn parse_digest(raw: &str) -> Option<(HashAlgo, String)> {
    let mut token = raw.trim();
    for prefix in ["sha256:", "sha256=", "sha512:", "sha512="] {
        if token.len() >= prefix.len() && token[..prefix.len()].eq_ignore_ascii_case(prefix) {
            token = &token[prefix.len()..];
            break;
        }
    }

    let token = token.trim();
    if !token.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }

    let algo = match token.len() {
        64 => HashAlgo::Sha256,
        128 => HashAlgo::Sha512,
        _ => return None,
    };

    Some((algo, token.to_ascii_lowercase()))
}

/// Parse standard `digest filename` formats (including `*filename`).
fn parse_standard_format(line: &str) -> Option<ChecksumEntry> {
    // Handle formats like:
    // "abc123  filename.tar.gz"
    // "abc123 *filename.tar.gz"
    // "abc123 filename.tar.gz"
    let parts: Vec<&str> = line.splitn(2, |c: char| c.is_whitespace()).collect();
    if parts.len() != 2 {
        return None;
    }

    let digest = parts[0].trim();
    let filename = parts[1].trim().trim_start_matches('*').trim();

    if digest.is_empty() || filename.is_empty() {
        return None;
    }

    let (algo, normalized) = parse_digest(digest)?;

    Some(ChecksumEntry {
        algo,
        filename: filename.to_string(),
        digest: normalized,
    })
}

/// Parse `filename: digest` checksum lines.
fn parse_colon_format(line: &str) -> Option<ChecksumEntry> {
    // Handle format like: "filename.tar.gz: abc123"
    let parts: Vec<&str> = line.splitn(2, ':').collect();
    if parts.len() != 2 {
        return None;
    }

    let filename = parts[0].trim();
    let digest = parts[1].trim();

    if digest.is_empty() || filename.is_empty() {
        return None;
    }

    let (algo, normalized) = parse_digest(digest)?;

    Some(ChecksumEntry {
        algo,
        filename: filename.to_string(),
        digest: normalized,
    })
}

/// Parse OpenSSL lines, e.g. `SHA256(file)= digest`.
fn parse_openssl_format(line: &str) -> Option<ChecksumEntry> {
    let (left, right) = line.split_once('=')?;
    let left = left.trim();
    let open = left.find('(')?;
    let close = left.rfind(')')?;
    if close <= open + 1 {
        return None;
    }

    let algo_name = left[..open].trim();
    let expected_algo = if algo_name.eq_ignore_ascii_case("sha256") {
        HashAlgo::Sha256
    } else if algo_name.eq_ignore_ascii_case("sha512") {
        HashAlgo::Sha512
    } else {
        return None;
    };

    let filename = left[open + 1..close].trim();
    if filename.is_empty() {
        return None;
    }

    let (algo, normalized) = parse_digest(right.trim())?;
    if algo != expected_algo {
        return None;
    }

    Some(ChecksumEntry {
        algo,
        filename: filename.to_string(),
        digest: normalized,
    })
}

/// Parse a single digest line that does not include a filename.
fn parse_bare_hash(line: &str) -> Option<ChecksumEntry> {
    // Handle bare hash format (just the digest, no filename)
    let (algo, normalized) = parse_digest(line.trim())?;

    // Use empty filename - indicates bare hash file
    Some(ChecksumEntry {
        algo,
        filename: String::new(),
        digest: normalized,
    })
}
