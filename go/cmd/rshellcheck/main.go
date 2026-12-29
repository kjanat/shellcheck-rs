// Command rshellcheck runs the native rshellcheck binary of its own module version.
package main

import (
	"os"

	"github.com/kjanat/shellcheck-rs/go/v3/internal/nativebinary"
)

func main() {
	os.Exit(nativebinary.Run("rshellcheck"))
}
