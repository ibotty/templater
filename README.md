# Generate PDFs from given input

## Supported Inputs

 * CSV files,
 * Markdown (Commonmark with extensions, see [the markdown tex package](https://github.com/Witiko/markdown)),
 * Image files,
 * ConTeXt (MKIV) partial documents.


## Commandline Client

```
cargo run -- -t template.mkiv -i data.json -i more.yaml -o file.pdf
```
will render the template `template.mkiv` with the values from `data.json` and
`more.yaml` (`-i` takes JSON or YAML files).


## Web service

Is an `axum`-based small web service that renders a template (a PDF for
ConTeXt/MKIV templates, the raw rendered file otherwise) from the given
inputs.

```
cargo run --bin serve &
cat <<'EOF' | curl -XPOST --json @- http://localhost:8080/
{
  "template": "test.j2",
  "inputs": [
    { "name": "World" }
  ],
  "output": "https://bucket.s3.example.com/reports/output.txt?<presigned-put-query>"
}
EOF
```

`inputs` is a list merged into the template context; each entry is either
an inline object of values, or a reference to a JSON/YAML file (a path, `-`
for stdin, or a URL). `output` is either omitted (the rendered file comes
back in the response body) or a path/URL to write it to instead — a URL is
treated as a presigned PUT, e.g. into S3. See `examples/render-to-s3.json`
for a full example.

The request body is described by `render-job.schema.json`.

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

## Attachments

Compiled templates can embed files in the PDF. The web service takes an
`attachments` list:

```json
"attachments": [
  { "content": "<rsm:CrossIndustryInvoice …>", "einvoice": "EN 16931" },
  { "file": "https://…/timesheet.pdf?<presigned>", "relationship": "Supplement" }
]
```

| Field          | Meaning                                                              | Default                                                              |
| -------------- | -------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `file`         | path or URL, as for `inputs`                                         | exactly one of `file`/`content`                                      |
| `content`      | inline text                                                          |                                                                      |
| `name`         | file name in the PDF                                                 | base name of `file`; required with `content` unless `einvoice`       |
| `mime_type`    | MIME type                                                            | guessed from `name`                                                  |
| `relationship` | `Source`, `Data`, `Alternative`, `Supplement` or `Unspecified`       | `Unspecified`                                                        |
| `einvoice`     | e-invoice (Factur-X/ZUGFeRD) profile: `MINIMUM`, `BASIC WL`, `BASIC`, `EN 16931`, `EXTENDED`, `XRECHNUNG` | none                       |

The `einvoice` attachment is the invoice XML. Name, MIME type and relationship
come from the profile, and the PDF gets the Factur-X XMP metadata. It needs
PDF/A-3 (not `pdfa: off`) and at most one attachment may set it. The XML is
not validated, and must match the visible invoice.

The CLI takes `--attach <path|url>` (repeatable) and
`--einvoice-xml <path|url>` with `--einvoice-profile <profile>`; each of the
last two requires the other.

Invalid attachments (both or neither of `file`/`content`, missing or
duplicate `name`, unknown `relationship`, more than one `einvoice`,
attachments on a template that is not compiled) are client errors, as are file
paths and stdin where the web service does not allow file input. An unknown
profile, an unreachable URL or a failed compile are server errors.

## Storing/Reading files in S3 (compatible blob stores)

The library can use files stored in S3.
You'll have to pass a presigned URL (for reading or writing) though.


## How it works

It collects all input files in a temporary directory, creates a ConTeXt MKIV file that references the files and compiles the file with the `context` tool.
Afterwards it copies the resulting file to the output and cleans up.
