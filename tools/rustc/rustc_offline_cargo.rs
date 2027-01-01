//! Bounded offline Cargo for local path dependencies on MantOS.
//!
//! This is deliberately not a registry, Git, workspace, or build-script
//! implementation. It builds libraries and one binary with the guest rustc
//! and the guest static linker.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

const RUSTC: &str = "/bin/rustc";
const LINKER: &str = "/bin/ld";
const RUNTIME: &str = "/runtime.a";

type Result<T> = std::result::Result<T, String>;
const TARGET: &str = "/x86_64-unknown-mantos.json";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Dependency {
    key: String,
    path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binary {
    name: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct Package {
    name: String,
    edition: String,
    lib: Option<PathBuf>,
    bin: Option<Binary>,
    dependencies: Vec<Dependency>,
    unwind: bool,
}

#[derive(Debug, Clone)]
struct BuiltPackage {
    rlib: PathBuf,
}

#[derive(Debug, Default)]
struct ParsedManifest {
    name: Option<String>,
    edition: Option<String>,
    lib_path: Option<String>,
    lib_name: Option<String>,
    bin_name: Option<String>,
    bin_path: Option<String>,
    dependencies: Vec<(String, String)>,
}

fn assignment(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

fn quoted(value: &str) -> Option<String> {
    let value = value.trim();
    let rest = value.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn dependency_path(value: &str) -> Result<String> {
    if let Some(start) = value.find("path") {
        let after = &value[start + 4..];
        if let Some((_, path)) = assignment(after) {
            if let Some(path) = quoted(path) {
                return Ok(path);
            }
        }
    }
    Err("only path dependencies are supported; registry, Git, and network dependencies are disabled".into())
}

fn parse_manifest(text: &str) -> Result<ParsedManifest> {
    let mut result = ParsedManifest::default();
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if !line.ends_with(']') {
                return Err(format!("invalid manifest section: {line}"));
            }
            section = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .to_string();
            continue;
        }
        let Some((key, value)) = assignment(line) else {
            continue;
        };
        match section.as_str() {
            "package" => match key {
                "name" => result.name = quoted(value),
                "edition" => result.edition = quoted(value),
                _ => {}
            },
            "lib" => match key {
                "path" => result.lib_path = quoted(value),
                "name" => result.lib_name = quoted(value),
                _ => {}
            },
            "bin" => match key {
                "name" => result.bin_name = quoted(value),
                "path" => result.bin_path = quoted(value),
                _ => {}
            },
            "dependencies" => {
                let path = dependency_path(value)?;
                result.dependencies.push((key.to_string(), path));
            }
            "dev-dependencies" | "build-dependencies" => {
                return Err(format!("{section} are not supported by offline Cargo"));
            }
            section if section.contains("dependenc") => {
                return Err(format!(
                    "dependency section {section} is not supported; use [dependencies] with path entries"
                ));
            }
            "workspace" if key == "members" && value != "[]" => {
                return Err("workspace members are not supported; use path dependencies".into());
            }
            _ => {}
        }
    }
    Ok(result)
}

fn crate_name(name: &str) -> String {
    name.replace('-', "_")
}

fn read_source(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

fn absolute_path(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|error| format!("cannot get current directory: {error}"))?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::RootDir => normalized.push("/"),
            Component::Normal(part) => normalized.push(part),
            Component::Prefix(_) => return Err("Windows path prefixes are not supported".into()),
        }
    }
    fs::metadata(&normalized)
        .map_err(|error| format!("cannot access {}: {error}", normalized.display()))?;
    Ok(normalized)
}

fn load_package(directory: &Path) -> Result<Package> {
    let directory = absolute_path(directory)?;
    let manifest_path = directory.join("Cargo.toml");
    let manifest = parse_manifest(&read_source(&manifest_path)?)?;
    let name = manifest
        .name
        .ok_or_else(|| format!("{} has no package name", manifest_path.display()))?;
    let edition = manifest.edition.unwrap_or_else(|| "2021".into());
    if let Some(lib_name) = manifest.lib_name {
        if crate_name(&lib_name) != crate_name(&name) {
            return Err("renamed library targets are not supported by offline Cargo".into());
        }
    }
    let lib = match manifest.lib_path {
        Some(path) => Some(directory.join(path)),
        None if directory.join("src/lib.rs").is_file() => Some(directory.join("src/lib.rs")),
        None => None,
    };
    let bin = match manifest.bin_path {
        Some(path) => Some(Binary {
            name: manifest.bin_name.unwrap_or_else(|| name.clone()),
            path: directory.join(path),
        }),
        None if directory.join("src/main.rs").is_file() => Some(Binary {
            name: manifest.bin_name.unwrap_or_else(|| name.clone()),
            path: directory.join("src/main.rs"),
        }),
        None => None,
    };
    if lib.is_none() && bin.is_none() {
        return Err(format!(
            "{} has neither src/lib.rs nor src/main.rs",
            directory.display()
        ));
    }
    let mut unwind = false;
    for source in [lib.as_ref(), bin.as_ref().map(|bin| &bin.path)]
        .into_iter()
        .flatten()
    {
        let text = read_source(source)?;
        if !text.contains("#![no_std]") {
            unwind = true;
        }
    }
    let mut dependencies = Vec::new();
    for (key, path) in manifest.dependencies {
        let path = absolute_path(&directory.join(path))
            .map_err(|error| format!("cannot resolve dependency {key}: {error}"))?;
        dependencies.push(Dependency { key, path });
    }
    Ok(Package {
        name,
        edition,
        lib,
        bin,
        dependencies,
        unwind,
    })
}

fn os(value: impl Into<OsString>) -> OsString {
    value.into()
}

fn run(program: &str, args: &[OsString], directory: &Path) -> Result<()> {
    println!("running {program}");
    let status = Command::new(program)
        .args(args)
        .current_dir(directory)
        .status()
        .map_err(|error| format!("cannot run {program}: {error}"))?;
    if !status.success() {
        return Err(format!("{program} failed with {status}"));
    }
    Ok(())
}

fn extern_arguments(package: &Package, built: &BTreeMap<String, BuiltPackage>) -> Vec<OsString> {
    let mut args = Vec::new();
    for dependency in &package.dependencies {
        let name = crate_name(&dependency.key);
        if let Some(built) = built.get(&name) {
            args.push(os("--extern"));
            args.push(os(format!("{}={}", name, built.rlib.display())));
        }
    }
    args
}

fn common_arguments(package: &Package, dependencies: &Path, unwind: bool) -> Vec<OsString> {
    vec![
        os("--edition"),
        os(&package.edition),
        os("--target"),
        os(TARGET),
        os("--sysroot"),
        os("/"),
        os("-Zunstable-options"),
        os("-C"),
        os(format!("panic={}", if unwind { "unwind" } else { "abort" })),
        os("-Ccodegen-units=1"),
        os("-L"),
        os(format!("dependency={}", dependencies.display())),
    ]
}

fn build_library(
    package: &Package,
    source: &Path,
    dependencies: &Path,
    built: &BTreeMap<String, BuiltPackage>,
    directory: &Path,
) -> Result<BuiltPackage> {
    let name = manifest_lib_name(package);
    let output = dependencies.join(format!("lib{name}.rlib"));
    let mut args = common_arguments(package, dependencies, package.unwind);
    args.extend([
        os("--crate-name"),
        os(&name),
        os("--crate-type"),
        os("rlib"),
        os("-o"),
        os(output.as_os_str()),
    ]);
    args.extend(extern_arguments(package, built));
    args.push(source.as_os_str().to_os_string());
    run(RUSTC, &args, directory)?;
    Ok(BuiltPackage { rlib: output })
}

fn manifest_lib_name(package: &Package) -> String {
    crate_name(&package.name)
}

fn build_package(
    package: &Package,
    dependencies: &Path,
    built: &mut BTreeMap<String, BuiltPackage>,
    visiting: &mut BTreeSet<String>,
    directory: &Path,
) -> Result<()> {
    let name = manifest_lib_name(package);
    if built.contains_key(&name) {
        return Ok(());
    }
    if !visiting.insert(name.clone()) {
        return Err(format!("dependency cycle at {name}"));
    }
    for dependency in &package.dependencies {
        let dependency_package = load_package(&dependency.path)?;
        let dependency_name = manifest_lib_name(&dependency_package);
        if dependency_name != crate_name(&dependency.key) {
            return Err(format!(
                "renamed dependency {}={} is not supported",
                dependency.key, dependency_package.name
            ));
        }
        build_package(
            &dependency_package,
            dependencies,
            built,
            visiting,
            directory,
        )?;
    }
    if let Some(source) = &package.lib {
        let built_package = build_library(package, source, dependencies, built, directory)?;
        built.insert(name.clone(), built_package);
    }
    visiting.remove(&name);
    Ok(())
}

fn build_binary(
    package: &Package,
    binary: &Binary,
    dependencies: &Path,
    built: &BTreeMap<String, BuiltPackage>,
    directory: &Path,
) -> Result<PathBuf> {
    let object = dependencies.join(format!("{}.o", binary.name));
    let output = dependencies
        .parent()
        .unwrap_or(dependencies)
        .join(&binary.name);
    let mut args = common_arguments(package, dependencies, package.unwind);
    args.extend([
        os("--crate-name"),
        os(crate_name(&binary.name)),
        os("--crate-type"),
        os("bin"),
        os("--emit=obj"),
        os("-o"),
        os(object.as_os_str()),
    ]);
    args.extend(extern_arguments(package, built));
    args.push(binary.path.as_os_str().to_os_string());
    run(RUSTC, &args, directory)?;
    let mut link = vec![os(object.as_os_str()), os(output.as_os_str())];
    for package in built.values() {
        link.push(package.rlib.as_os_str().to_os_string());
    }
    if package.unwind {
        link.push(os(RUNTIME));
    }
    run(LINKER, &link, directory)?;
    Ok(output)
}

fn build(manifest_path: &Path) -> Result<PathBuf> {
    let manifest_path = absolute_path(manifest_path)
        .map_err(|error| format!("cannot resolve manifest: {error}"))?;
    let root = manifest_path
        .parent()
        .ok_or_else(|| "manifest has no parent directory".to_string())?
        .to_path_buf();
    let package = load_package(&root)?;
    let debug = root.join("target/debug");
    let dependencies = debug.join("deps");
    fs::create_dir_all(&dependencies)
        .map_err(|error| format!("cannot create {}: {error}", dependencies.display()))?;
    let mut built = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    build_package(&package, &dependencies, &mut built, &mut visiting, &root)?;
    let binary = package
        .bin
        .as_ref()
        .ok_or_else(|| "offline Cargo currently requires a binary target".to_string())?;
    let output = build_binary(&package, binary, &dependencies, &built, &root)?;
    println!("Finished offline build: {}", output.display());
    Ok(output)
}

fn usage() -> Result<()> {
    Err("usage: cargo build --offline [--manifest-path PATH]".into())
}

fn run_cli(args: &[String]) -> Result<()> {
    match args {
        [version] if version == "--version" || version == "-V" => {
            println!("cargo 0.103.0-mantos-offline");
            Ok(())
        }
        [command, rest @ ..] if command == "build" => {
            if !rest.iter().any(|arg| arg == "--offline") {
                return Err("offline Cargo requires --offline".into());
            }
            let mut manifest = env::current_dir()
                .map_err(|error| error.to_string())?
                .join("Cargo.toml");
            let mut index = 0;
            while index < rest.len() {
                match rest[index].as_str() {
                    "--offline" => {}
                    "--manifest-path" => {
                        index += 1;
                        let path = rest
                            .get(index)
                            .ok_or_else(|| "--manifest-path needs a path".to_string())?;
                        manifest = PathBuf::from(path);
                    }
                    argument => return Err(format!("unsupported argument: {argument}")),
                }
                index += 1;
            }
            build(&manifest).map(|_| ())
        }
        _ => usage(),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(error) = run_cli(&args) {
        eprintln!("cargo: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_path_dependencies_and_package_metadata() {
        let manifest = parse_manifest(
            r#"
                [package]
                name = "cargo-probe"
                edition = "2021"
                [dependencies]
                message = { path = "message" }
                [workspace]
            "#,
        )
        .unwrap();
        assert_eq!(manifest.name.as_deref(), Some("cargo-probe"));
        assert_eq!(manifest.edition.as_deref(), Some("2021"));
        assert_eq!(manifest.dependencies[0].0, "message");
        assert_eq!(manifest.dependencies[0].1, "message");
    }

    #[test]
    fn rejects_network_dependencies_and_workspace_members() {
        assert!(parse_manifest("[dependencies]\nserde = \"1\"").is_err());
        assert!(parse_manifest("[workspace]\nmembers = [\"a\"]").is_err());
        assert!(parse_manifest("[build-dependencies]\ncc = \"1\"").is_err());
    }

    #[test]
    fn rejects_unsupported_dependency_tables() {
        for manifest in [
            "[dependencies.message]\npath = \"message\"",
            "[target.'cfg(unix)'.dependencies]\nserde = \"1\"",
            "[target.x86_64-unknown-mantos.dependencies.message]\npath = \"message\"",
        ] {
            let error = parse_manifest(manifest).unwrap_err();
            assert!(error.contains("not supported"), "{error}");
        }
    }

    #[test]
    fn normalizes_crate_names() {
        assert_eq!(crate_name("cargo-probe"), "cargo_probe");
    }
}
