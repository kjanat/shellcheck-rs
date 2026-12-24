# Native rshellcheck

[![rshellcheck on crates.io](https://img.shields.io/crates/v/rshellcheck?label=rshellcheck&logo=rust&labelColor=B7410E&color=black)](https://crates.io/crates/rshellcheck)
[![rshellcheck on npm](https://img.shields.io/npm/v/@kjanat/rshellcheck?logo=npm&labelColor=CB3837&color=black)](https://www.npmjs.com/package/@kjanat/rshellcheck)
[![rshellcheck on PyPI](https://img.shields.io/pypi/v/rshellcheck?logo=python&logoColor=white&labelColor=3776AB&color=black)](https://pypi.org/project/rshellcheck/)
[![Rust conformance](https://github.com/kjanat/shellcheck-rs/actions/workflows/rust.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/rust.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE)

Install the Rust ShellCheck CLI with npm:

```sh
npm install --save-dev @kjanat/rshellcheck
npx rshellcheck script.sh
```

The package selects a prebuilt binary for your operating system and CPU.
Keep npm's optional dependencies enabled. No compiler or install script is
required. Linux binaries are statically linked with musl and work on glibc
and musl systems.

For programmatic use, `binaryPath()` returns the installed executable path:

```js
import { binaryPath } from '@kjanat/rshellcheck';
import { spawnSync } from 'node:child_process';
spawnSync(binaryPath(), ['script.sh'], { stdio: 'inherit' });
```

For an in-process JavaScript or browser API, use `@kjanat/rshellcheck-wasm`.
