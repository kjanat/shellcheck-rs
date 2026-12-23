# Shell completions

`rshellcheck --completions` prints the completion script for the shell `$SHELL`
names, or for PowerShell when `$SHELL` names none and `$PSModulePath` is set.
`--completions=SHELL` (or `--completions SHELL`) picks `bash`, `zsh`, `fish` or
`powershell`:

```sh
mkdir -p ~/.local/share/bash-completion/completions
rshellcheck --completions bash > ~/.local/share/bash-completion/completions/rshellcheck

mkdir -p ~/.zfunc
rshellcheck --completions zsh > ~/.zfunc/_rshellcheck

mkdir -p ~/.config/fish/completions
rshellcheck --completions fish > ~/.config/fish/completions/rshellcheck.fish
```

```powershell
$dir = Split-Path $PROFILE
New-Item -ItemType Directory -Force $dir | Out-Null
rshellcheck --completions powershell |
  Set-Content -Encoding utf8 (Join-Path $dir rshellcheck.ps1)
Add-Content $PROFILE '. (Join-Path $PSScriptRoot rshellcheck.ps1)'
```

Zsh loads `~/.zfunc/_rshellcheck` when `~/.zshrc` has `fpath=(~/.zfunc $fpath)`
before `compinit`.
