use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_parity-cli"))
}

#[test]
fn cli_verifies_default_m1_fixture_directory() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m1").output()?;
    assert!(
        output.status.success(),
        "verify-m1 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_an_explicit_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m1");
    let output = cli().arg("verify-m1").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m1 with explicit fixtures failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_default_m2_fixture_directory() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m2").output()?;
    assert!(
        output.status.success(),
        "verify-m2 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_an_explicit_m2_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m2");
    let output = cli().arg("verify-m2").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m2 with explicit fixtures failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_default_m3_fixture_directory() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m3").output()?;
    assert!(
        output.status.success(),
        "verify-m3 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_explicit_m3_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m3");
    let output = cli().arg("verify-m3").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m3 with explicit fixtures failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_default_m4_fixture_directory() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m4").output()?;
    assert!(
        output.status.success(),
        "verify-m4 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_explicit_m4_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m4");
    let output = cli().arg("verify-m4").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m4 with explicit fixtures failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn cli_verifies_default_m5_fixture_directory() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m5").output()?;
    assert!(
        output.status.success(),
        "verify-m5 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
#[test]
fn cli_verifies_explicit_m5_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m5");
    let output = cli().arg("verify-m5").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m5 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
#[test]
fn cli_rejects_unknown_commands() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("unknown-command").output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage:"));
    Ok(())
}

#[test]
fn cli_verifies_default_m8_global_fixture_manifest() -> Result<(), Box<dyn Error>> {
    let output = cli().arg("verify-m8").output()?;
    assert!(
        output.status.success(),
        "verify-m8 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("M8 verification passed"));
    Ok(())
}

#[test]
fn cli_verifies_explicit_m8_fixture_directory() -> Result<(), Box<dyn Error>> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/m8");
    let output = cli().arg("verify-m8").arg(directory).output()?;
    assert!(
        output.status.success(),
        "verify-m8 with explicit fixtures failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
