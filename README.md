# Generate PDFs from given input

## Supported Inputs

 * CSV files,
 * Markdown (Commonmark with extensions, see [the markdown tex package](https://github.com/Witiko/markdown)),
 * Image files,
 * ConTeXt (MKIV) partial documents.


## Commandline Client

```
cargo run -- -t template.mkiv -i preface.md -i data.csv -o file.pdf
```
will render `preface.md` and `data.csv` with the given template `template.mkiv`.


## Web service

Is a a `axum`-based small web service that generates a PDF from the given inputs.

```
cargo run --bin web-service &
cat <<EOF | curl -XPOST --json @- http://localhost:8000/rendered_pdf
{
  "inputs": [
     {  "literal": "# title\n\nsome text",
        "type": "text/markdown"
     },
     {
        "s3_file": "a_s3_presigned_url",
        "type", "text/csv"
     }
  ],
  "output": {
    "url": "a_s3_presigned_url"
  }
}
<<EOF
```

## Template syntax

Delimiters are configurable. Each `*.yaml`/`*.yml`/`*.json` file in the
syntax directory (`SYNTAX_PATH`, else `syntax/` beside the templates, else
`./syntax`) defines a syntax named after the file stem; `default` is the
Jinja syntax.

A template selects its syntax with a magic line in its first lines, e.g.
`% templater: syntax="context"`. Unknown names fall back to `default`.

**Every `extends`/`include`/`import` chain must use one syntax.** The entry
template's syntax applies to the whole chain; loading a template with another
syntax is an error. A template without a magic line uses `default`.

## PDF/A

Compiled templates (`.tex`, `.mkiv`) produce PDF/A-3 by default (level `3a`,
tagged). Select another level with the `"pdfa"` key (web service) or
`--pdfa` (CLI): `3a`, `3u`, `3b` or `off`. `off` leaves the PDF format to the
template. The setting is ignored for other templates.

Templates must not override `\setupbackend[format=...]`, and fonts, images
and colours they use must be PDF/A-safe.

## Storing/Reading files in S3 (compatible blob stores)

The library can use files stored in S3.
You'll have to pass a presigned URL (for reading or writing) though.


## How it works

It collects all input files in a temporary directory, creates a ConTeXt MKIV file that references the files and compiles the file with the `context` tool.
Afterwards it copies the resulting file to the output and cleans up.
