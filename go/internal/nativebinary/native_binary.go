// Package nativebinary installs the rshellcheck release of its own module version and runs it.
package nativebinary

import (
	"archive/tar"
	"archive/zip"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"runtime/debug"
	"strings"
	"time"
)

const (
	repository       = "kjanat/shellcheck-rs"
	releaseBase      = "https://github.com/" + repository + "/releases/download"
	signerWorkflow   = repository + "/.github/workflows/release.yml"
	ghAuthRequired   = 4
	tagPrefix        = "rshellcheck-v"
	maxArchive       = 256 << 20
	installWait      = 2 * time.Minute
	staleLock        = 10 * time.Minute
	pollInterval     = 100 * time.Millisecond
	wrapperFailure   = 69
	verificationWait = time.Minute
)

var targets = map[string]string{
	"linux/amd64":   "x86_64-unknown-linux-musl",
	"linux/386":     "i686-unknown-linux-musl",
	"linux/arm64":   "aarch64-unknown-linux-musl",
	"linux/arm":     "armv7-unknown-linux-musleabihf",
	"darwin/amd64":  "x86_64-apple-darwin",
	"darwin/arm64":  "aarch64-apple-darwin",
	"windows/amd64": "x86_64-pc-windows-msvc",
	"windows/386":   "i686-pc-windows-msvc",
	"windows/arm64": "aarch64-pc-windows-msvc",
	"freebsd/amd64": "x86_64-unknown-freebsd",
	"freebsd/386":   "i686-unknown-freebsd",
	"android/arm64": "aarch64-linux-android",
	"android/arm":   "armv7-linux-androideabi",
	"android/amd64": "x86_64-linux-android",
	"android/386":   "i686-linux-android",
}

var (
	taggedVersion   = regexp.MustCompile(`^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$`)
	pseudoVersion   = regexp.MustCompile(`(?:-|[.-]0\.)\d{14}-[0-9a-f]{12}$`)
	wrapperRevision = regexp.MustCompile(`-wrapper\.\d+$`)
)

type release struct {
	command string
	label   string
	target  string
	windows bool
	base    string
	dir     string
	gh      string
	log     io.Writer
	proof   *assetProof
}

// Run starts the native binary with the arguments and streams of this process and returns its exit
// code. The messages of the installer itself start with the name of the command.
func Run(command string) int {
	return run(command, os.Args[1:], os.Stdin, os.Stdout, os.Stderr)
}

func run(command string, args []string, stdin io.Reader, stdout, stderr io.Writer) int {
	cache, err := os.UserCacheDir()
	if err != nil {
		fmt.Fprintf(stderr, "%s: %v\n", command, err)
		return wrapperFailure
	}
	rel, err := resolve(command, moduleVersion(), runtime.GOOS, runtime.GOARCH, releaseBase, cache)
	if err != nil {
		fmt.Fprintf(stderr, "%s: %v\n", command, err)
		return wrapperFailure
	}
	rel.gh, _ = exec.LookPath("gh")
	rel.log = stderr
	binary, err := rel.ensure(&http.Client{Timeout: 5 * time.Minute})
	if err != nil {
		fmt.Fprintf(stderr, "%s: %v\n", command, err)
		return wrapperFailure
	}
	return execute(command, binary, args, stdin, stdout, stderr)
}

func moduleVersion() string {
	info, ok := debug.ReadBuildInfo()
	if !ok {
		return ""
	}
	return info.Main.Version
}

func resolve(command, version, goos, goarch, base, cache string) (*release, error) {
	if taggedVersion.MatchString(version) && pseudoVersion.MatchString(version) {
		// Source-pinned wrapper builds carry the reviewed native release too.
		version = "v" + bundledVersion
	}
	if !taggedVersion.MatchString(version) {
		return nil, fmt.Errorf("built from %q; install a tagged version, for example go install github.com/kjanat/shellcheck-rs/go/v2/cmd/%s@latest", version, command)
	}
	target, ok := targets[goos+"/"+goarch]
	if !ok {
		return nil, fmt.Errorf("no rshellcheck release for %s/%s", goos, goarch)
	}
	label := releaseLabel(version)
	rel := &release{
		command: command,
		label:   label,
		target:  target,
		windows: goos == "windows",
		base:    base + "/" + tagPrefix + label,
		dir:     filepath.Join(cache, "rshellcheck", label, target),
		log:     io.Discard,
	}
	if label == bundledVersion {
		proof, ok := reviewedAssets[target]
		if !ok {
			return nil, fmt.Errorf("no reviewed release proof for %s", target)
		}
		rel.proof = &proof
	}
	return rel, nil
}

func releaseLabel(version string) string {
	return wrapperRevision.ReplaceAllLiteralString(strings.TrimPrefix(version, "v"), "")
}

func (r *release) archive() string {
	if r.windows {
		return fmt.Sprintf("rshellcheck-%s-%s.zip", r.label, r.target)
	}
	return fmt.Sprintf("rshellcheck-%s-%s.tar.gz", r.label, r.target)
}

func (r *release) member() string {
	name := "rshellcheck"
	if r.windows {
		name += ".exe"
	}
	return fmt.Sprintf("rshellcheck-%s-%s/%s", r.label, r.target, name)
}

func (r *release) binary() string {
	return filepath.Join(r.dir, filepath.Base(r.member()))
}

func (r *release) ensure(client *http.Client) (string, error) {
	binary := r.binary()
	if present, err := r.cachedBinary(); err != nil {
		return "", err
	} else if present {
		return binary, nil
	}
	if err := os.MkdirAll(r.dir, 0o755); err != nil {
		return "", err
	}
	lock := binary + ".lock"
	deadline := time.Now().Add(installWait)
	for {
		handle, err := os.OpenFile(lock, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o644)
		if err == nil {
			handle.Close()
			if present, err := r.cachedBinary(); err != nil {
				os.Remove(lock)
				return "", err
			} else if present {
				os.Remove(lock)
				return binary, nil
			}
			err = r.install(client, binary)
			os.Remove(lock)
			if err != nil {
				return "", err
			}
			return binary, nil
		}
		if !errors.Is(err, os.ErrExist) {
			return "", err
		}
		if present, err := r.cachedBinary(); err != nil {
			return "", err
		} else if present {
			return binary, nil
		}
		if info, err := os.Stat(lock); err == nil && time.Since(info.ModTime()) > staleLock {
			os.Remove(lock)
			continue
		}
		if time.Now().After(deadline) {
			return "", fmt.Errorf("another process has been installing %s for over %s", binary, installWait)
		}
		time.Sleep(pollInterval)
	}
}

func (r *release) install(client *http.Client, binary string) error {
	var want string
	if r.proof != nil {
		want = r.proof.archiveSHA256
	} else {
		sums, err := fetch(client, r.base+"/SHA256SUMS")
		if err != nil {
			return err
		}
		want, err = checksum(sums, r.archive())
		if err != nil {
			return err
		}
	}
	data, err := fetch(client, r.base+"/"+r.archive())
	if err != nil {
		return err
	}
	got := sha256.Sum256(data)
	if hex.EncodeToString(got[:]) != want {
		return fmt.Errorf("%s: SHA-256 %x does not match expected checksum", r.archive(), got)
	}
	if err := r.verify(data); err != nil {
		return err
	}
	var contents []byte
	if r.windows {
		contents, err = fromZip(data, r.member())
	} else {
		contents, err = fromTarGz(data, r.member())
	}
	if err != nil {
		return fmt.Errorf("%s: %w", r.archive(), err)
	}
	if r.proof != nil && fmt.Sprintf("%x", sha256.Sum256(contents)) != r.proof.binarySHA256 {
		return fmt.Errorf("%s: extracted binary does not match reviewed checksum", r.archive())
	}
	temp, err := os.CreateTemp(r.dir, ".rshellcheck-*")
	if err != nil {
		return err
	}
	name := temp.Name()
	if _, err := temp.Write(contents); err != nil {
		temp.Close()
		os.Remove(name)
		return err
	}
	if err := temp.Close(); err != nil {
		os.Remove(name)
		return err
	}
	if err := os.Chmod(name, 0o755); err != nil {
		os.Remove(name)
		return err
	}
	if err := os.Rename(name, binary); err != nil {
		os.Remove(name)
		if present, statErr := r.cachedBinary(); statErr == nil && present {
			return nil
		}
		return err
	}
	return nil
}

func (r *release) verify(data []byte) error {
	name := r.archive()
	if r.gh == "" {
		if r.proof != nil {
			return fmt.Errorf("%s: provenance verification requires gh", name)
		}
		fmt.Fprintf(r.log, "%s: %s: provenance not verified, gh is not installed\n", r.command, name)
		return nil
	}
	temp, err := os.CreateTemp(r.dir, ".archive-*")
	if err != nil {
		return err
	}
	defer os.Remove(temp.Name())
	if _, err := temp.Write(data); err != nil {
		temp.Close()
		return err
	}
	if err := temp.Close(); err != nil {
		return err
	}
	args := []string{
		"attestation", "verify", temp.Name(),
		"--repo", repository,
		"--signer-workflow", signerWorkflow,
		"--source-ref", "refs/tags/" + tagPrefix + r.label,
	}
	if r.proof != nil {
		proofDir, err := os.MkdirTemp(r.dir, ".provenance-*")
		if err != nil {
			return err
		}
		defer os.RemoveAll(proofDir)
		args, err = offlineArguments(args, proofDir)
		if err != nil {
			return err
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), verificationWait)
	defer cancel()
	command := exec.CommandContext(ctx, r.gh, args...)
	output, err := command.CombinedOutput()
	if err == nil {
		return nil
	}
	var exit *exec.ExitError
	if r.proof == nil && errors.As(err, &exit) && exit.ExitCode() == ghAuthRequired {
		fmt.Fprintf(r.log, "%s: %s: provenance not verified, gh is not signed in\n", r.command, name)
		return nil
	}
	return fmt.Errorf("%s: provenance verification failed: %w\n%s", name, err, bytes.TrimSpace(output))
}

func fetch(client *http.Client, url string) ([]byte, error) {
	response, err := client.Get(url)
	if err != nil {
		return nil, err
	}
	defer response.Body.Close()
	if response.StatusCode == http.StatusNotFound {
		return nil, fmt.Errorf("GET %s: %s; a new version has no files until its build is done, so try again later", url, response.Status)
	}
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("GET %s: %s", url, response.Status)
	}
	data, err := io.ReadAll(io.LimitReader(response.Body, maxArchive+1))
	if err != nil {
		return nil, fmt.Errorf("GET %s: %w", url, err)
	}
	if len(data) > maxArchive {
		return nil, fmt.Errorf("GET %s: response exceeds %d bytes", url, maxArchive)
	}
	return data, nil
}

func checksum(sums []byte, name string) (string, error) {
	for _, line := range strings.Split(string(sums), "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 && fields[1] == name && len(fields[0]) == sha256.Size*2 {
			return strings.ToLower(fields[0]), nil
		}
	}
	return "", fmt.Errorf("SHA256SUMS has no entry for %s", name)
}

func fromTarGz(data []byte, member string) ([]byte, error) {
	unzipped, err := gzip.NewReader(bytes.NewReader(data))
	if err != nil {
		return nil, err
	}
	archive := tar.NewReader(unzipped)
	for {
		header, err := archive.Next()
		if errors.Is(err, io.EOF) {
			return nil, fmt.Errorf("no member %s", member)
		}
		if err != nil {
			return nil, err
		}
		if header.Name == member && header.Typeflag == tar.TypeReg {
			return io.ReadAll(io.LimitReader(archive, maxArchive))
		}
	}
}

func fromZip(data []byte, member string) ([]byte, error) {
	archive, err := zip.NewReader(bytes.NewReader(data), int64(len(data)))
	if err != nil {
		return nil, err
	}
	for _, file := range archive.File {
		if file.Name != member {
			continue
		}
		handle, err := file.Open()
		if err != nil {
			return nil, err
		}
		defer handle.Close()
		return io.ReadAll(io.LimitReader(handle, maxArchive))
	}
	return nil, fmt.Errorf("no member %s", member)
}

func execute(name, binary string, args []string, stdin io.Reader, stdout, stderr io.Writer) int {
	command := exec.Command(binary, args...)
	command.Stdin = stdin
	command.Stdout = stdout
	command.Stderr = stderr
	err := command.Run()
	if err == nil {
		return 0
	}
	var exit *exec.ExitError
	if errors.As(err, &exit) && exit.ExitCode() >= 0 {
		return exit.ExitCode()
	}
	fmt.Fprintf(stderr, "%s: %v\n", name, err)
	return wrapperFailure
}
