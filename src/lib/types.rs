use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use mime_guess::{Mime, MimeGuess, mime};
use nutype::nutype;
use reqwest::Url;
use reqwest::header;
use serde::Deserialize;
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
    pub async fn read_into_env(
        &self,
        reqwest_client: &reqwest::Client,
    ) -> Result<HashMap<String, minijinja::Value>> {
        match self {
            FileRef::File(filename) => {
                if filename.as_os_str() == "-" {
                    let reader = BufReader::new(stdin());
                    let bytes = read_capped_reader(reader, max_input_bytes())
                        .await
                        .context("Cannot read from stdin")?;
                    Ok(serde_json::from_slice(&bytes)?)
                } else {
                    let file = tokio::fs::File::open(filename).await.with_context(|| {
                        format!("Cannot open input file {}", filename.display())
                    })?;
                    let bytes = read_capped_reader(file, max_input_bytes())
                        .await
                        .with_context(|| {
                            format!("Cannot read input file {}", filename.display())
                        })?;
                    let data = match filename.extension().and_then(|s| s.to_str()) {
                        Some("json") => serde_json::from_slice(&bytes)?,
                        Some("yaml") => serde_saphyr::from_slice(&bytes)?,
                        _ => bail!("Unsupported input file {}", filename.display()),
                    };
                    Ok(data)
                }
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
                    .and_then(|v| v.parse::<Mime>().ok())
                    .unwrap_or(mime::APPLICATION_JSON);

                let bytes = read_capped_http(res, max_input_bytes()).await?;

                // Note: it's not possible to use `mime::JSON`, because `mime::YAML` does not exist
                let data = match (content_type.type_(), content_type.subtype().as_str()) {
                    (mime::APPLICATION, "json") => serde_json::from_slice(&bytes)?,
                    (mime::APPLICATION, "yaml") => serde_saphyr::from_slice(&bytes)?,
                    _ => bail!("Unsupported input file {}", content_type),
                };
                Ok(data)
            }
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
