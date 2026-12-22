# Tools for the checks. Source this file; it sets W, the folder for all results.
W=${MANTOS_QA:-$HOME/.cache/mantos-qa}
mkdir -p "$W/bin"
# Tools that were unpacked without root are optional: W/bin comes first, W/root last.
export PATH=$W/bin:$PATH:$W/root/usr/bin:$W/root/usr/sbin:/usr/local/i386elfgcc/bin
[ -d "$W/pydeps" ] && export PYTHONPATH=$W/pydeps
[ -d "$HOME/phase2-toolchain/usr/lib/x86_64-linux-gnu" ] &&
  export LD_LIBRARY_PATH=$HOME/phase2-toolchain/usr/lib/x86_64-linux-gnu
export MTOOLS_SKIP_CHECK=1
missing=
for tool in cargo nasm python3 rsync qemu-system-x86_64 qemu-system-arm mcopy; do
  command -v $tool > /dev/null || missing="$missing $tool"
done
[ -z "$missing" ] || echo "missing tools:$missing"