use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use mime_guess::{Mime, MimeGuess, mime};
use nutype::nutype;
use reqwest::Url;
use reqwest::header;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader, stdin};

/// Upper bound on a single input's size. Generous: data inputs are KB-scale.
/// Override with `MAX_INPUT_BYTES`.
fn max_input_bytes() -> usize {
    std::env::var("MAX_INPUT_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16 * 1024 * 1024)
}

/// Read an `AsyncRead` into a `Vec`, failing if it exceeds `cap` bytes.
async fn read_capped_reader<R: AsyncRead + Unpin>(reader: R, cap: usize) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    // read one past the cap so an exactly-cap input still succeeds
    reader.take(cap as u64 + 1).read_to_end(&mut buf).await?;
    ensure!(buf.len() <= cap, "input exceeds {cap}-byte limit");
    Ok(buf)
}

/// Stream an HTTP response body into a `Vec`, failing if it exceeds `cap` bytes.
async fn read_capped_http(mut res: reqwest::Response, cap: usize) -> Result<Vec<u8>> {
    if let Some(len) = res.content_length() {
        ensure!(len <= cap as u64, "input exceeds {cap}-byte limit");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        ensure!(
            buf.len() + chunk.len() <= cap,
            "input exceeds {cap}-byte limit"
        );
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct RenderJob {
    pub template: TemplateRef,
    #[serde(default)]
    pub output: OutputRef,
    pub inputs: Vec<Input>,
    #[serde(default)]
    pub pdfa: Pdfa,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// A client mistake in the job, as opposed to a failure while running it.
#[derive(Debug)]
pub struct InvalidJob(pub String);

impl std::fmt::Display for InvalidJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidJob {}

/// PDF/A `AFRelationship` of an attachment.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub enum Relationship {
    Source,
    Data,
    Alternative,
    Supplement,
    #[default]
    Unspecified,
}

/// A file embedded in the PDF. `einvoice` is a profile name, opaque to Rust.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub file: Option<FileRef>,
    pub content: Option<String>,
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub relationship: Option<Relationship>,
    pub einvoice: Option<String>,
}

/// One entry of `__templater-attachments.json`, read by `context/`.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ManifestEntry {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relationship: Option<Relationship>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub einvoice: Option<String>,
}

impl Attachment {
    /// Name in the PDF; `None` for an e-invoice without a name of its own
    /// (the profile decides).
    fn resolved_name(&self) -> Option<String> {
        self.name
            .clone()
            .or_else(|| self.file.as_ref().and_then(FileRef::base_name))
    }

    pub async fn fetch(&self, reqwest_client: &reqwest::Client) -> Result<Vec<u8>> {
        match &self.file {
            Some(file) => Ok(file.fetch(reqwest_client).await?.0),
            None => Ok(self.content.clone().unwrap_or_default().into_bytes()),
        }
    }

    /// The manifest entry for the attachment stored as `path`. E-invoices
    /// carry only the profile: name, type and relationship come from it.
    pub fn manifest_entry(&self, path: String) -> ManifestEntry {
        if self.einvoice.is_some() {
            return ManifestEntry {
                path,
                name: None,
                mime_type: None,
                relationship: None,
                einvoice: self.einvoice.clone(),
            };
        }
        let name = self.resolved_name();
        let mime_type = self.mime_type.clone().unwrap_or_else(|| {
            name.as_deref()
                .and_then(|n| MimeGuess::from_path(n).first())
                .unwrap_or(mime::APPLICATION_OCTET_STREAM)
                .to_string()
        });
        ManifestEntry {
            path,
            name,
            mime_type: Some(mime_type),
            relationship: Some(self.relationship.unwrap_or_default()),
            einvoice: None,
        }
    }
}

/// Checks the attachments of a job; every failure is the caller's.
pub fn validate_attachments(attachments: &[Attachment], compiled: bool) -> Result<(), InvalidJob> {
    let bad = |m: String| Err(InvalidJob(m));
    if attachments.is_empty() {
        return Ok(());
    }
    if !compiled {
        return bad("attachments need a compiled (.tex/.mkiv) template".into());
    }
    if attachments.iter().filter(|a| a.einvoice.is_some()).count() > 1 {
        return bad("at most one attachment may set einvoice".into());
    }
    let mut names = std::collections::HashSet::new();
    for (i, a) in attachments.iter().enumerate() {
        if a.file.is_some() == a.content.is_some() {
            return bad(format!(
                "attachment {i}: exactly one of file and content is required"
            ));
        }
        let name = a.resolved_name();
        if name.is_none() && a.einvoice.is_none() {
            return bad(format!("attachment {i}: name is required"));
        }
        if a.einvoice.is_none()
            && let Some(name) = name
            && !names.insert(name.clone())
        {
            return bad(format!("duplicate attachment name {name:?}"));
        }
    }
    Ok(())
}

/// PDF/A level of compiled templates; `Off` leaves the format to the template.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
pub enum Pdfa {
    #[default]
    #[serde(rename = "3a")]
    A3a,
    #[serde(rename = "3u")]
    A3u,
    #[serde(rename = "3b")]
    A3b,
    #[serde(rename = "off")]
    Off,
}

impl Pdfa {
    pub fn mode_arg(self) -> Option<&'static str> {
        match self {
            Pdfa::A3a => Some("--mode=templater:3a"),
            Pdfa::A3u => Some("--mode=templater:3u"),
            Pdfa::A3b => Some("--mode=templater:3b"),
            Pdfa::Off => None,
        }
    }
}

impl FromStr for Pdfa {
    type Err = serde::de::value::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::deserialize(serde::de::IntoDeserializer::into_deserializer(s))
    }
}

#[nutype(
    validate(predicate = is_safe_template_ref),
    derive(AsRef, TryFrom, FromStr, Clone, Debug, Deserialize, Eq, PartialEq),
)]
pub struct TemplateRef(String);

/// A template name must be a traversal-safe relative subpath: non-empty, not
/// absolute, `/`-separated components only, no `..`, no `\`, no control chars,
/// no `"` (the last also keeps the Content-Disposition header well-formed).
fn is_safe_template_ref(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('/')
        && !s.contains('\\')
        && !s.contains('"')
        && !s.chars().any(|c| c.is_control())
        && s.split('/').all(|c| !c.is_empty() && c != "." && c != "..")
}

impl TemplateRef {
    const COMPILE_EXTENSIONS: [&'static str; 2] = ["tex", "mkiv"];

    pub fn should_compile(&self) -> bool {
        self.extension()
            .map(|ext| TemplateRef::COMPILE_EXTENSIONS.contains(&ext))
            .unwrap_or(false)
    }

    /// Template name with an optional trailing `.j2` stripped: the name the
    /// rendered artifact (and hence the compiler input and output) should have.
    /// `letter.tex.j2` -> `letter.tex`.
    pub fn rendered_name(&self) -> &str {
        let name = self.as_ref();
        name.strip_suffix(".j2").unwrap_or(name)
    }

    fn extension(&self) -> Option<&str> {
        Path::new(self.rendered_name())
            .extension()
            .and_then(|ext| ext.to_str())
    }

    pub fn mime_type(&self) -> Mime {
        if self.should_compile() {
            mime::APPLICATION_PDF
        } else {
            self.extension()
                .and_then(|ext| MimeGuess::from_ext(ext).first())
                .unwrap_or(mime::TEXT_PLAIN)
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct OutputBuffer {
    pub buffer: Vec<u8>,
    pub filename: String,
    pub mime_type: Mime,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(untagged)]
pub enum Input {
    FileRef(FileRef),
    Inline(HashMap<String, minijinja::Value>),
}

impl Input {
    pub async fn read_into_env(
        self,
        reqwest_client: &reqwest::Client,
    ) -> Result<HashMap<String, minijinja::Value>> {
        match self {
            Input::FileRef(fileref) => fileref.read_into_env(reqwest_client).await,
            Input::Inline(v) => Ok(v),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(untagged)]
#[derive(Default)]
pub enum OutputRef {
    File(FileRef),
    #[default]
    Buffer,
}

impl FromStr for OutputRef {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        FileRef::from_str(s).map(Self::File)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(from = "&str")]
pub enum FileRef {
    Url(reqwest::Url),
    File(PathBuf),
}

impl FileRef {
    /// Raw bytes (and, for URLs, the response's `Content-Type`), capped at
    /// `max_input_bytes()`.
    pub async fn fetch(&self, reqwest_client: &reqwest::Client) -> Result<(Vec<u8>, Option<Mime>)> {
        match self {
            FileRef::File(filename) if filename.as_os_str() == "-" => {
                let bytes = read_capped_reader(BufReader::new(stdin()), max_input_bytes())
                    .await
                    .context("Cannot read from stdin")?;
                Ok((bytes, None))
            }
            FileRef::File(filename) => {
                let file = tokio::fs::File::open(filename)
                    .await
                    .with_context(|| format!("Cannot open input file {}", filename.display()))?;
                let bytes = read_capped_reader(file, max_input_bytes())
                    .await
                    .with_context(|| format!("Cannot read input file {}", filename.display()))?;
                Ok((bytes, None))
            }
            FileRef::Url(url) => {
                let res = reqwest_client
                    .get(url.as_ref())
                    .send()
                    .await?
                    .error_for_status()?;

                let content_type = res
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<Mime>().ok());

                let bytes = read_capped_http(res, max_input_bytes()).await?;
                Ok((bytes, content_type))
            }
        }
    }

    pub async fn read_into_env(
        &self,
        reqwest_client: &reqwest::Client,
    ) -> Result<HashMap<String, minijinja::Value>> {
        let (bytes, content_type) = self.fetch(reqwest_client).await?;
        match self {
            FileRef::File(filename) if filename.as_os_str() == "-" => {
                Ok(serde_json::from_slice(&bytes)?)
            }
            FileRef::File(filename) => match filename.extension().and_then(|s| s.to_str()) {
                Some("json") => Ok(serde_json::from_slice(&bytes)?),
                Some("yaml") => Ok(serde_saphyr::from_slice(&bytes)?),
                _ => bail!("Unsupported input file {}", filename.display()),
            },
            FileRef::Url(_) => {
                let content_type = content_type.unwrap_or(mime::APPLICATION_JSON);
                // Note: it's not possible to use `mime::JSON`, because `mime::YAML` does not exist
                match (content_type.type_(), content_type.subtype().as_str()) {
                    (mime::APPLICATION, "json") => Ok(serde_json::from_slice(&bytes)?),
                    (mime::APPLICATION, "yaml") => Ok(serde_saphyr::from_slice(&bytes)?),
                    _ => bail!("Unsupported input file {}", content_type),
                }
            }
        }
    }

    /// Last path segment: the default name of an attachment.
    fn base_name(&self) -> Option<String> {
        match self {
            FileRef::File(p) => p.file_name()?.to_str().map(String::from),
            FileRef::Url(u) => u
                .path_segments()?
                .next_back()
                .filter(|s| !s.is_empty())
                .map(String::from),
        }
    }
}

impl From<&str> for FileRef {
    /// Parses the parameter and, if it resembles a URL (i.e. reqwest can parse it),
    /// treats it as a URL, otherwise as a filename. Infallible: any non-URL is a path.
    fn from(value: &str) -> Self {
        match Url::parse(value) {
            Ok(url) => FileRef::Url(url),
            Err(_) => FileRef::File(Path::new(value).to_path_buf()),
        }
    }
}

impl FromStr for FileRef {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Ok(Self::from(s))
    }
}

#[cfg(test)]
mod test {
    use crate::*;
    use minijinja::Value;
    use std::str::FromStr;

    #[test]
    fn test_deserialization() {
        let sample = r#"{
            "template": "test.j2",
            "inputs": [{"test": "value"}],
            "output": "/test/file"
        }"#;
        let parsed: RenderJob = serde_json::from_str(sample).unwrap();
        let renderjob = RenderJob {
            template: TemplateRef::try_new("test.j2".to_string()).unwrap(),
            output: OutputRef::from_str("/test/file").unwrap(),
            inputs: vec![Input::Inline(HashMap::from([(
                "test".to_string(),
                Value::from("value"),
            )]))],
            pdfa: Pdfa::A3a,
            attachments: vec![],
        };
        assert_eq!(parsed, renderjob);
    }

    #[test]
    fn test_pdfa() {
        assert_eq!(Pdfa::default(), Pdfa::A3a);
        for (s, level) in [
            ("3a", Pdfa::A3a),
            ("3u", Pdfa::A3u),
            ("3b", Pdfa::A3b),
            ("off", Pdfa::Off),
        ] {
            assert_eq!(s.parse::<Pdfa>().unwrap(), level);
            assert_eq!(
                serde_json::from_str::<Pdfa>(&format!("\"{s}\"")).unwrap(),
                level
            );
        }
        assert!("3x".parse::<Pdfa>().is_err());
        assert!(serde_json::from_str::<Pdfa>("\"3x\"").is_err());
        assert_eq!(Pdfa::A3u.mode_arg(), Some("--mode=templater:3u"));
        assert_eq!(Pdfa::Off.mode_arg(), None);
    }

    fn att(json: &str) -> Attachment {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn test_attachment_deserialization() {
        let a = att(r#"{"file":"https://x.example/t.pdf?sig=1","relationship":"Supplement"}"#);
        assert_eq!(a.relationship, Some(Relationship::Supplement));
        assert!(matches!(a.file, Some(FileRef::Url(_))));
        assert!(
            serde_json::from_str::<Attachment>(r#"{"content":"x","relationship":"Nope"}"#).is_err()
        );
        assert!(serde_json::from_str::<Attachment>(r#"{"content":"x","bogus":1}"#).is_err());
        let job: RenderJob = serde_json::from_str(
            r#"{"template":"a.mkiv","inputs":[],"attachments":[{"content":"x","name":"n"}]}"#,
        )
        .unwrap();
        assert_eq!(job.attachments.len(), 1);
    }

    #[test]
    fn test_attachment_validation() {
        let check = |a: &[&str]| {
            let v: Vec<_> = a.iter().map(|j| att(j)).collect();
            validate_attachments(&v, true)
        };
        assert!(
            check(&[
                r#"{"file":"/a/b.pdf"}"#,
                r#"{"content":"x","name":"c.txt"}"#,
                r#"{"content":"<x/>","einvoice":"BASIC"}"#
            ])
            .is_ok()
        );
        for bad in [
            vec![r#"{"file":"a.pdf","content":"x"}"#],
            vec![r#"{"name":"a.pdf"}"#],
            vec![r#"{"content":"x"}"#],
            vec![r#"{"file":"a/x.pdf"}"#, r#"{"content":"y","name":"x.pdf"}"#],
            vec![
                r#"{"content":"x","einvoice":"BASIC"}"#,
                r#"{"content":"y","einvoice":"BASIC"}"#,
            ],
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
        assert!(validate_attachments(&[att(r#"{"content":"x","name":"n"}"#)], false).is_err());
        assert!(validate_attachments(&[], false).is_ok());
    }

    #[test]
    fn test_manifest_entries() {
        let entries = [
            att(r#"{"content":"<x/>","einvoice":"EN 16931"}"#)
                .manifest_entry("__attachment-0".into()),
            att(
                r#"{"file":"https://x.example/a/timesheet.pdf?sig=1","relationship":"Supplement"}"#,
            )
            .manifest_entry("__attachment-1".into()),
        ];
        assert_eq!(
            serde_json::to_value(&entries[..]).unwrap(),
            serde_json::json!([
                { "path": "__attachment-0", "einvoice": "EN 16931" },
                { "path": "__attachment-1", "name": "timesheet.pdf",
                  "mime_type": "application/pdf", "relationship": "Supplement" }
            ])
        );
    }

    #[test]
    fn test_should_compile_strips_j2() {
        let compile = ["letter.tex", "letter.tex.j2", "a/b.mkiv.j2"];
        let plain = ["page.html.j2", "notes.txt", "weird.j2"];
        for t in compile {
            let r = TemplateRef::try_new(t.to_string()).unwrap();
            assert!(r.should_compile(), "should compile {t:?}");
        }
        for t in plain {
            let r = TemplateRef::try_new(t.to_string()).unwrap();
            assert!(!r.should_compile(), "should not compile {t:?}");
        }
    }

    #[test]
    fn test_template_ref_validation() {
        let ok = ["letter.mkiv", "partials/csv.mkiv", "a/b/c.tex"];
        let bad = [
            "",
            "..",
            "../x.tex",
            "a/../b",
            "/etc/passwd",
            "a\\b",
            "x\"y",
            "./x",
            "a/",
        ];
        for t in ok {
            assert!(
                TemplateRef::try_new(t.to_string()).is_ok(),
                "should accept {t:?}"
            );
        }
        for t in bad {
            assert!(
                TemplateRef::try_new(t.to_string()).is_err(),
                "should reject {t:?}"
            );
        }
    }

    #[test]
    fn test_renderjob_rejects_traversal() {
        let bad = r#"{"template":"../../x.tex","inputs":[]}"#;
        assert!(serde_json::from_str::<RenderJob>(bad).is_err());
        let ok = r#"{"template":"letter.mkiv","inputs":[]}"#;
        assert!(serde_json::from_str::<RenderJob>(ok).is_ok());
    }

    #[test]
    fn test_yaml_input() {
        let yaml = b"name: ACME\ncount: 3\n";
        let data: HashMap<String, Value> = serde_saphyr::from_slice(yaml).unwrap();
        assert_eq!(data["name"], Value::from("ACME"));
        assert_eq!(data["count"], Value::from(3));
    }

    #[tokio::test]
    async fn test_read_capped_reader() {
        // exactly at the cap succeeds
        let ok = crate::types::read_capped_reader(&b"hello"[..], 5)
            .await
            .unwrap();
        assert_eq!(ok, b"hello");
        // one over the cap fails
        assert!(
            crate::types::read_capped_reader(&b"hello!"[..], 5)
                .await
                .is_err()
        );
    }
}
