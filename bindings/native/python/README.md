# Native rshellcheck

[![rshellcheck on crates.io](https://img.shields.io/crates/v/rshellcheck?label=rshellcheck&logo=rust&labelColor=B7410E&color=black)](https://crates.io/crates/rshellcheck)
[![rshellcheck on npm](https://img.shields.io/npm/v/@kjanat/rshellcheck?logo=npm&labelColor=CB3837&color=black)](https://www.npmjs.com/package/@kjanat/rshellcheck)
[![rshellcheck on PyPI](https://img.shields.io/pypi/v/rshellcheck?logo=python&logoColor=white&labelColor=3776AB&color=black)](https://pypi.org/project/rshellcheck/)
[![Conformance](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE)

Install the native ShellCheck CLI:

```sh
uv tool install rshellcheck
rshellcheck script.sh
```

Or use `pip install rshellcheck` in a virtual environment.

Each platform wheel contains the executable from the corresponding rshellcheck
release. Installation needs no compiler and downloads no additional executable.
Supported wheels cover Windows (x64, x86, ARM64), macOS (Intel and Apple Silicon),
and Linux (x64, x86, ARM64, ARMv7) on glibc and musl.

For the in-process Python API, install `rshellcheck-wasm` instead.
