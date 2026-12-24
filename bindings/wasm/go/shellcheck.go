// Package shellcheck is the old name of package rshellcheck.
//
// Deprecated: import github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2/rshellcheck.
package shellcheck

import (
	"context"

	"github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2/rshellcheck"
)

// Checker is [rshellcheck.Checker].
type Checker = rshellcheck.Checker

// New calls [rshellcheck.New].
func New(ctx context.Context, wasm []byte) (*Checker, error) {
	return rshellcheck.New(ctx, wasm)
}
