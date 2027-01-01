"""Wire the pinned in-tree Cranelift backend into the static driver."""

from pathlib import Path
import re
import json
import shutil
import subprocess


def replace(path, before, after):
    text = path.read_text()
    if text.count(before) != 1:
        raise ValueError(f"unexpected pinned source in {path}: {before}")
    path.write_text(text.replace(before, after))


if __name__ == '__main__':
    backend = Path('compiler/rustc_codegen_cranelift')
    interface = Path('compiler/rustc_interface')
    replace(Path('Cargo.toml'), '  "compiler/rustc_codegen_cranelift",\n', '')
    source = backend / 'src/lib.rs'
    # The plugin normally imports compiler internals from the host dylib.
    replace(source, '#[allow(unused_extern_crates)]\nextern crate rustc_driver;', '')
    crates = re.findall(r'^extern crate (rustc_\w+);', source.read_text(), re.M)
    deps = ''.join(f'{name} = {{ path = "../{name}" }}\n' for name in crates
                   if name != 'rustc_structures')  # JIT only
    manifest = backend / 'Cargo.toml'
    replace(manifest, 'crate-type = ["dylib"]', 'crate-type = ["rlib"]')
    replace(manifest, '"all-native-arch"', '"x86"')
    replace(manifest, '[dependencies]\n', '[dependencies]\n' + deps)
    replace(interface / 'Cargo.toml', '[dependencies]\n',
            '[dependencies]\nrustc_codegen_cranelift = { path = "../rustc_codegen_cranelift" }\n')
    replace(interface / 'src/util.rs', '"dummy" => || Box::new(DummyCodegenBackend),',
            '"cranelift" => rustc_codegen_cranelift::__rustc_codegen_backend,\n'
            '            "dummy" => || Box::new(DummyCodegenBackend),')

    metadata = json.loads(subprocess.check_output([
        'cargo', '+nightly-2026-12-01', 'metadata', '--format-version', '1',
        '--filter-platform', 'x86_64-unknown-linux-gnu',
    ]))
    package, = [p for p in metadata['packages'] if p['name'] == 'target-lexicon' and p['version'].startswith('0.13.')]
    local = Path('mantos-lexicon')
    shutil.copytree(Path(package['manifest_path']).parent, local)
    replace(local / 'build.rs', 'Triple::from_str(&target)',
            '// Select the x86-64 ELF ISA; MantOS target features supply the SSE2 ABI.\n'
            '            Triple::from_str(if target == "x86_64-unknown-mantos" { "x86_64-unknown-none-elf" } else { &target })')
    with Path('Cargo.toml').open('a') as manifest_file:
        manifest_file.write('\n[patch.crates-io.target-lexicon]\npath = "mantos-lexicon"\n')
