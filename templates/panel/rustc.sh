#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Cargo starts the compiler through this script (.cargo/config.toml). It has the compiler write
# "home" for your home directory and "cargo" for cargo's: source paths stand in panic messages and
# debug information, and with them your account's name would get into every program you pass on.
set -eu
: "${HOME:?}"
exec "$@" --remap-path-prefix="$HOME=home" --remap-path-prefix="${CARGO_HOME:-$HOME/.cargo}=cargo"
