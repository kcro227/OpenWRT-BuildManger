use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn cli(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_owbm"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_and_version_succeed_without_a_workspace() {
    for args in [
        &[][..], &["--help"], &["--version"], &["target", "use", "--help"],
        &["build", "--help"], &["package", "--help"],
    ] {
        let out = cli(Path::new("/"), args);
        assert!(out.status.success(), "{args:?}");
        assert!(!out.stdout.is_empty() && out.stderr.is_empty());
    }
}

#[test]
fn invalid_options_fail_before_any_target_operation() {
    for args in [
        &["status", "--format", "bad"][..],
        &["target", "use", "test", "--force", "--save"],
    ] {
        let out = cli(Path::new("/"), args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
}

#[test]
fn platform_filters_output_formats_and_command_arguments() {
    let root = std::env::temp_dir().join(format!("owbm-cli-test-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let src = root.join("srcs/demo/target/linux/test");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("Makefile"), "BOARD:=test\nSUBTARGETS:=alpha beta\n").unwrap();
    let arc = root.join("targets/demo/test_alpha");
    fs::create_dir_all(&arc).unwrap();
    fs::write(arc.join(".config"), "CONFIG_TARGET_test_alpha=y\n").unwrap();
    let config = "CONFIG_TARGET=demo\nCONFIG_OWRT_TARGET=test/alpha\n";
    fs::write(root.join(".config"), config).unwrap();

    let run = |args: &[&str]| {
        let out = cli(&root, args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(run(&["target", "list", "--plain"]), "test/alpha\ntest/beta\n");
    assert_eq!(run(&["target", "list", "--plain", "-a"]), "test/alpha\n");
    assert_eq!(run(&["target", "list", "--plain", "BET"]), "test/beta\n");
    assert!(run(&["target", "list", "-a", "--plain", "beta"]).is_empty());
    let json: serde_json::Value = serde_json::from_str(&run(&["status", "-f", "json"])).unwrap();
    assert_eq!(json["owrt_target"], "test/alpha");
    assert!(run(&["status", "--format=shell"]).contains("OWBM_TARGET=demo\n"));
    assert!(run(&["status"]).contains("owbm target load"));
    assert_eq!(run(&["exec", "printf", "%s|%s", "a b", "$HOME"]), "a b|$HOME");
    assert_eq!(run(&["run", "printf a && printf b"]), "ab");
    let err = cli(&root, &["target", "use", "test/unknown"]);
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("test/alpha"));
    assert_eq!(fs::read_to_string(root.join(".config")).unwrap(), config);
    fs::remove_dir_all(root).unwrap();
}
