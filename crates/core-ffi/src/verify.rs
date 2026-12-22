//! Fixture-backed checks for the public ABI and update manifest contract.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{abi_version, public_mobile_operations};

fn verify_fixture_provenance(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    const FIXTURES: [&str; 2] = ["abi_contract.json", "version_manifest.json"];
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let provenance_text = fs::read_to_string(directory.join("fixture_provenance.json"))?;
    let provenance: Value = serde_json::from_str(&provenance_text)?;
    if provenance["schema_version"].as_u64() != Some(1)
        || provenance["fixture_policy"].as_str() != Some("hand-authored-synthetic-only")
    {
        return Err(io::Error::other("M7 fixture provenance schema or policy is invalid").into());
    }
    let entries = provenance["entries"]
        .as_array()
        .ok_or_else(|| io::Error::other("M7 fixture provenance entries are missing"))?;
    if entries.len() != FIXTURES.len() {
        return Err(io::Error::other(
            "M7 fixture provenance must enumerate every fixture exactly once",
        )
        .into());
    }

    for path in FIXTURES {
        let matching = entries
            .iter()
            .filter(|entry| entry["path"].as_str() == Some(path))
            .collect::<Vec<_>>();
        if matching.len() != 1 {
            return Err(io::Error::other(format!(
                "M7 fixture provenance must contain exactly one entry for {path}"
            ))
            .into());
        }
        let entry = matching[0];
        if entry["origin"].as_str() != Some("hand-authored-synthetic")
            || entry["purpose"].as_str().is_none_or(str::is_empty)
            || entry["authored_from"].as_array().is_none_or(Vec::is_empty)
        {
            return Err(io::Error::other(format!(
                "M7 fixture provenance is incomplete for {path}"
            ))
            .into());
        }
        let bytes = fs::read(directory.join(path))?;
        let digest = Sha256::digest(&bytes);
        let mut digest_hex = String::with_capacity(64);
        for byte in digest {
            digest_hex.push(HEX[(byte >> 4) as usize] as char);
            digest_hex.push(HEX[(byte & 0x0f) as usize] as char);
        }
        if entry["sha256"].as_str() != Some(digest_hex.as_str()) {
            return Err(io::Error::other(format!(
                "M7 fixture hash does not match its provenance entry: {path}"
            ))
            .into());
        }
    }
    Ok(())
}

pub fn verify_m7(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    verify_fixture_provenance(directory)?;
    let contract_path = directory.join("abi_contract.json");
    let contract_text = fs::read_to_string(&contract_path)?;
    let contract: Value = serde_json::from_str(&contract_text)?;
    if contract["fixture_kind"].as_str() != Some("synthetic-contract")
        || contract["abi_version"].as_u64() != Some(u64::from(abi_version()))
        || contract["max_input_bytes"].as_u64() != Some(65_536)
        || contract["profile_max_bytes"].as_u64() != Some(65_536)
        || contract["timeout_min_ms"].as_u64() != Some(1_000)
        || contract["timeout_max_ms"].as_u64() != Some(300_000)
    {
        return Err(io::Error::other("M7 ABI limits differ from the checked-in contract").into());
    }
    let expected = contract["public_methods"]
        .as_array()
        .ok_or_else(|| io::Error::other("M7 public_methods fixture is missing"))?
        .iter()
        .map(|item| {
            item.as_str()
                .ok_or_else(|| io::Error::other("M7 method name is not a string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // M7 is a pinned historical baseline. New releases may extend the public
    // mobile API; every method in the M7 contract must remain available, while
    // the current complete inventory is checked by core-ffi's own contract test.
    let actual = public_mobile_operations();
    if expected.iter().any(|method| !actual.contains(method)) {
        return Err(io::Error::other("M7 public mobile method inventory mismatch").into());
    }

    let manifest_path = directory.join("version_manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)?;
    let manifest: Value = serde_json::from_str(&manifest_text)?;
    let manifest_source = manifest_text.as_str();
    let validated =
        crate::validate_manifest_for_verifier(manifest_source).map_err(io::Error::other)?;
    if manifest["schema_version"].as_u64() != Some(1)
        || manifest["core_version"].as_str() != Some("0.1.0")
        || validated["valid"].as_bool() != Some(true)
    {
        return Err(io::Error::other("M7 update manifest fixture failed validation").into());
    }
    let assets = manifest["assets"]
        .as_array()
        .ok_or_else(|| io::Error::other("M7 assets fixture is missing"))?;
    let expected_targets = [
        ("android", "arm64-v8a"),
        ("android", "x86_64"),
        ("ios", "arm64-device"),
    ];
    if assets.len() != expected_targets.len()
        || expected_targets.iter().any(|(platform, architecture)| {
            !assets.iter().any(|asset| {
                asset["platform"].as_str() == Some(*platform)
                    && asset["architecture"].as_str() == Some(*architecture)
                    && asset["url"]
                        .as_str()
                        .is_some_and(|url| url.contains(".example.invalid/"))
            })
        })
    {
        return Err(io::Error::other(
            "M7 update manifest must match the three declared synthetic targets",
        )
        .into());
    }

    for target in expected_targets {
        let asset = assets
            .iter()
            .find(|asset| {
                asset["platform"].as_str() == Some(target.0)
                    && asset["architecture"].as_str() == Some(target.1)
            })
            .ok_or_else(|| {
                io::Error::other("M7 target asset disappeared after target validation")
            })?;
        let digest = asset["sha256"]
            .as_str()
            .ok_or_else(|| io::Error::other("M7 target asset SHA-256 is missing"))?;
        let size = asset["size_bytes"]
            .as_u64()
            .ok_or_else(|| io::Error::other("M7 target asset byte length is missing"))?;
        let version = manifest["core_version"]
            .as_str()
            .ok_or_else(|| io::Error::other("M7 core version is missing"))?;
        let abi = manifest["minimum_abi_version"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| io::Error::other("M7 minimum ABI version is invalid"))?;
        let verified = crate::verify_update_asset(
            manifest_source,
            target.0,
            target.1,
            digest,
            size,
            version,
            abi,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        if verified["valid"].as_bool() != Some(true) {
            return Err(io::Error::other("M7 synthetic asset metadata comparison failed").into());
        }
    }

    let first = assets
        .first()
        .ok_or_else(|| io::Error::other("M7 assets are empty"))?;
    let platform = first["platform"]
        .as_str()
        .ok_or_else(|| io::Error::other("M7 platform missing"))?;
    let architecture = first["architecture"]
        .as_str()
        .ok_or_else(|| io::Error::other("M7 architecture missing"))?;
    let digest = first["sha256"]
        .as_str()
        .ok_or_else(|| io::Error::other("M7 digest missing"))?;
    let size = first["size_bytes"]
        .as_u64()
        .ok_or_else(|| io::Error::other("M7 size missing"))?;
    let version = manifest["core_version"]
        .as_str()
        .ok_or_else(|| io::Error::other("M7 version missing"))?;
    if crate::verify_update_asset(
        manifest_source,
        platform,
        architecture,
        digest,
        size.saturating_add(1),
        version,
        abi_version(),
    )
    .is_ok()
    {
        return Err(io::Error::other("M7 verifier accepted a mismatched asset byte length").into());
    }

    println!(
        "M7 verification passed: ABI contract, fixture provenance hashes, mobile API inventory, supported targets and downloaded-asset SHA-256/length/version/ABI comparisons."
    );
    Ok(())
}
