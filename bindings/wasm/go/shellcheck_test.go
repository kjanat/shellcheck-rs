package shellcheck

import (
	"context"
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2/rshellcheck"
)

func TestTheOldNameChecksAScript(t *testing.T) {
	wasm, err := os.ReadFile("../../../target/wasm32-unknown-unknown/release/rshellcheck_wasm.wasm")
	if err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	var checker *rshellcheck.Checker
	checker, err = New(ctx, wasm)
	if err != nil {
		t.Fatal(err)
	}
	defer checker.Close(ctx)
	result, err := checker.Check(ctx, json.RawMessage(`{"script":"#!/bin/sh\necho $value\n"}`))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(result), "2086") {
		t.Fatalf("%s", result)
	}
}
