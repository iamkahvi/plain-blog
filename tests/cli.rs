use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blog"))
        .args(args)
        .output()
        .expect("run blog")
}

#[test]
fn source_hash_prints_empty_default() {
    let output = run(&["source-hash"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_arguments_exit_with_usage() {
    for args in [
        &[][..],
        &["help"][..],
        &["--help"][..],
        &["source-hash", "extra"][..],
        &["build", "extra"][..],
        &["dev", "extra"][..],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.ends_with(" usage: go run . [build|dev]\n"), "{error}");
        assert_eq!(error.as_bytes()[4], b'/');
        assert_eq!(error.as_bytes()[7], b'/');
        assert_eq!(error.as_bytes()[10], b' ');
    }
}

#[test]
fn unimplemented_commands_fail_without_usage() {
    for command in ["build", "dev"] {
        let output = run(&[command]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8(output.stderr)
            .unwrap()
            .ends_with(&format!(" {command} is not implemented\n")));
    }
}
