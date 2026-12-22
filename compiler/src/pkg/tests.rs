use super::update_url;

const LATEST: &str = "https://github.com/o/r/releases/latest/download/lumen.exe";

#[test]
fn resolve_github() {
    for spec in [
        "o/r",
        "o/r/",
        "https://github.com/o/r",
        "https://github.com/o/r/",
        "github.com/o/r",
        "https://github.com/o/r.git",
        "  o/r  ",
    ] {
        assert_eq!(update_url(spec).unwrap(), LATEST, "spec: {spec}");
    }
}

#[test]
fn resolve_direct() {
    let u = "https://example.com/builds/lumen.exe";
    assert_eq!(update_url(u).unwrap(), u);
}

#[test]
fn resolve_bad() {
    for spec in [
        "",
        "   ",
        "owner",
        "a/b/c",
        "https://github.com/owner",
        "http://github.com/o/r",
        "ftp://example.com/lumen.exe",
    ] {
        assert!(update_url(spec).is_err(), "should reject: {spec:?}");
    }
}

#[test]
fn resolve_rejects_unsafe_package_names() {
    for source in [
        "../evil", "..\\evil", "/evil", "C:\\evil", ".", "..", "foo/bar", "foo\\bar", "foo?bar",
    ] {
        assert!(super::resolve(source).is_err(), "should reject: {source:?}");
    }
    assert!(super::validate_package_name("safe-package").is_ok());
}

#[test]
fn resolve_rejects_non_https_package_urls() {
    for source in [
        "http://example.com/pkg.lm",
        "ftp://example.com/pkg.lm",
        "example.com/pkg.lm",
    ] {
        assert!(super::resolve(source).is_err(), "should reject: {source:?}");
    }
}

#[test]
fn manifest_update_handles_missing_or_malformed_deps_section() {
    let created = super::add_dep_to_text("", "rng", "https://example.com/rng.lm").unwrap();
    assert!(created.contains("[deps]\nrng = https://example.com/rng.lm"));

    let repaired = super::add_dep_to_text(
        "name = app\n[deps]not-a-section\n",
        "rng",
        "https://example.com/rng.lm",
    )
    .unwrap();
    assert!(repaired.contains("[deps]\nrng = https://example.com/rng.lm"));
    assert_eq!(
        super::parse_manifest(&repaired).unwrap(),
        vec![(
            "rng".to_string(),
            "https://example.com/rng.lm".to_string(),
            None
        )]
    );
}

#[test]
fn manifest_parses_sha256_pins() {
    let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(
        super::parse_manifest(&format!(
            "[deps]\nrng = https://example.com/rng.lm sha256={hex}\n"
        ))
        .unwrap(),
        vec![(
            "rng".to_string(),
            "https://example.com/rng.lm".to_string(),
            Some(hex.to_string())
        )]
    );
    let upper = hex.to_ascii_uppercase();
    assert_eq!(
        super::parse_manifest(&format!("[deps]\nrng = rng sha256={upper}\n")).unwrap(),
        vec![("rng".to_string(), "rng".to_string(), Some(hex.to_string()))]
    );
    assert!(super::parse_manifest("[deps]\nrng = rng sha256=nothex\n").is_err());
    assert!(super::parse_manifest("[deps]\nrng = https://e.com/p.lm extra\n").is_err());
}

#[test]
fn scan_deps_parses_and_validates_pins() {
    let hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let src2 = format!("x\n#!dep util util.lm sha256={hex}\n");
    assert_eq!(
        super::scan_deps(&src2).unwrap(),
        vec![(
            "util".to_string(),
            "util.lm".to_string(),
            Some(hex.to_string())
        )]
    );
    assert!(super::scan_deps("#!dep util util.lm sha256=zz\n").is_err());
    assert!(super::scan_deps("#!dep util util.lm junktoken\n").is_err());
}

#[test]
fn manifest_rejects_unsafe_dependency_name() {
    assert!(super::parse_manifest("[deps]\n../escape = https://example.com/p.lm\n").is_err());
    assert!(super::parse_manifest("[deps]\nrng = http://example.com/p.lm\n").is_err());
    assert!(super::add_dep_to_text("[deps]\n", "../escape", "https://example.com/p.lm").is_err());
}

#[test]
fn compiler_update_requires_x64_pe_image() {
    assert!(super::validate_compiler_image(b"not-an-exe").is_err());

    #[cfg(windows)]
    {
        let mut image = vec![0u8; 0x40 + 26];
        image[0..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        image[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        image[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
        assert!(super::validate_compiler_image(&image).is_ok());
    }

    #[cfg(target_os = "linux")]
    {
        let mut image = vec![0u8; 64];
        image[0..4].copy_from_slice(b"\x7fELF");
        image[4] = 2;
        image[5] = 1;
        let machine: u16 = if cfg!(target_arch = "aarch64") {
            183
        } else {
            62
        };
        image[18..20].copy_from_slice(&machine.to_le_bytes());
        assert!(super::validate_compiler_image(&image).is_ok());

        let mut pe = vec![0u8; 0x40 + 26];
        pe[0..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        assert!(super::validate_compiler_image(&pe).is_err());
    }
}

#[test]
fn lockfile_tree_verification_catches_tamper_and_sha256sums_works() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("lumen_pkg_v2_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let mod_dir = dir.join("lumen_modules").join("demo");
    fs::create_dir_all(mod_dir.join("src")).unwrap();
    let code = b"pub fn hi(): return 42\n";
    fs::write(mod_dir.join("src/lib.lm"), code).unwrap();
    let h = crate::sha256::to_hex(&crate::sha256::digest(code));
    let files = vec![("src/lib.lm".to_string(), h.clone())];
    let tree = crate::manifest::compute_tree_sha256(&files);
    let mut lock = crate::manifest::Lockfile::default();
    lock.packages.insert(
        "demo".into(),
        crate::manifest::LockPackage {
            name: "demo".into(),
            version: "0.1.0".into(),
            source: "registry".into(),
            entry: "src/lib.lm".into(),
            files,
            tree_sha256: tree,
            deps: Vec::new(),
        },
    );
    let mroot = dir.join("lumen_modules");
    assert!(super::verify_lockfile_tree(&dir, &mroot, &lock).is_ok());
    // Tamper installed file -> rejected
    fs::write(mod_dir.join("src/lib.lm"), b"pub fn hi(): return 99\n").unwrap();
    assert!(super::verify_lockfile_tree(&dir, &mroot, &lock).is_err());
    let _ = fs::remove_dir_all(&dir);

    let payload = b"hello release";
    let digest = crate::sha256::to_hex(&crate::sha256::digest(payload));
    let sums = format!("{digest}  lumen.exe\n");
    assert!(super::verify_release_sha256sums(&sums, "lumen.exe", payload).is_ok());
    assert!(super::verify_release_sha256sums(&sums, "lumen.exe", b"evil").is_err());
}
