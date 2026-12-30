# Native rshellcheck

[![rshellcheck on crates.io](https://img.shields.io/crates/v/rshellcheck?label=rshellcheck&logo=rust&labelColor=B7410E&color=black)](https://crates.io/crates/rshellcheck)
[![rshellcheck on npm](https://img.shields.io/npm/v/@kjanat/rshellcheck?logo=npm&labelColor=CB3837&color=black)](https://www.npmjs.com/package/@kjanat/rshellcheck)
[![rshellcheck on PyPI](https://img.shields.io/pypi/v/rshellcheck?logo=python&logoColor=white&labelColor=3776AB&color=black)](https://pypi.org/project/rshellcheck/)
[![Conformance](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE)

The [rshellcheck](https://github.com/kjanat/shellcheck-rs) command line tool,
installed with npm. rshellcheck is a port of ShellCheck to Rust. It takes
ShellCheck's options and reports ShellCheck's codes. This package runs the
prebuilt executable for your platform: installing it needs no compiler and runs
no install script.

## Install

In a project:

```sh
npm install --save-dev @kjanat/rshellcheck
npx rshellcheck script.sh
```

On your PATH:

```sh
npm install --global @kjanat/rshellcheck
rshellcheck script.sh
```

Once, without installing it:

```sh
npx @kjanat/rshellcheck script.sh
```

## Use

Lint the shell scripts of a project from `package.json`:

```json
{
  "scripts": {
    "lint:sh": "rshellcheck scripts/*.sh"
  }
}
```

The options are ShellCheck's:

```sh
rshellcheck --shell=bash --severity=warning deploy.sh
rshellcheck --format=gcc scripts/*.sh
rshellcheck --exclude=SC2086,SC2155 build.sh
git ls-files '*.sh' | rshellcheck --files-from=-
```

rshellcheck reads `.shellcheckrc` and `.editorconfig` files, and exits with
status 1 when it reports a finding. More in the [project README](https://github.com/kjanat/shellcheck-rs#readme).

## Platforms

| Operating system | Processors            | Package                                  |
| ---------------- | --------------------- | ---------------------------------------- |
| Linux            | x64, ia32, arm64, arm | `@rshellcheck/rshellcheck-linux-<cpu>`   |
| macOS            | x64, arm64            | `@rshellcheck/rshellcheck-darwin-<cpu>`  |
| Windows          | x64, ia32, arm64      | `@rshellcheck/rshellcheck-win32-<cpu>`   |
| FreeBSD          | x64, ia32             | `@rshellcheck/rshellcheck-freebsd-<cpu>` |
| Android, Termux  | x64, ia32, arm64, arm | `@rshellcheck/rshellcheck-android-<cpu>` |

The Linux executables are linked statically, so they run on glibc systems and
on musl systems such as Alpine. The Windows executables need no Visual C++
runtime.

Each platform package holds one executable and is an optional dependency of
`@kjanat/rshellcheck`. npm installs only the package whose `os` and `cpu` match
the machine. The `rshellcheck` command starts that executable with your
arguments, terminal and environment, and exits with its status.

## Requirements

- Node.js 22.18 or later in the 22 line, or 24.2 and later.
- Optional dependencies. npm, pnpm, Yarn and Bun install them by default.

## Troubleshooting

`Missing @rshellcheck/rshellcheck-<os>-<cpu>` means that the platform package
is not installed. `npm install --omit=optional` leaves it out, and so can a
lockfile written on another machine. Install it again:

```sh
npm install --include=optional
```

`rshellcheck does not support <os>-<cpu>` means that no executable is built for
that platform. Build rshellcheck from source with
`cargo install rshellcheck --locked`.

## JavaScript

The package exports `binaryPath`. It returns the `URL` of the executable for
this platform, or for the `platform` and `arch` that you pass:

```js
import { binaryPath } from '@kjanat/rshellcheck';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

spawnSync(fileURLToPath(binaryPath()), ['script.sh'], { stdio: 'inherit' });
```

To check scripts inside a JavaScript process without an executable, use
[`@kjanat/rshellcheck-wasm`](https://www.npmjs.com/package/@kjanat/rshellcheck-wasm).

## License

GPL-3.0-or-later. See
[LICENSE](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE).
