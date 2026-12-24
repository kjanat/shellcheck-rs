// Command shellcheck is rshellcheck under the name that other tools look for on PATH.
package main

import (
	"os"

	"github.com/kjanat/shellcheck-rs/go/v2/internal/nativebinary"
)

func main() {
	os.Exit(nativebinary.Run("shellcheck"))
}
