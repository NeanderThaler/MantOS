#!/bin/sh
# Cargo sets CARGO_PKG_NAME only for the workspace member being compiled.
rustc=$1
shift
case ${CARGO_PKG_NAME:-} in
    mantos-core|mantos64|mantos-arm-smoke)
        exec "$rustc" -Dwarnings "$@"
        ;;
    *)
        exec "$rustc" "$@"
        ;;
esac
