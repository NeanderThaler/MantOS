use std::process::{Command, Stdio};

fn query(kind: &str, args: &[&str], required: &[&str]) -> bool {
    let result = Command::new("/bin/rustc")
        .args(args)
        .stdin(Stdio::null())
        .output();
    let output = match result {
        Ok(output) => output,
        Err(error) => {
            println!("{kind}: {error}");
            return false;
        }
    };
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    println!("{kind}: {}\n{stdout}", output.status);
    if !output.status.success()
        || !required
            .iter()
            .all(|required| stdout.lines().any(|line| line == *required))
    {
        println!("{kind} stderr: {stderr}");
        return false;
    }
    true
}

fn main() {
    let mut ok = query(
        "version",
        &["-vV"],
        &["host: x86_64-unknown-mantos", "release: 1.102.0-nightly"],
    );
    for explicit in [false, true] {
        let mut args = vec!["-", "--crate-name", "___", "--print=file-names"];
        if explicit {
            args.extend([
                "--target",
                "/x86_64-unknown-mantos.json",
                "-Zunstable-options",
            ]);
        }
        for name in ["bin", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"] {
            args.extend(["--crate-type", name]);
        }
        args.extend([
            "--print=sysroot",
            "--print=split-debuginfo",
            "--print=crate-name",
            "--print=cfg",
            "-Wwarnings",
        ]);
        ok &= query(
            if explicit { "target" } else { "host" },
            &args,
            &[
                "___",
                "lib___.rlib",
                "/",
                "target_arch=\"x86_64\"",
                "target_os=\"mantos\"",
                "target_pointer_width=\"64\"",
            ],
        );
    }
    if !ok {
        std::process::exit(1);
    }
    println!("compiler queries ok");
}
