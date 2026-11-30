use super::{ChecksumEntry, HashAlgo, manifest::parse_digest};
use anyhow::{Result, anyhow};

pub(super) fn looks_like_matrix_manifest(contents: &str) -> bool {
    contents.lines().any(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return false;
        }

        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            return false;
        }

        parse_digest(fields[0]).is_none()
            && fields[1..]
                .iter()
                .any(|field| parse_digest(field).is_some())
    })
}

pub(super) fn parse_matrix_checksums(
    contents: &str,
    order_contents: &str,
) -> Result<Vec<ChecksumEntry>> {
    let hash_order = parse_hash_order(order_contents);
    if hash_order.is_empty() || hash_order.iter().all(Option::is_none) {
        return Err(anyhow!(
            "Checksum hash order file is empty or does not describe supported hashes"
        ));
    }

    let mut entries = Vec::new();

    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }

        let filename = fields[0];
        for (index, field) in fields.iter().skip(1).enumerate() {
            let Some(algo) = hash_order.get(index).copied().flatten() else {
                continue;
            };

            let Some((parsed_algo, normalized)) = parse_digest(field) else {
                continue;
            };

            if parsed_algo != algo {
                continue;
            }

            entries.push(ChecksumEntry {
                algo,
                filename: filename.to_string(),
                digest: normalized,
            });
        }
    }

    Ok(entries)
}

fn parse_hash_order(order_contents: &str) -> Vec<Option<HashAlgo>> {
    order_contents
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }

            Some(parse_hash_order_entry(line))
        })
        .collect()
}

fn parse_hash_order_entry(label: &str) -> Option<HashAlgo> {
    let normalized: String = label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase())
        .collect();

    if normalized.contains("sha256") {
        Some(HashAlgo::Sha256)
    } else if normalized.contains("sha512") {
        Some(HashAlgo::Sha512)
    } else {
        None
    }
}
