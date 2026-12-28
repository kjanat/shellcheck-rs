//! Core-only JSON API shared by native parity tests and an import-free WASM ABI.

use rshellcheck_core::CheckSpec;
use rshellcheck_core::Dialect;
use rshellcheck_core::Severity;
use rshellcheck_core::interface::ExtendedAnalysisMode;
use rshellcheck_core::interface::InsertionPoint;
use rshellcheck_core::interface::System;
#[cfg(feature = "schema")]
use rshellcheck_core::script::parser::EXTENDED_ANALYSIS_VALUES;
use rshellcheck_core::script::parser::read_extended_analysis_value;
use serde::Deserialize;
use serde::Deserializer;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Maximum serialized request size, including virtual source files.
pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// The JSON request that `check_json` analyzes.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    /// The script to check.
    script: String,
    /// The file name diagnostics report.
    #[serde(default = "default_filename")]
    filename: String,
    /// The dialect to check as, by shell name. Unset, the shebang or file name decides.
    #[serde(default)]
    shell: Option<ShellName>,
    /// Virtual source files by the exact name `source` uses.
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Report diagnostics in supplied source files.
    #[serde(default)]
    check_sourced: bool,
    /// Diagnostic codes to omit.
    #[serde(default)]
    exclude: Vec<i64>,
    /// Report only these diagnostic codes.
    #[serde(default)]
    include: Option<Vec<i64>>,
    /// Optional check names to enable.
    #[serde(default)]
    optional_checks: Vec<String>,
    /// Override the script's extended analysis directive: `full`, `local` or
    /// `none`, or the historical `true` and `false`.
    #[serde(default)]
    extended_analysis: Option<ExtendedAnalysisValue>,
    /// The minimum severity, `style` when unset.
    #[serde(default)]
    severity: Option<SeverityName>,
}

fn unsupported<E: serde::de::Error>(what: &str, name: &str) -> E {
    E::custom(format!("unsupported {what}: {name}"))
}

/// What `read` makes of a name in the request.
fn known_name<'de, D: Deserializer<'de>, T>(
    deserializer: D,
    what: &str,
    read: fn(&str) -> Option<T>,
) -> Result<T, D::Error> {
    let name = String::deserialize(deserializer)?;
    read(&name).ok_or_else(|| unsupported(what, &name))
}

/// A shell name that [`Dialect::from_name`] accepts.
#[derive(Clone, Copy)]
struct ShellName(Dialect);

impl<'de> Deserialize<'de> for ShellName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        known_name(deserializer, "shell", Dialect::from_name).map(Self)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for ShellName {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ShellName".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "enum": Dialect::NAMES })
    }
}

/// An `extended-analysis` value: a boolean, or a mode name that the
/// `extended-analysis=` directive accepts.
#[derive(Clone, Copy)]
struct ExtendedAnalysisValue(ExtendedAnalysisMode);

impl<'de> Deserialize<'de> for ExtendedAnalysisValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Name(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bool(true) => Ok(Self(ExtendedAnalysisMode::Full)),
            Raw::Bool(false) => Ok(Self(ExtendedAnalysisMode::None)),
            Raw::Name(name) => read_extended_analysis_value(&name)
                .map(Self)
                .ok_or_else(|| unsupported("extended analysis", &name)),
        }
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for ExtendedAnalysisValue {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "ExtendedAnalysisValue".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "anyOf": [
                { "type": "boolean" },
                { "type": "string", "enum": EXTENDED_ANALYSIS_VALUES.map(|(name, _)| name) }
            ]
        })
    }
}

/// The minimum severity a request reports.
struct SeverityName(Severity);

impl<'de> Deserialize<'de> for SeverityName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        known_name(deserializer, "severity", Severity::from_name).map(Self)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for SeverityName {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SeverityName".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "enum": Severity::ALL.map(Severity::as_str)
        })
    }
}

fn default_filename() -> String {
    "script.sh".into()
}

struct VirtualFiles(BTreeMap<String, String>);

impl System for VirtualFiles {
    fn read_file(&self, external: Option<bool>, file: &str) -> Result<String, String> {
        if external == Some(false) {
            return Err("external-sources=false".into());
        }
        self.0
            .get(file)
            .cloned()
            .ok_or_else(|| format!("{file} was not supplied in files"))
    }
}

fn analyze(input: &[u8]) -> Result<Value, String> {
    if input.len() > MAX_REQUEST_BYTES {
        return Err("request exceeds 16 MiB".into());
    }
    let req: Request = serde_json::from_slice(input).map_err(|e| e.to_string())?;
    let shell = req.shell.map(|ShellName(dialect)| dialect);
    let severity = req.severity.map_or(Severity::StyleC, |SeverityName(s)| s);
    let system = VirtualFiles(req.files);
    let spec = CheckSpec {
        script: req.script,
        filename: req.filename,
        check_sourced: req.check_sourced,
        ignore_rc: true,
        excluded_warnings: req.exclude,
        included_warnings: req.include,
        optional_checks: req.optional_checks,
        extended_analysis: req
            .extended_analysis
            .map(|ExtendedAnalysisValue(mode)| mode),
        min_severity: severity,
        ..CheckSpec::default()
    };
    let result = rshellcheck_core::checker::check_script_as(Rc::new(system), &spec, shell);
    let comments: Vec<_> = result.comments.iter().map(|c| {
        let fix = c.fix.as_ref().map(|f| json!({"replacements": f.replacements.iter().map(|r| json!({
            "file": r.start.file, "line": r.start.line, "column": r.start.column,
            "endLine": r.end.line, "endColumn": r.end.column,
            "replacement": r.string, "precedence": r.precedence,
            "insertionPoint": match r.insertion_point {
                InsertionPoint::InsertBefore => "beforeStart", InsertionPoint::InsertAfter => "afterEnd",
            }
        })).collect::<Vec<_>>() }));
        json!({"file": c.start.file, "line": c.start.line, "column": c.start.column,
            "endLine": c.end.line, "endColumn": c.end.column,
            "level": c.comment.severity.as_str(), "code": c.comment.code,
            "message": c.comment.message, "fix": fix})
    }).collect();
    Ok(json!({"comments": comments,
        "dataflowError": result.dataflow_error.map(|e| format!("{e:?}")),
        "sources": result.sources}))
}

/// Analyze a UTF-8 JSON request. Errors are returned as an `error` JSON object.
/// Diagnostic positions are the core's 1-based character columns (tabs expand
/// to eight-column stops), not UTF-8 byte or JavaScript UTF-16 offsets.
#[must_use]
pub fn check_json(input: &[u8]) -> Vec<u8> {
    let output = analyze(input).unwrap_or_else(|error| json!({"error": error}));
    // JSON values contain no fallible custom serializers.
    output.to_string().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(request: Value) -> Value {
        serde_json::from_slice(&check_json(request.to_string().as_bytes())).unwrap()
    }

    #[test]
    fn diagnostics_and_fixes_retain_core_positions() {
        let result = check(json!({"script": "#!/bin/sh\necho $value\n", "filename": "test.sh"}));
        let quote = result["comments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["code"] == 2086)
            .unwrap();
        assert_eq!(quote["file"], "test.sh");
        assert_eq!(quote["line"], 2);
        assert_eq!(quote["column"], 6);
        assert_eq!(quote["endColumn"], 12);
        assert_eq!(quote["fix"]["replacements"].as_array().unwrap().len(), 2);
        assert!(result["dataflowError"].is_null());
    }

    #[test]
    fn only_supplied_files_are_read_and_state_does_not_leak() {
        let script = "#!/bin/sh\n. shared.sh\necho \"$shared\"\n";
        let with_file = check(json!({"script": script, "files": {"shared.sh": "shared=hello\n"}}));
        assert_eq!(with_file["comments"], json!([]));
        assert_eq!(with_file["sources"], json!(["shared.sh"]));
        let without_file = check(json!({"script": script}));
        assert!(
            without_file["comments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["code"] == 1091)
        );
        assert_eq!(without_file["sources"], json!([]));
    }

    #[test]
    fn invalid_requests_are_errors_not_clean_results() {
        for input in [b"null".as_slice(), b"{}", b"{", b"\xff"] {
            let value: Value = serde_json::from_slice(&check_json(input)).unwrap();
            assert!(value["error"].is_string());
            assert!(value.get("comments").is_none());
        }
        let fish = check(json!({"script": "true", "shell": "fish"}));
        assert!(
            fish["error"]
                .as_str()
                .unwrap()
                .contains("unsupported shell: fish")
        );
        assert!(check(json!({"script": "true", "severity": "fatal"}))["error"].is_string());
        let nulls = check(json!({"script": "#!/bin/sh\ntrue\n", "shell": null, "severity": null}));
        assert_eq!(nulls["comments"], json!([]));
        let warning = check(json!({"script": "echo $1\n", "shell": "sh", "severity": "warning"}));
        assert_eq!(warning["comments"], json!([]));
        let ksh93 = check(json!({"script": "echo $1\n", "shell": "ksh93"}));
        assert_eq!(ksh93["comments"][0]["code"], json!(2086));
    }

    #[test]
    fn extended_analysis_takes_a_boolean_or_a_mode() {
        let script = "#!/bin/sh\n. lib\nf\nfoo\n";
        let files = json!({"lib": "f() { exit 1; }\n"});
        let codes = |value: Value| -> Vec<Value> {
            let result =
                check(json!({"script": script, "files": files, "extendedAnalysis": value}));
            result["comments"]
                .as_array()
                .unwrap_or_else(|| panic!("{result}"))
                .iter()
                .map(|c| c["code"].clone())
                .collect()
        };
        assert!(codes(json!(true)).contains(&json!(2317)));
        assert!(codes(json!("full")).contains(&json!(2317)));
        assert!(!codes(json!("local")).contains(&json!(2317)));
        assert!(!codes(json!(false)).contains(&json!(2317)));
        assert!(!codes(json!("none")).contains(&json!(2317)));
        let bad = check(json!({"script": script, "extendedAnalysis": "maybe"}));
        assert!(
            bad["error"]
                .as_str()
                .unwrap()
                .contains("unsupported extended analysis: maybe"),
            "{bad}"
        );
    }

    #[test]
    fn an_added_dialect_is_checked_as_its_floor() {
        let zsh = check(json!({"script": "[[ -n $1 ]]\n", "shell": "zsh"}));
        assert_eq!(zsh["comments"], json!([]));
        let posh = check(json!({"script": "[[ -n $1 ]]\n", "shell": "posh"}));
        let codes: Vec<_> = posh["comments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["code"].clone())
            .collect();
        assert_eq!(codes, vec![json!(3010)]);
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // Export names only; there are no unsafe blocks or raw reads.
mod abi {
    use std::cell::RefCell;

    #[derive(Default)]
    struct Buffers {
        input: Vec<u8>,
        output: Vec<u8>,
        prepared: bool,
    }
    thread_local! { static BUFFERS: RefCell<Buffers> = RefCell::default(); }

    #[unsafe(no_mangle)]
    pub extern "C" fn sc_abi_version() -> u32 {
        1
    }

    // Hosts may write exactly `len` bytes at this pointer, until sc_check.
    // Returning zero rejects oversized requests and invalidates old input.
    #[unsafe(no_mangle)]
    pub extern "C" fn sc_prepare(len: u32) -> u32 {
        BUFFERS.with_borrow_mut(|b| {
            b.prepared = false;
            b.output.clear();
            if len as usize > super::MAX_REQUEST_BYTES {
                return 0;
            }
            b.input.resize(len as usize, 0);
            b.prepared = true;
            b.input.as_mut_ptr() as u32
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sc_check() -> u32 {
        BUFFERS.with_borrow_mut(|b| {
            b.output = if b.prepared {
                super::check_json(&b.input)
            } else {
                br#"{"error":"call sc_prepare before sc_check"}"#.to_vec()
            };
            b.prepared = false;
            b.output.as_ptr() as u32
        })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sc_output_len() -> u32 {
        BUFFERS.with_borrow(|b| b.output.len() as u32)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sc_reset() {
        BUFFERS.with_borrow_mut(|b| *b = Buffers::default());
    }
}
