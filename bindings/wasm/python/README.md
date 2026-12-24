# rshellcheck-wasm

[![rshellcheck-wasm on npm](https://img.shields.io/npm/v/@kjanat/rshellcheck-wasm?logo=npm&labelColor=CB3837&color=black)](https://www.npmjs.com/package/@kjanat/rshellcheck-wasm)
[![rshellcheck-wasm on PyPI](https://img.shields.io/pypi/v/rshellcheck-wasm?logo=python&logoColor=white&labelColor=3776AB&color=black)](https://pypi.org/project/rshellcheck-wasm/)
[![WASM core](https://github.com/kjanat/shellcheck-rs/actions/workflows/wasm.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/wasm.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE)

Run the Rust ShellCheck analysis core from Python through WebAssembly.

```sh
pip install rshellcheck-wasm
```

```python
from rshellcheck_wasm import Checker

with Checker() as checker:
    result = checker.check({"script": "#!/bin/sh\necho $value\n"})
    print(result["comments"])
```

The wheel includes the WASM module and uses Wasmtime. No Rust compiler or
ShellCheck executable is required. Python 3.12 or later is supported.

See the [binding documentation](https://github.com/kjanat/shellcheck-rs/tree/master/bindings/wasm)
for source-file handling, configuration and the request/response format.
